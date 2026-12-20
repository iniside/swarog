//! The `User` ops against the local Postgres, with a fake authz answering per user and resource.

use std::collections::HashMap;
use std::fmt::Debug;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use authzapi::{Actions, AuthzQuery, GrantsPage, HoldersPage, Principal, ResourceAccess, Resources, RoleInfo};
use opsapi::{Error, Identity, Status};
use outbound::{Allowlist, Guard};
use sqlx::PgPool;
use webhooksapi::{User, DISABLED_BY_MANAGER, STATE_ACTIVE, STATE_DISABLED};
use webhooksevents::{DeclaredEventType, SourceDeclared, MAX_LOGGED_BODY_BYTES};

use crate::store;
use crate::tests::{declaration, declare, kek, pool, unique};
use crate::user::{WebhooksUser, URL_NOT_HTTPS, URL_NOT_PUBLIC, URL_NOT_VALID};

const URL: &str = "https://127.0.0.1/in";

/// Actions per `(user, resource)`; a user with none holds nothing.
#[derive(Default)]
struct FakeAuthz {
    held: Mutex<HashMap<(String, String), Vec<String>>>,
}

impl FakeAuthz {
    fn grant(&self, user: &str, resource: &str, actions: &[&str]) {
        self.held.lock().unwrap().insert(
            (user.to_string(), resource.to_string()),
            actions.iter().map(|a| a.to_string()).collect(),
        );
    }
}

#[async_trait]
impl AuthzQuery for FakeAuthz {
    async fn actions(&self, principal: Principal, _: String, resource: Option<String>) -> Result<Actions, Error> {
        let resource = resource.expect("webhooks always asks on the resource");
        let held = self
            .held
            .lock()
            .unwrap()
            .get(&(principal.id, resource))
            .cloned()
            .unwrap_or_default();
        Ok(Actions {
            global: Vec::new(),
            resource: held,
        })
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

struct Fixture {
    pool: PgPool,
    authz: Arc<FakeAuthz>,
    user: WebhooksUser,
    kind: String,
    repo: String,
    admin: String,
}

/// A kind declared by `lorehub` (manage `admin`, `branch.pushed` and `lock.changed` read with
/// `read`, `secret.changed` with `read_secrets`), a repository on it and its admin.
async fn fixture() -> Option<Fixture> {
    let pool = pool().await?;
    let kind = unique("kind");
    let mut d = declaration("lorehub", &kind, 1, &[("branch.pushed", 1), ("lock.changed", 1)]);
    d.event_types.push(DeclaredEventType {
        name: "secret.changed".to_string(),
        version: 1,
        description: "a secret changed".to_string(),
        read_action: "read_secrets".to_string(),
    });
    declare(&pool, d).await;
    let authz = Arc::new(FakeAuthz::default());
    let repo = unique("repo");
    let admin = unique("admin");
    authz.grant(&admin, &repo, &["read", "admin"]);
    let user = WebhooksUser::new(
        pool.clone(),
        kek(),
        authz.clone(),
        Guard::new(Allowlist::parse("127.0.0.1").unwrap()),
    );
    Some(Fixture {
        pool,
        authz,
        user,
        kind,
        repo,
        admin,
    })
}

fn me(user: &str) -> Identity {
    Identity::user(user)
}

fn types(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

fn status_of<T: Debug>(r: Result<T, Error>) -> Status {
    r.unwrap_err().status
}

impl Fixture {
    async fn create(&self, caller: &str, url: &str, event_types: &[&str]) -> Result<webhooksapi::Created, Error> {
        self.user
            .create(
                me(caller),
                self.kind.clone(),
                self.repo.clone(),
                url.to_string(),
                types(event_types),
                "ci".to_string(),
            )
            .await
    }

    async fn created(&self) -> webhooksapi::Created {
        self.create(&self.admin, URL, &["branch.pushed"]).await.unwrap()
    }

    async fn insert_delivery(&self, subscription: &str, body: &str, created_at: &str) -> String {
        sqlx::query_scalar(
            "INSERT INTO webhooks.deliveries (subscription_id, event_id, event_type, event_version, body, created_at) \
             VALUES ($1::uuid, $2, 'branch.pushed', 1, $3, $4::timestamptz) RETURNING id::text",
        )
        .bind(subscription)
        .bind(unique("ev"))
        .bind(body)
        .bind(created_at)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn a_reader_who_is_not_a_manager_is_forbidden_and_a_non_reader_not_found() {
    let Some(f) = fixture().await else { return };
    let sub = f.created().await.subscription;
    let reader = unique("reader");
    f.authz.grant(&reader, &f.repo, &["read"]);
    let stranger = unique("stranger");
    // A held action that is no read action does not let the caller see the resource.
    f.authz.grant(&stranger, &f.repo, &["admin"]);

    for (caller, want) in [(&reader, Status::Forbidden), (&stranger, Status::NotFound)] {
        let list = f.user.list(me(caller), f.kind.clone(), f.repo.clone()).await;
        assert_eq!(status_of(list), want, "list");
        assert_eq!(status_of(f.create(caller, URL, &["branch.pushed"]).await), want, "create");
        let update = f
            .user
            .update(me(caller), sub.id.clone(), sub.revision, None, None, Some("x".into()), None)
            .await;
        assert_eq!(status_of(update), want, "update");
        assert_eq!(status_of(f.user.delete(me(caller), sub.id.clone()).await), want, "delete");
        assert_eq!(status_of(f.user.rotate_secret(me(caller), sub.id.clone()).await), want, "rotate");
        let page = f.user.deliveries(me(caller), sub.id.clone(), String::new(), 10).await;
        assert_eq!(status_of(page), want, "deliveries");
    }
    let unknown = f
        .user
        .delete(me(&f.admin), "00000000-0000-4000-8000-000000000000".into())
        .await;
    assert_eq!(status_of(unknown), Status::NotFound);
    assert_eq!(status_of(f.user.delete(me(&f.admin), "not-a-uuid".into()).await), Status::NotFound);
    assert_eq!(f.user.list(me(&f.admin), f.kind.clone(), f.repo.clone()).await.unwrap(), vec![sub]);
}

#[tokio::test]
async fn a_type_the_caller_cannot_read_is_forbidden() {
    let Some(f) = fixture().await else { return };
    let r = f.create(&f.admin, URL, &["branch.pushed", "secret.changed"]).await;
    assert_eq!(status_of(r), Status::Forbidden);

    let sub = f.created().await.subscription;
    let update = f
        .user
        .update(
            me(&f.admin),
            sub.id.clone(),
            sub.revision,
            None,
            Some(types(&["secret.changed"])),
            None,
            None,
        )
        .await;
    assert_eq!(status_of(update), Status::Forbidden);

    let keeper = unique("keeper");
    f.authz.grant(&keeper, &f.repo, &["read", "read_secrets", "admin"]);
    let secret_sub = f
        .create(&keeper, URL, &["secret.changed"])
        .await
        .unwrap()
        .subscription;
    let disabled = f
        .user
        .update(me(&keeper), secret_sub.id.clone(), secret_sub.revision, None, None, None, Some(false))
        .await
        .unwrap();
    // Re-enabling makes the caller the creator, so it must read every type the subscription holds.
    let re_enable = f
        .user
        .update(me(&f.admin), disabled.id.clone(), disabled.revision, None, None, None, Some(true))
        .await;
    assert_eq!(status_of(re_enable), Status::Forbidden);
}

#[tokio::test]
async fn an_undeclared_type_and_a_url_not_https_or_refused_are_invalid() {
    let Some(f) = fixture().await else { return };
    assert_eq!(status_of(f.create(&f.admin, URL, &["nope"]).await), Status::Invalid);
    assert_eq!(status_of(f.create(&f.admin, URL, &[]).await), Status::Invalid);
    for url in [
        "http://127.0.0.1/in",
        "ftp://127.0.0.1/in",
        "https://10.1.2.3/in",
        "https://169.254.169.254/latest",
        "not a url",
    ] {
        let r = f.create(&f.admin, url, &["branch.pushed"]).await;
        assert_eq!(status_of(r), Status::Invalid, "{url}");
    }
    let sub = f.created().await.subscription;
    let update = f
        .user
        .update(
            me(&f.admin),
            sub.id.clone(),
            sub.revision,
            Some("http://127.0.0.1/in".into()),
            None,
            None,
            None,
        )
        .await;
    assert_eq!(status_of(update), Status::Invalid);
    let update = f
        .user
        .update(me(&f.admin), sub.id.clone(), sub.revision, None, Some(types(&["nope"])), None, None)
        .await;
    assert_eq!(status_of(update), Status::Invalid);
    assert_eq!(f.user.list(me(&f.admin), f.kind.clone(), f.repo.clone()).await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_refused_url_names_neither_the_address_nor_the_resolver_error() {
    let Some(f) = fixture().await else { return };
    for (url, want) in [
        ("http://127.0.0.1/in", URL_NOT_HTTPS),
        ("not a url", URL_NOT_VALID),
        ("https://10.1.2.3/in", URL_NOT_PUBLIC),
        ("https://169.254.169.254/latest", URL_NOT_PUBLIC),
        ("https://no-such-host.invalid/in", URL_NOT_PUBLIC),
    ] {
        let e = f.create(&f.admin, url, &["branch.pushed"]).await.unwrap_err();
        assert_eq!((e.status, e.msg.as_str()), (Status::Invalid, want), "{url}");
    }
}

#[tokio::test]
async fn update_is_compare_and_set_on_revision_and_re_enable_resets_and_takes_over() {
    let Some(f) = fixture().await else { return };
    let sub = f.created().await.subscription;
    let changed = f
        .user
        .update(
            me(&f.admin),
            sub.id.clone(),
            sub.revision,
            Some("https://127.0.0.1/other".into()),
            Some(types(&["lock.changed", "branch.pushed", "lock.changed"])),
            Some("deploys".into()),
            None,
        )
        .await
        .unwrap();
    assert_eq!(changed.revision, sub.revision + 1);
    assert_eq!(changed.url, "https://127.0.0.1/other");
    assert_eq!(changed.event_types, types(&["lock.changed", "branch.pushed"]));
    assert_eq!(changed.description, "deploys");

    let stale = f
        .user
        .update(me(&f.admin), sub.id.clone(), sub.revision, None, None, Some("old form".into()), None)
        .await;
    assert_eq!(status_of(stale), Status::Conflict);

    let disabled = f
        .user
        .update(me(&f.admin), sub.id.clone(), changed.revision, None, None, None, Some(false))
        .await
        .unwrap();
    assert_eq!(disabled.state, STATE_DISABLED);
    assert_eq!(disabled.disabled_reason.as_deref(), Some(DISABLED_BY_MANAGER));
    sqlx::query("UPDATE webhooks.subscriptions SET consecutive_failures = 3 WHERE id = $1::uuid")
        .bind(&sub.id)
        .execute(&f.pool)
        .await
        .unwrap();

    let other = unique("admin");
    f.authz.grant(&other, &f.repo, &["read", "admin"]);
    let enabled = f
        .user
        .update(me(&other), sub.id.clone(), disabled.revision, None, None, None, Some(true))
        .await
        .unwrap();
    assert_eq!(enabled.state, STATE_ACTIVE);
    assert_eq!(enabled.disabled_reason, None);
    assert_eq!(enabled.consecutive_failures, 0);
    assert_eq!(enabled.creator_id.as_deref(), Some(other.as_str()));
    assert_eq!(enabled.revision, disabled.revision + 1);
}

#[tokio::test]
async fn changing_the_event_types_makes_the_caller_the_creator_and_other_changes_keep_it() {
    let Some(f) = fixture().await else { return };
    let sub = f.created().await.subscription;
    let other = unique("admin");
    f.authz.grant(&other, &f.repo, &["read", "admin"]);

    let described = f
        .user
        .update(me(&other), sub.id.clone(), sub.revision, None, None, Some("deploys".into()), None)
        .await
        .unwrap();
    assert_eq!(described.creator_id.as_deref(), Some(f.admin.as_str()));

    let retyped = f
        .user
        .update(
            me(&other),
            sub.id.clone(),
            described.revision,
            None,
            Some(types(&["branch.pushed", "lock.changed"])),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(retyped.creator_id.as_deref(), Some(other.as_str()));

    // The same set in another order is no change of types.
    let reordered = f
        .user
        .update(
            me(&f.admin),
            sub.id.clone(),
            retyped.revision,
            Some("https://127.0.0.1/other".into()),
            Some(types(&["lock.changed", "branch.pushed"])),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(reordered.creator_id.as_deref(), Some(other.as_str()));

    let stale = f
        .user
        .update(me(&f.admin), sub.id.clone(), retyped.revision, None, Some(types(&["branch.pushed"])), None, None)
        .await;
    assert_eq!(status_of(stale), Status::Conflict);
    let listed = f.user.list(me(&f.admin), f.kind.clone(), f.repo.clone()).await.unwrap();
    let stored = listed.into_iter().find(|s| s.id == sub.id).unwrap();
    assert_eq!(stored.creator_id.as_deref(), Some(other.as_str()));
    assert_eq!(stored.event_types, types(&["lock.changed", "branch.pushed"]));
    assert_eq!(stored.revision, reordered.revision);
}

#[tokio::test]
async fn delivery_reads_cut_bodies_while_the_stored_envelope_stays_whole() {
    let Some(f) = fixture().await else { return };
    let sub = f.created().await.subscription;
    // A two-byte character straddles the cut, which must fall on a character boundary.
    let body = format!("{}é{}", "a".repeat(MAX_LOGGED_BODY_BYTES - 1), "b".repeat(10 * 1024));
    let id = f.insert_delivery(&sub.id, &body, "2026-12-20T10:00:00Z").await;
    sqlx::query(
        "INSERT INTO webhooks.attempts (delivery_id, number, status, duration_ms, response_body, response_truncated) \
         VALUES ($1::uuid, 1, 500, 12, $2, true), ($1::uuid, 2, 200, 9, 'ok', false)",
    )
    .bind(&id)
    .bind("r".repeat(4096))
    .execute(&f.pool)
    .await
    .unwrap();

    let d = f.user.delivery(me(&f.admin), id.clone()).await.unwrap();
    assert!(d.request_truncated);
    assert_eq!(d.request_body, "a".repeat(MAX_LOGGED_BODY_BYTES - 1));
    assert_eq!(d.subscription_id, sub.id);
    assert_eq!(d.summary.id, id);
    assert_eq!(d.summary.last_status, Some(200));
    let numbers: Vec<u32> = d.attempts.iter().map(|a| a.number).collect();
    assert_eq!(numbers, vec![1, 2]);
    assert_eq!(d.attempts[0].response_body.len(), 4096);
    assert!(d.attempts[0].response_truncated);
    assert_eq!(d.attempts[1].response_body, "ok");
    assert!(!d.attempts[1].response_truncated);
    let stored: String = sqlx::query_scalar("SELECT body FROM webhooks.deliveries WHERE id = $1::uuid")
        .bind(&id)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(stored, body);

    let small = f.insert_delivery(&sub.id, "{}", "2026-12-20T10:00:01Z").await;
    let d = f.user.delivery(me(&f.admin), small).await.unwrap();
    assert_eq!((d.request_body.as_str(), d.request_truncated), ("{}", false));

    let reader = unique("reader");
    f.authz.grant(&reader, &f.repo, &["read"]);
    assert_eq!(status_of(f.user.delivery(me(&reader), id.clone()).await), Status::Forbidden);
    assert_eq!(status_of(f.user.delivery(me(&unique("x")), id).await), Status::NotFound);
}

#[tokio::test]
async fn deliveries_page_newest_first_through_the_cursor() {
    let Some(f) = fixture().await else { return };
    let sub = f.created().await.subscription;
    let oldest = f.insert_delivery(&sub.id, "{}", "2026-12-20T10:00:00.000001Z").await;
    let middle = f.insert_delivery(&sub.id, "{}", "2026-12-20T10:00:00.000002Z").await;
    let newest = f.insert_delivery(&sub.id, "{}", "2026-12-20T10:00:00.000003Z").await;

    let first = f
        .user
        .deliveries(me(&f.admin), sub.id.clone(), String::new(), 2)
        .await
        .unwrap();
    let ids: Vec<&str> = first.deliveries.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, vec![newest.as_str(), middle.as_str()]);
    assert!(!first.next_cursor.is_empty());
    let second = f
        .user
        .deliveries(me(&f.admin), sub.id.clone(), first.next_cursor, 2)
        .await
        .unwrap();
    let ids: Vec<&str> = second.deliveries.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, vec![oldest.as_str()]);
    assert_eq!(second.next_cursor, "");
    assert!(second.deliveries[0].next_attempt_at.is_some());

    let zero = f.user.deliveries(me(&f.admin), sub.id.clone(), String::new(), 0).await;
    assert_eq!(status_of(zero), Status::Invalid);
    let bad = f.user.deliveries(me(&f.admin), sub.id.clone(), "x.y".into(), 2).await;
    assert_eq!(status_of(bad), Status::Invalid);
    // Postgres' first timestamptz still pages; a cursor past either end of its range is malformed
    // rather than a store failure.
    let first_instant = format!("-210866803200000000.{oldest}");
    let page = f.user.deliveries(me(&f.admin), sub.id.clone(), first_instant, 2).await.unwrap();
    assert!(page.deliveries.is_empty());
    for micros in ["-210866804200000000", &i64::MIN.to_string(), &i64::MAX.to_string()] {
        let cursor = format!("{micros}.{oldest}");
        let r = f.user.deliveries(me(&f.admin), sub.id.clone(), cursor, 2).await;
        assert_eq!(status_of(r), Status::Invalid, "{micros}");
    }

    let listed = f.user.list(me(&f.admin), f.kind.clone(), f.repo.clone()).await.unwrap();
    let last = listed[0].last_delivery.as_ref().unwrap();
    assert_eq!(last.delivery_id, newest);
    assert_eq!((last.attempted_at.as_deref(), last.status), (None, None));
}

#[tokio::test]
async fn the_secret_is_stored_sealed_and_shown_only_by_create_and_rotate() {
    let Some(f) = fixture().await else { return };
    let created = f.created().await;
    let id = created.subscription.id.clone();
    assert!(created.secret.starts_with(webhooksapi::SECRET_PREFIX));
    assert_eq!(created.secret.len(), webhooksapi::SECRET_PREFIX.len() + 44);
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT secret_sealed FROM webhooks.subscriptions WHERE id = $1::uuid")
        .bind(&id)
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert!(!sealed.windows(created.secret.len()).any(|w| w == created.secret.as_bytes()));
    let mut conn = f.pool.acquire().await.unwrap();
    assert_eq!(
        store::open_secret(&mut conn, &kek(), &id).await.unwrap().as_deref(),
        Some(created.secret.as_str())
    );

    let listed = f.user.list(me(&f.admin), f.kind.clone(), f.repo.clone()).await.unwrap();
    let updated = f
        .user
        .update(me(&f.admin), id.clone(), created.subscription.revision, None, None, Some("d".into()), None)
        .await
        .unwrap();
    for shown in [serde_json::to_string(&listed).unwrap(), serde_json::to_string(&updated).unwrap()] {
        assert!(!shown.contains(&created.secret[webhooksapi::SECRET_PREFIX.len()..]));
    }

    let rotated = f.user.rotate_secret(me(&f.admin), id.clone()).await.unwrap();
    assert_ne!(rotated.secret, created.secret);
    assert_eq!(rotated.revision, updated.revision + 1);
    assert_eq!(
        store::open_secret(&mut conn, &kek(), &id).await.unwrap().as_deref(),
        Some(rotated.secret.as_str())
    );
}

#[tokio::test]
async fn two_sources_of_one_kind_need_both_manage_actions() {
    let Some(f) = fixture().await else { return };
    declare(
        &f.pool,
        SourceDeclared {
            manage_actions: vec!["maintain".to_string()],
            ..declaration("review", &f.kind, 1, &[("merge_request.opened", 1)])
        },
    )
    .await;
    let r = f.create(&f.admin, URL, &["branch.pushed"]).await;
    assert_eq!(status_of(r), Status::Forbidden);

    let both = unique("both");
    f.authz.grant(&both, &f.repo, &["read", "admin", "maintain"]);
    let created = f
        .create(&both, URL, &["branch.pushed", "merge_request.opened"])
        .await
        .unwrap();
    assert_eq!(created.subscription.creator_id.as_deref(), Some(both.as_str()));

    let offered: Vec<(String, String)> = f
        .user
        .sources(me(&both), f.kind.clone())
        .await
        .unwrap()
        .into_iter()
        .map(|t| (t.name, t.source))
        .collect();
    assert!(offered.contains(&("merge_request.opened".to_string(), "review".to_string())));
    assert!(offered.contains(&("branch.pushed".to_string(), "lorehub".to_string())));
    assert!(f.user.sources(me(&both), unique("kind")).await.unwrap().is_empty());
}
