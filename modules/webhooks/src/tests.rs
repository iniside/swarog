//! Live tests against the local Postgres through `testdb`, which fails the run when it is
//! unreachable. Each test works on its own random kind and resource, so they run in parallel;
//! only the wiring test drives the module's durable subscriptions.

use std::ffi::OsString;
use std::sync::Arc;

use async_trait::async_trait;
use authzapi::{Actions, AuthzQuery, GrantsPage, HoldersPage, Principal, ResourceAccess, Resources, RoleInfo};
use bus::AnyTx;
use lifecycle::{Context, Module};
use opsapi::Error;
use sealing::Kek;
use sqlx::PgPool;
use testdb::test_pool;
use webhooksevents::{DeclaredEventType, DispatchRequested, SourceDeclared, MAX_DATA_BYTES};

use crate::projection::{self, DISPATCH_REQUESTED_SUB, SOURCE_DECLARED_SUB, USER_DELETED_SUB};
use crate::store::{self, NewSubscription};
use crate::{extra_roots, WebhooksModule, OUTBOUND_ALLOWLIST_ENV, OUTBOUND_EXTRA_ROOTS_ENV, SECRETS_KEK_ENV};

const DEFAULT_DSN: &str = "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable";

/// Standard base64 of the bytes 0..32.
const TEST_KEK: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

pub(crate) fn test_env(name: &str) -> Option<OsString> {
    match name {
        SECRETS_KEK_ENV => Some(OsString::from(TEST_KEK)),
        OUTBOUND_ALLOWLIST_ENV => Some(OsString::from("127.0.0.1")),
        _ => None,
    }
}

/// A fresh file in the temp directory holding `contents`.
pub(crate) fn pem_file(contents: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("{}.pem", unique("webhooks-roots")));
    std::fs::write(&path, contents).unwrap();
    path
}

pub(crate) fn kek() -> Kek {
    Kek::parse("TEST_KEK", TEST_KEK).unwrap()
}

async fn ensure_schema(pool: &PgPool) {
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    asyncevents::Plane::new(pool.clone(), dsn)
        .unwrap()
        .migrate()
        .await
        .unwrap();
    let ctx = Context::with_db(pool.clone());
    let m = WebhooksModule::with_env(test_env);
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
}

pub(crate) async fn pool() -> Option<PgPool> {
    let pool = test_pool().await?;
    ensure_schema(&pool).await;
    Some(pool)
}

pub(crate) fn unique(prefix: &str) -> String {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut b = [0u8; 8];
    SystemRandom::new().fill(&mut b).unwrap();
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{prefix}-{h}")
}

pub(crate) fn declaration(source: &str, kind: &str, declared_version: u32, types: &[(&str, u32)]) -> SourceDeclared {
    SourceDeclared {
        source: source.to_string(),
        kind: kind.to_string(),
        manage_actions: vec!["admin".to_string()],
        event_types: types
            .iter()
            .map(|(name, version)| DeclaredEventType {
                name: name.to_string(),
                version: *version,
                description: format!("{name} happened"),
                read_action: "read".to_string(),
            })
            .collect(),
        declared_version,
    }
}

fn request(source: &str, kind: &str, resource: &str, event_type: &str, version: u32) -> DispatchRequested {
    DispatchRequested {
        source: source.to_string(),
        kind: kind.to_string(),
        resource: resource.to_string(),
        event_type: event_type.to_string(),
        event_version: version,
        occurred_at: "2026-12-20T09:50:00Z".to_string(),
        data: serde_json::json!({"branch": "main"}),
    }
}

pub(crate) async fn declare(pool: &PgPool, d: SourceDeclared) {
    let mut tx = pool.begin().await.unwrap();
    projection::declare(&mut tx, d).await.unwrap();
    tx.commit().await.unwrap();
}

async fn dispatch(pool: &PgPool, event_id: &str, d: &DispatchRequested) -> u64 {
    let mut tx = pool.begin().await.unwrap();
    let n = projection::dispatch(&mut tx, event_id, d).await.unwrap();
    tx.commit().await.unwrap();
    n
}

async fn subscribe(pool: &PgPool, kind: &str, resource: &str, types: &[&str], creator: &str) -> String {
    let event_types: Vec<String> = types.iter().map(|t| t.to_string()).collect();
    let mut conn = pool.acquire().await.unwrap();
    store::insert_subscription(
        &mut conn,
        &kek(),
        &NewSubscription {
            kind,
            resource,
            url: "https://hooks.example.com/in",
            description: "",
            event_types: &event_types,
            creator_id: creator,
            secret: "whsec_test",
        },
    )
    .await
    .unwrap()
    .id
}

async fn deliveries_of(pool: &PgPool, subscription: &str) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT event_id, body FROM webhooks.deliveries WHERE subscription_id = $1::uuid ORDER BY created_at",
    )
    .bind(subscription)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn deliveries_for_event(pool: &PgPool, event_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM webhooks.deliveries WHERE event_id = $1")
        .bind(event_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A kind declared by `source` with `branch.pushed` v1, and a resource on it.
async fn declared_kind(pool: &PgPool, source: &str) -> (String, String) {
    let kind = unique("kind");
    declare(pool, declaration(source, &kind, 1, &[("branch.pushed", 1)])).await;
    (kind, unique("repo"))
}

#[tokio::test]
async fn a_dispatch_with_no_subscription_inserts_nothing() {
    let Some(pool) = pool().await else { return };
    let (kind, repo) = declared_kind(&pool, "lorehub").await;
    let event = unique("ev");
    assert_eq!(
        dispatch(&pool, &event, &request("lorehub", &kind, &repo, "branch.pushed", 1)).await,
        0
    );
    assert_eq!(deliveries_for_event(&pool, &event).await, 0);
}

#[tokio::test]
async fn two_subscriptions_get_one_delivery_each_and_no_other_matches() {
    let Some(pool) = pool().await else { return };
    let (kind, repo) = declared_kind(&pool, "lorehub").await;
    let a = subscribe(&pool, &kind, &repo, &["branch.pushed"], "u1").await;
    let b = subscribe(&pool, &kind, &repo, &["branch.pushed", "lock.changed"], "u2").await;
    let other_type = subscribe(&pool, &kind, &repo, &["lock.changed"], "u3").await;
    let other_repo = subscribe(&pool, &kind, &unique("repo"), &["branch.pushed"], "u4").await;
    let disabled = subscribe(&pool, &kind, &repo, &["branch.pushed"], "u5").await;
    sqlx::query(
        "UPDATE webhooks.subscriptions SET state = 'disabled', disabled_reason = 'manager' WHERE id = $1::uuid",
    )
    .bind(&disabled)
    .execute(&pool)
    .await
    .unwrap();

    let event = unique("ev");
    assert_eq!(
        dispatch(&pool, &event, &request("lorehub", &kind, &repo, "branch.pushed", 1)).await,
        2
    );
    for sub in [&a, &b] {
        let rows = deliveries_of(&pool, sub).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, event);
        let envelope: webhooksapi::Envelope = serde_json::from_str(&rows[0].1).unwrap();
        assert_eq!(envelope.event_type, "branch.pushed");
        assert_eq!(envelope.version, 1);
        assert_eq!(envelope.timestamp, "2026-12-20T09:50:00Z");
        assert_eq!(envelope.resource.kind, kind);
        assert_eq!(envelope.resource.id, repo);
        assert_eq!(envelope.data, serde_json::json!({"branch": "main"}));
    }
    for sub in [&other_type, &other_repo, &disabled] {
        assert!(deliveries_of(&pool, sub).await.is_empty());
    }
}

#[tokio::test]
async fn a_replayed_delivery_inserts_nothing() {
    let Some(pool) = pool().await else { return };
    let (kind, repo) = declared_kind(&pool, "lorehub").await;
    let sub = subscribe(&pool, &kind, &repo, &["branch.pushed"], "u1").await;
    let d = request("lorehub", &kind, &repo, "branch.pushed", 1);
    let event = unique("ev");
    assert_eq!(dispatch(&pool, &event, &d).await, 1);
    assert_eq!(dispatch(&pool, &event, &d).await, 0);
    assert_eq!(deliveries_of(&pool, &sub).await.len(), 1);
}

#[tokio::test]
async fn an_oversized_dispatch_is_dropped_with_ok() {
    let Some(pool) = pool().await else { return };
    let (kind, repo) = declared_kind(&pool, "lorehub").await;
    let sub = subscribe(&pool, &kind, &repo, &["branch.pushed"], "u1").await;
    let mut d = request("lorehub", &kind, &repo, "branch.pushed", 1);
    d.data = serde_json::json!({"log": "x".repeat(MAX_DATA_BYTES)});
    assert_eq!(dispatch(&pool, &unique("ev"), &d).await, 0);
    d.data = serde_json::json!({"log": "x".repeat(MAX_DATA_BYTES - 16)});
    assert_eq!(dispatch(&pool, &unique("ev"), &d).await, 1);
    assert_eq!(deliveries_of(&pool, &sub).await.len(), 1);
}

#[tokio::test]
async fn a_lower_or_equal_declared_version_does_not_replace_the_stored_one() {
    let Some(pool) = pool().await else { return };
    let kind = unique("kind");
    let repo = unique("repo");
    declare(&pool, declaration("lorehub", &kind, 2, &[("branch.pushed", 1)])).await;
    declare(&pool, declaration("lorehub", &kind, 1, &[("lock.changed", 1)])).await;
    declare(&pool, declaration("lorehub", &kind, 2, &[("branch.created", 1)])).await;
    let sub = subscribe(
        &pool,
        &kind,
        &repo,
        &["branch.pushed", "lock.changed", "branch.created"],
        "u1",
    )
    .await;
    for (ty, expected) in [("branch.pushed", 1), ("lock.changed", 0), ("branch.created", 0)] {
        assert_eq!(
            dispatch(&pool, &unique("ev"), &request("lorehub", &kind, &repo, ty, 1)).await,
            expected,
            "{ty}"
        );
    }
    let stored: i64 =
        sqlx::query_scalar("SELECT declared_version FROM webhooks.sources WHERE source = 'lorehub' AND kind = $1")
            .bind(&kind)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, 2);
    assert_eq!(deliveries_of(&pool, &sub).await.len(), 1);
}

#[tokio::test]
async fn a_dispatch_from_another_source_or_with_another_version_is_dropped() {
    let Some(pool) = pool().await else { return };
    let (kind, repo) = declared_kind(&pool, "lorehub").await;
    // A second source of the kind cannot take a declared name.
    declare(
        &pool,
        declaration("review", &kind, 1, &[("branch.pushed", 2), ("mr.opened", 1)]),
    )
    .await;
    let sub = subscribe(&pool, &kind, &repo, &["branch.pushed", "mr.opened"], "u1").await;
    assert_eq!(
        dispatch(
            &pool,
            &unique("ev"),
            &request("review", &kind, &repo, "branch.pushed", 2)
        )
        .await,
        0
    );
    assert_eq!(
        dispatch(
            &pool,
            &unique("ev"),
            &request("lorehub", &kind, &repo, "branch.pushed", 2)
        )
        .await,
        0
    );
    assert_eq!(
        dispatch(
            &pool,
            &unique("ev"),
            &request("lorehub", &kind, &repo, "branch.pushed", 1)
        )
        .await,
        1
    );
    assert_eq!(
        dispatch(&pool, &unique("ev"), &request("review", &kind, &repo, "mr.opened", 1)).await,
        1
    );
    assert_eq!(deliveries_of(&pool, &sub).await.len(), 2);
}

#[tokio::test]
async fn a_type_a_newer_declaration_drops_is_not_matched() {
    let Some(pool) = pool().await else { return };
    let kind = unique("kind");
    let repo = unique("repo");
    declare(
        &pool,
        declaration("lorehub", &kind, 1, &[("branch.pushed", 1), ("lock.changed", 1)]),
    )
    .await;
    let sub = subscribe(&pool, &kind, &repo, &["branch.pushed", "lock.changed"], "u1").await;
    declare(&pool, declaration("lorehub", &kind, 2, &[("branch.pushed", 1)])).await;
    assert_eq!(
        dispatch(
            &pool,
            &unique("ev"),
            &request("lorehub", &kind, &repo, "lock.changed", 1)
        )
        .await,
        0
    );
    assert_eq!(
        dispatch(
            &pool,
            &unique("ev"),
            &request("lorehub", &kind, &repo, "branch.pushed", 1)
        )
        .await,
        1
    );
    assert_eq!(deliveries_of(&pool, &sub).await.len(), 1);
}

#[tokio::test]
async fn a_refused_dispatch_or_declaration_answers_ok() {
    let Some(pool) = pool().await else { return };
    let (kind, repo) = declared_kind(&pool, "lorehub").await;
    let sub = subscribe(&pool, &kind, &repo, &["branch.pushed"], "u1").await;
    let mut not_object = request("lorehub", &kind, &repo, "branch.pushed", 1);
    not_object.data = serde_json::json!(["main"]);
    assert_eq!(dispatch(&pool, &unique("ev"), &not_object).await, 0);
    assert_eq!(
        dispatch(&pool, &unique("ev"), &request("lorehub", &kind, &repo, "nope", 1)).await,
        0
    );
    let mut no_manage = declaration("lorehub", &kind, 9, &[("lock.changed", 1)]);
    no_manage.manage_actions.clear();
    declare(&pool, no_manage).await;
    assert_eq!(
        dispatch(
            &pool,
            &unique("ev"),
            &request("lorehub", &kind, &repo, "branch.pushed", 1)
        )
        .await,
        1
    );
    assert_eq!(deliveries_of(&pool, &sub).await.len(), 1);
}

#[tokio::test]
async fn user_deleted_disables_and_clears_only_that_users_subscriptions() {
    let Some(pool) = pool().await else { return };
    let (kind, repo) = declared_kind(&pool, "lorehub").await;
    let gone = unique("user");
    let kept = unique("user");
    let a = subscribe(&pool, &kind, &repo, &["branch.pushed"], &gone).await;
    let b = subscribe(&pool, &kind, &repo, &["branch.pushed"], &kept).await;
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(store::forget_creator(&mut conn, &gone).await.unwrap(), 1);
    let row = |id: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (String, Option<String>, Option<String>, i64)>(
                "SELECT state, disabled_reason, creator_id, revision FROM webhooks.subscriptions WHERE id = $1::uuid",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(
        row(a).await,
        ("disabled".to_string(), Some("creator_deleted".to_string()), None, 2)
    );
    assert_eq!(row(b).await, ("active".to_string(), None, Some(kept), 1));
    let event = unique("ev");
    assert_eq!(
        dispatch(&pool, &event, &request("lorehub", &kind, &repo, "branch.pushed", 1)).await,
        1
    );
}

#[tokio::test]
async fn the_secret_is_stored_sealed_to_its_row() {
    let Some(pool) = pool().await else { return };
    let kind = unique("kind");
    let id = subscribe(&pool, &kind, &unique("repo"), &["branch.pushed"], "u1").await;
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT secret_sealed FROM webhooks.subscriptions WHERE id = $1::uuid")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!sealed.windows(b"whsec_test".len()).any(|w| w == b"whsec_test"));
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(
        store::open_secret(&mut conn, &kek(), &id).await.unwrap().as_deref(),
        Some("whsec_test")
    );
    let other = Kek::parse("OTHER", "HyAhIiMkJSYnKCkqKywtLi8wMTIzNDU2Nzg5Ojs8PT4=").unwrap();
    assert_eq!(store::open_secret(&mut conn, &other, &id).await.unwrap(), None);
    // Moving the sealed value to another row does not open it there.
    let twin = subscribe(&pool, &kind, &unique("repo"), &["branch.pushed"], "u1").await;
    sqlx::query(
        "UPDATE webhooks.subscriptions t SET secret_nonce = s.secret_nonce, secret_sealed = s.secret_sealed \
         FROM webhooks.subscriptions s WHERE s.id = $1::uuid AND t.id = $2::uuid",
    )
    .bind(&id)
    .bind(&twin)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(store::open_secret(&mut conn, &kek(), &twin).await.unwrap(), None);
}

/// A malformed KEK fails `init`; an unset one passes it (the module-list harnesses build without
/// one) and fails `migrate`, which every real boot runs.
#[tokio::test]
async fn a_malformed_kek_fails_init_and_a_missing_one_fails_migrate() {
    let Some(pool) = test_pool().await else { return };
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let authz: Arc<dyn AuthzQuery> = Arc::new(NoAuthz);
    ctx.registry()
        .provide::<dyn AuthzQuery>(authzapi::authz_query_rpc::REGISTRY_KEY, authz);
    let unset = WebhooksModule::with_env(|_| None);
    unset.register(&ctx).unwrap();
    unset.init(&ctx).unwrap();
    let err = unset.migrate(&ctx).await.unwrap_err().to_string();
    assert!(err.contains(SECRETS_KEK_ENV) && err.contains("required"), "{err}");

    let malformed = WebhooksModule::with_env(|_| Some(OsString::from("c2hvcnQ=")));
    malformed.register(&ctx).unwrap();
    let err = malformed.init(&ctx).unwrap_err().to_string();
    assert!(err.contains(SECRETS_KEK_ENV) && err.contains("invalid"), "{err}");

    let bad_allowlist = WebhooksModule::with_env(|name| match name {
        SECRETS_KEK_ENV => Some(OsString::from(TEST_KEK)),
        _ => Some(OsString::from("10.0.0.0/8, hooks.lan")),
    });
    bad_allowlist.register(&ctx).unwrap();
    let err = bad_allowlist.init(&ctx).unwrap_err().to_string();
    assert!(
        err.contains(OUTBOUND_ALLOWLIST_ENV) && err.contains("hooks.lan"),
        "{err}"
    );

    let missing_roots = WebhooksModule::with_env(|name| match name {
        SECRETS_KEK_ENV => Some(OsString::from(TEST_KEK)),
        OUTBOUND_EXTRA_ROOTS_ENV => Some(OsString::from("no/such/webhooks-roots.pem")),
        _ => None,
    });
    missing_roots.register(&ctx).unwrap();
    let err = missing_roots.init(&ctx).unwrap_err().to_string();
    assert!(err.contains(OUTBOUND_EXTRA_ROOTS_ENV), "{err}");
}

/// Unset is no extra root; a bundle gives one root per certificate.
#[tokio::test]
async fn extra_roots_unset_is_none_and_a_bundle_is_each_certificate() {
    assert!(extra_roots(None).unwrap().is_empty());
    let (a, b) = (
        outbound::testing::HttpsReceiver::start().await,
        outbound::testing::HttpsReceiver::start().await,
    );
    let bundle = pem_file(&format!("{}{}", a.ca_pem(), b.ca_pem()));
    assert_eq!(extra_roots(Some(bundle.into())).unwrap().len(), 2);
}

/// A set variable whose file cannot be read, is empty, holds no PEM certificate or holds a
/// certificate that does not parse fails, naming the variable.
#[test]
fn extra_roots_refuses_an_unreadable_empty_or_malformed_file() {
    let unreadable = std::env::temp_dir().join(format!("{}.pem", unique("absent")));
    let cases = [
        unreadable,
        pem_file(""),
        pem_file("not a certificate\n"),
        pem_file("-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n"),
        pem_file("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"),
    ];
    for path in cases {
        let shown = path.display().to_string();
        let err = extra_roots(Some(path.into())).unwrap_err().to_string();
        assert!(err.contains(OUTBOUND_EXTRA_ROOTS_ENV), "{shown}: {err}");
    }
}

struct NoAuthz;

#[async_trait]
impl AuthzQuery for NoAuthz {
    async fn actions(&self, _: Principal, _: String, _: Option<String>) -> Result<Actions, Error> {
        unimplemented!("fan-out never asks authz")
    }
    async fn resources_for(
        &self,
        _: Principal,
        _: String,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<Resources, Error> {
        unimplemented!()
    }
    async fn roles(&self, _: String) -> Result<Vec<RoleInfo>, Error> {
        unimplemented!()
    }
    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unimplemented!()
    }
    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unimplemented!()
    }
    async fn grants_of(&self, _: Principal, _: String, _: Option<String>, _: u32) -> Result<GrantsPage, Error> {
        unimplemented!()
    }
    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        unimplemented!()
    }
    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unimplemented!()
    }
    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unimplemented!()
    }
}

async fn reset_subscription(pool: &PgPool, id: &str) {
    sqlx::query("DELETE FROM asyncevents.subscriptions WHERE subscription_id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

async fn emit<T: serde::Serialize>(ctx: &Context, pool: &PgPool, topic: &bus::EventType<T>, e: &T) {
    let mut tx = pool.begin().await.unwrap();
    ctx.bus().emit_tx(AnyTx::new(&mut *tx), topic, e).await.unwrap();
    tx.commit().await.unwrap();
}

/// Wires the module as `app::run` does and drives all three subscriptions through real deliveries.
#[tokio::test]
async fn init_wires_the_three_subscriptions() {
    let Some(pool) = pool().await else { return };
    for sub in [SOURCE_DECLARED_SUB.id, DISPATCH_REQUESTED_SUB.id, USER_DELETED_SUB.id] {
        reset_subscription(&pool, sub).await;
    }
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let authz: Arc<dyn AuthzQuery> = Arc::new(NoAuthz);
    ctx.registry()
        .provide::<dyn AuthzQuery>(authzapi::authz_query_rpc::REGISTRY_KEY, authz);
    let m = WebhooksModule::with_env(test_env);
    m.register(&ctx).unwrap();
    m.init(&ctx).unwrap();
    assert_eq!(m.kek.get(), Some(&kek()));
    transport.deliver_all().await.unwrap();

    let kind = unique("kind");
    let repo = unique("repo");
    let creator = unique("user");
    emit(
        &ctx,
        &pool,
        &webhooksevents::SOURCE_DECLARED,
        &declaration("lorehub", &kind, 1, &[("branch.pushed", 1)]),
    )
    .await;
    transport.deliver_all().await.unwrap();
    let sub = subscribe(&pool, &kind, &repo, &["branch.pushed"], &creator).await;
    emit(
        &ctx,
        &pool,
        &webhooksevents::DISPATCH_REQUESTED,
        &request("lorehub", &kind, &repo, "branch.pushed", 1),
    )
    .await;
    transport.deliver_all().await.unwrap();
    assert_eq!(deliveries_of(&pool, &sub).await.len(), 1);

    let deleted = accountsevents::UserDeleted {
        user_id: creator,
        handle: "gone".to_string(),
    };
    emit(&ctx, &pool, &accountsevents::USER_DELETED, &deleted).await;
    transport.deliver_all().await.unwrap();
    let state: String = sqlx::query_scalar("SELECT state FROM webhooks.subscriptions WHERE id = $1::uuid")
        .bind(&sub)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "disabled");
}
