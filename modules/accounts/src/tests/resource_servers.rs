//! The resource server registry: `declare_resource_server`'s field, authz, size and conflict
//! checks, the boot size check over stored rows, and the lookup by resource.

use std::collections::BTreeMap;

use accountsapi::{ResourceServer, ResourceServers as _};
use authzapi::{Actions, AuthzQuery, HoldersPage, Principal, Resources};
use opsapi::Status;

use super::*;
use crate::providers::ProviderConfig;
use crate::resource_servers::{all, lock_tx, matching, resource_id};

struct Unasked;

#[async_trait]
impl AuthzQuery for Unasked {
    async fn actions(&self, _: Principal, _: String, _: Option<String>) -> Result<Actions, Error> {
        unreachable!("a declaration asks authz nothing")
    }

    async fn resources_for(&self, _: Principal, _: String, _: String, _: Option<String>, _: u32) -> Result<Resources, Error> {
        unreachable!("a declaration asks authz nothing")
    }

    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("a declaration asks authz nothing")
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("a declaration asks authz nothing")
    }
}

/// Lowercase hex, so it names a host and an owner alike.
fn tag() -> String {
    format!("{:016x}", rand::random::<u64>())
}

fn declaration(tag: &str) -> ResourceServer {
    ResourceServer {
        owner: format!("t-{tag}"),
        audience: format!("https://{tag}.example"),
        resource_template: format!("https://{tag}.example/r/{{id}}"),
        resource_id_template: "r-{id}".into(),
        kind: "probe".into(),
        required_action: "read".into(),
        actions: vec!["read".into(), "write".into()],
    }
}

/// Within every field rule, but its largest token is over [`accountsapi::MAX_ACCESS_TOKEN_BYTES`].
fn oversized(tag: &str) -> ResourceServer {
    let actions: Vec<String> = (0..authzapi::MAX_ACTIONS).map(|i| format!("{i:0>64}")).collect();
    let server = ResourceServer { required_action: actions[0].clone(), actions, ..declaration(tag) };
    server.validate().unwrap();
    server
}

fn set_authz(svc: &Service) {
    svc.authz.set(Arc::new(Unasked)).unwrap_or_else(|_| panic!("a fresh service has no authz query"));
}

/// The live-DB service with an authz query.
async fn declaring(pool: &PgPool) -> Arc<Service> {
    let (_ctx, svc) = wired(pool).await;
    set_authz(&svc);
    svc
}

/// A pool pointed at a port nothing listens on, failing an acquire within 250 ms.
fn dead_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(250))
        .connect_lazy("postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable")
        .unwrap()
}

fn dead_service() -> Service {
    let pool = dead_pool();
    Service {
        tokens: crate::jwt::Tokens::new(
            pool.clone(),
            "accounts",
            accountsapi::DEFAULT_OIDC_ISSUER.to_string(),
            Arc::default(),
        ),
        store: Store { pool },
        bus: Arc::new(bus::Bus::new()),
        open_registration: false,
        providers: OnceLock::new(),
        argon_permits: Arc::new(Semaphore::new(2)),
        login_slots: Arc::new(Semaphore::new(32)),
        verifier: Arc::new(ArgonVerifier),
        authz: OnceLock::new(),
    }
}

async fn stored(pool: &PgPool, owner: &str) -> Option<ResourceServer> {
    let mut conn = pool.acquire().await.unwrap();
    all(&mut conn).await.unwrap().into_iter().find(|server| server.owner == owner)
}

async fn forget(pool: &PgPool, owners: &[&str]) {
    sqlx::query("DELETE FROM accounts.resource_servers WHERE owner = ANY($1)")
        .bind(owners)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_valid_declaration_stores_its_row_and_a_repeat_keeps_it() {
    let Some(pool) = test_pool().await else { return };
    let svc = declaring(&pool).await;
    let server = declaration(&tag());

    svc.declare_resource_server(server.clone()).await.unwrap();
    svc.declare_resource_server(server.clone()).await.unwrap();
    assert_eq!(stored(&pool, &server.owner).await, Some(server.clone()));
    forget(&pool, &[&server.owner]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redeclaration_replaces_the_owners_row_with_a_new_audience_and_template() {
    let Some(pool) = test_pool().await else { return };
    let svc = declaring(&pool).await;
    let first = declaration(&tag());
    svc.declare_resource_server(first.clone()).await.unwrap();

    let second = ResourceServer {
        owner: first.owner.clone(),
        actions: vec!["read".into()],
        ..declaration(&tag())
    };
    svc.declare_resource_server(second.clone()).await.unwrap();
    assert_eq!(stored(&pool, &first.owner).await, Some(second));

    let heir = ResourceServer { owner: format!("{}-heir", first.owner), ..first.clone() };
    svc.declare_resource_server(heir.clone()).await.expect("the replaced audience and template are free");
    forget(&pool, &[&first.owner, &heir.owner]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_owner_on_the_same_audience_is_conflict() {
    let Some(pool) = test_pool().await else { return };
    let svc = declaring(&pool).await;
    let first = declaration(&tag());
    svc.declare_resource_server(first.clone()).await.unwrap();

    let second = ResourceServer { audience: first.audience.clone(), ..declaration(&tag()) };
    let err = svc.declare_resource_server(second.clone()).await.unwrap_err();
    assert_eq!(err.status, Status::Conflict, "{err:?}");
    assert_eq!(stored(&pool, &second.owner).await, None);
    forget(&pool, &[&first.owner]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_overlapping_template_of_another_owner_is_conflict_and_a_disjoint_one_stores() {
    let Some(pool) = test_pool().await else { return };
    let svc = declaring(&pool).await;
    let host = tag();
    let first = declaration(&host);
    svc.declare_resource_server(first.clone()).await.unwrap();

    let overlapping =
        ResourceServer { resource_template: format!("https://{host}.example/r/{{id}}a"), ..declaration(&tag()) };
    let err = svc.declare_resource_server(overlapping.clone()).await.unwrap_err();
    assert_eq!(err.status, Status::Conflict, "{err:?}");
    assert_eq!(stored(&pool, &overlapping.owner).await, None);

    let disjoint =
        ResourceServer { resource_template: format!("https://{host}.example/r/x{{id}}"), ..declaration(&tag()) };
    svc.declare_resource_server(disjoint.clone()).await.unwrap();
    forget(&pool, &[&first.owner, &disjoint.owner]).await;
}

/// The dead pool is the I/O witness: a valid declaration with an authz query reaches it and
/// answers Internal.
#[tokio::test]
async fn a_malformed_field_is_invalid_before_any_io_and_no_authz_is_unavailable() {
    let bare = dead_service();
    let with_authz = dead_service();
    set_authz(&with_authz);
    let malformed = ResourceServer { audience: "ftp://h.example".into(), ..declaration(&tag()) };

    for svc in [&bare, &with_authz] {
        let err = svc.declare_resource_server(malformed.clone()).await.unwrap_err();
        assert_eq!(err.status, Status::Invalid, "{err:?}");
    }
    let err = bare.declare_resource_server(declaration(&tag())).await.unwrap_err();
    assert_eq!((err.status, err.msg.as_str()), (Status::Unavailable, crate::resource_servers::NO_AUTHZ));
    let err = with_authz.declare_resource_server(declaration(&tag())).await.unwrap_err();
    assert_eq!(err.status, Status::Internal, "{err:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declaration_whose_largest_token_is_over_the_bound_is_invalid() {
    let Some(pool) = test_pool().await else { return };
    let svc = declaring(&pool).await;
    let server = oversized(&tag());

    let err = svc.declare_resource_server(server.clone()).await.unwrap_err();
    assert_eq!(err.status, Status::Invalid, "{err:?}");
    assert!(err.msg.contains("bytes"), "{}", err.msg);
    assert_eq!(stored(&pool, &server.owner).await, None);
}

/// A held registry lock queues both declarations, so the second runs only after the first
/// committed, and its overlap check sees that row.
#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_overlapping_declarations_store_exactly_one() {
    let Some(pool) = test_pool().await else { return };
    let svc = declaring(&pool).await;
    let host = tag();
    let a = declaration(&host);
    let b = ResourceServer { resource_template: format!("https://{host}.example/r/{{id}}a"), ..declaration(&tag()) };

    let mut holder = pool.begin().await.unwrap();
    lock_tx(&mut holder).await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *holder).await.unwrap();
    let declare = |server: ResourceServer| {
        let svc = svc.clone();
        tokio::spawn(async move { svc.declare_resource_server(server).await })
    };
    let (first, second) = (declare(a.clone()), declare(b.clone()));
    let mut waiting = 0;
    for _ in 0..4000 {
        waiting = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_stat_activity WHERE $1::int = ANY(pg_blocking_pids(pid))",
        )
        .bind(pid)
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    holder.rollback().await.unwrap();
    let outcomes = [first.await.unwrap(), second.await.unwrap()];
    assert!(waiting >= 2, "the declarations never queued on the registry lock: {outcomes:?}");

    let won: Vec<_> = outcomes.iter().filter(|outcome| outcome.is_ok()).collect();
    let conflicts = outcomes.iter().filter(|o| matches!(o, Err(e) if e.status == Status::Conflict)).count();
    assert_eq!((won.len(), conflicts), (1, 1), "{outcomes:?}");
    let rows = [stored(&pool, &a.owner).await.is_some(), stored(&pool, &b.owner).await.is_some()];
    assert_eq!(rows.iter().filter(|row| **row).count(), 1, "{rows:?}");
    forget(&pool, &[&a.owner, &b.owner]).await;
}

/// The row is inserted in a rolled-back transaction, past the declaration's own bound, so no
/// other test's boot sees it.
#[tokio::test(flavor = "multi_thread")]
async fn the_boot_size_check_refuses_a_stored_row_too_long_for_the_issuer() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    svc.tokens.check_token_size(&mut tx).await.unwrap();

    let server = oversized(&tag());
    sqlx::query(
        "INSERT INTO accounts.resource_servers \
                (owner, audience, resource_template, resource_id_template, kind, required_action, actions) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(&server.owner)
    .bind(&server.audience)
    .bind(&server.resource_template)
    .bind(&server.resource_id_template)
    .bind(&server.kind)
    .bind(&server.required_action)
    .bind(&server.actions)
    .execute(&mut *tx)
    .await
    .unwrap();
    let err = svc.tokens.check_token_size(&mut tx).await.unwrap_err().to_string();
    tx.rollback().await.unwrap();
    assert!(err.contains(&format!("resource server {}", server.owner)), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn lookup_by_resource_finds_the_row_and_the_id() {
    let Some(pool) = test_pool().await else { return };
    let svc = declaring(&pool).await;
    let host = tag();
    let server = ResourceServer { resource_template: format!("https://{host}.example/r/{{id}}/view"), ..declaration(&host) };
    svc.declare_resource_server(server.clone()).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let resource = |id: &str| format!("https://{host}.example/r/{id}/view");

    for id in ["0123456789abcdef0123456789abcdef", "0", &"f".repeat(accountsapi::MAX_RESOURCE_ID_BYTES)] {
        let found = matching(&mut conn, &resource(id)).await.unwrap();
        assert_eq!(found, vec![(server.clone(), id.to_string())]);
    }
    for id in ["", "ABCDEF", "xyz", "ab/cd", &"f".repeat(accountsapi::MAX_RESOURCE_ID_BYTES + 1)] {
        assert_eq!(matching(&mut conn, &resource(id)).await.unwrap(), Vec::new(), "id {id:?}");
    }
    drop(conn);
    forget(&pool, &[&server.owner]).await;
}

#[test]
fn the_id_is_what_lies_between_the_prefix_and_the_suffix() {
    assert_eq!(resource_id("https://h/{id}a", "https://h/abca"), Some("abc"));
    assert_eq!(resource_id("https://h/{id}", "https://h/x0"), None);
    assert_eq!(resource_id("https://h/x{id}", "https://h/x"), None);
    assert_eq!(resource_id("https://h/{id}/a", "https://g/0/a"), None);
}

/// `init` takes the authz query the registry holds, and the registry serves the declaration
/// op under `accounts.resource_servers`: with the query it stores, without it it answers
/// Unavailable.
#[tokio::test(flavor = "multi_thread")]
async fn init_takes_the_authz_query_the_registry_holds() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    for provided in [false, true] {
        let transport = asyncevents::testing::transport(pool.clone());
        let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
        if provided {
            ctx.registry().provide::<dyn AuthzQuery>(registry::key("authz", "authz_query"), Arc::new(Unasked));
        }
        let accounts = Accounts::with_signing_kek(dev_kek());
        accounts.register(&ctx).unwrap();
        let providers = ProviderConfig::from_vars(&BTreeMap::new()).unwrap();
        accounts.init_with(&ctx, providers, true, Vec::new(), accountsapi::DEFAULT_OIDC_ISSUER).unwrap();

        let declared = ctx
            .registry()
            .require::<dyn accountsapi::ResourceServers>(&registry::key("accounts", "resource_servers"));
        let server = declaration(&tag());
        let outcome = declared.declare_resource_server(server.clone()).await;
        if provided {
            outcome.unwrap();
            assert_eq!(stored(&pool, &server.owner).await, Some(server.clone()));
            forget(&pool, &[&server.owner]).await;
        } else {
            assert_eq!(outcome.unwrap_err().status, Status::Unavailable);
        }
    }
}
