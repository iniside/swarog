//! The resource server registry: the declaration's checks, its lock and its row, the query's
//! answers, and the pure template overlap and lookup.

use super::*;
use crate::resource_servers::{canonical_audience, resource_id, resource_templates_overlap};
use crate::service::RESOURCE_SERVER_LOCK_WAIT;
use crate::store::resource_servers_lock_key;
use authzapi::{
    ResourceAccess, ResourceGrant, ResourceServer, AUDIENCE_TAKEN, MAX_RESOURCE_AUDIENCE_BYTES,
    MAX_RESOURCE_GRANT_BYTES, MAX_RESOURCE_ID_BYTES, MAX_RESOURCE_URL_BYTES, RESOURCE_TEMPLATE_OVERLAPS,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// Sorted, as `declare_kind` stores a catalog.
const CATALOG: &[&str] = &["admin", "create-repo", "read", "write"];

/// A server for `kind` on a host named after it, carrying every action but `create-repo`.
fn server_of(kind: &str) -> ResourceServer {
    ResourceServer {
        audience: format!("https://{kind}.example"),
        resource_template: format!("https://{kind}.example/r/{{id}}"),
        resource_id_template: "urc-{id}".into(),
        resource_wildcard: "urc-*".into(),
        required_action: "read".into(),
        actions: strings(&["admin", "read", "write"]),
        root_domains: root_domains_of(kind),
    }
}

fn root_domains_of(kind: &str) -> Vec<String> {
    vec![format!("{kind}.example"), "example.net".into()]
}

/// A fresh kind of [`CATALOG`] owned by [`OWNER`].
async fn declared_kind(svc: &Service, pool: &PgPool, tag: &str) -> String {
    let kind = unique_kind(pool, tag).await;
    declare(svc, &kind, CATALOG).await;
    kind
}

async fn declare_server(svc: &Service, kind: &str, server: ResourceServer) -> Result<(), Error> {
    svc.declare_resource_server(kind.into(), OWNER.into(), server).await
}

async fn stored(svc: &Service, kind: &str) -> Option<ResourceServer> {
    let mut conn = svc.store.pool.acquire().await.unwrap();
    let rows = svc.store.resource_servers(&mut conn).await.unwrap();
    rows.into_iter().find(|row| row.kind == kind).map(|row| row.server)
}

/// A pool whose sessions carry `application_name` `app`, so a test counts only its own.
async fn own_pool(app: &str) -> PgPool {
    let options: PgConnectOptions = testdb::dsn().parse().unwrap();
    PgPoolOptions::new()
        .connect_with(options.application_name(app))
        .await
        .unwrap()
}

/// Polls until `n` sessions named `app` wait behind `holder`.
async fn own_waiters(pool: &PgPool, app: &str, holder: i32, n: i64) -> bool {
    for _ in 0..4000 {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE application_name = $1 AND wait_event_type = 'Lock' \
                AND $2::int = ANY(pg_blocking_pids(pid))",
        )
        .bind(app)
        .bind(holder)
        .fetch_one(pool)
        .await
        .unwrap();
        if count >= n {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    false
}

// ---- the declaration -----------------------------------------------------------------------

#[tokio::test]
async fn a_declaration_stores_its_row_and_a_repeat_keeps_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = declared_kind(&svc, &pool, "rs-store").await;

    for _ in 0..2 {
        declare_server(&svc, &kind, server_of(&kind)).await.unwrap();
        assert_eq!(stored(&svc, &kind).await, Some(server_of(&kind)));
    }
    cleanup(&pool, &[&kind], &[]).await;
}

#[tokio::test]
async fn a_redeclaration_replaces_the_row_and_frees_the_old_audience_and_template() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = declared_kind(&svc, &pool, "rs-replace").await;
    let heir = declared_kind(&svc, &pool, "rs-heir").await;
    declare_server(&svc, &kind, server_of(&kind)).await.unwrap();

    let second = ResourceServer {
        audience: format!("https://{kind}.example/v2"),
        resource_template: format!("https://{kind}.example/v2/{{id}}"),
        resource_id_template: "v2-{id}".into(),
        resource_wildcard: "v2-*".into(),
        required_action: "write".into(),
        actions: strings(&["write"]),
        root_domains: Vec::new(),
    };
    declare_server(&svc, &kind, second.clone()).await.unwrap();
    assert_eq!(stored(&svc, &kind).await, Some(second));

    declare_server(&svc, &heir, server_of(&kind))
        .await
        .expect("the replaced audience and template are free");
    cleanup(&pool, &[&kind, &heir], &[]).await;
}

#[tokio::test]
async fn an_undeclared_kind_or_another_owners_kind_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = declared_kind(&svc, &pool, "rs-owner").await;
    let undeclared = unique_kind(&pool, "rs-none").await;

    let foreign = svc
        .declare_resource_server(kind.clone(), "owner-b".into(), server_of(&kind))
        .await;
    expect_err(foreign, Status::Conflict, KIND_OWNED_ELSEWHERE);
    expect_err(
        declare_server(&svc, &undeclared, server_of(&undeclared)).await,
        Status::NotFound,
        UNKNOWN_KIND,
    );
    assert_eq!(stored(&svc, &kind).await, None);
    cleanup(&pool, &[&kind], &[]).await;
}

#[tokio::test]
async fn an_action_outside_the_catalog_is_unknown_action() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = declared_kind(&svc, &pool, "rs-action").await;

    let server = ResourceServer {
        actions: strings(&["read", "fly"]),
        ..server_of(&kind)
    };
    expect_err(
        declare_server(&svc, &kind, server).await,
        Status::Invalid,
        UNKNOWN_ACTION,
    );
    assert_eq!(stored(&svc, &kind).await, None);
    cleanup(&pool, &[&kind], &[]).await;
}

/// The URL parser lowercases the host, writes an empty path as `/` and drops a default port.
#[tokio::test]
async fn another_kinds_audience_in_any_spelling_is_audience_taken() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let a = declared_kind(&svc, &pool, "rs-aud-a").await;
    let b = declared_kind(&svc, &pool, "rs-aud-b").await;
    declare_server(&svc, &a, server_of(&a)).await.unwrap();

    let host = a.to_uppercase();
    let spellings = [
        format!("https://{a}.example"),
        format!("https://{host}.EXAMPLE/"),
        format!("https://{a}.example:443"),
    ];
    for audience in spellings {
        let server = ResourceServer {
            audience: audience.clone(),
            ..server_of(&b)
        };
        expect_err(declare_server(&svc, &b, server).await, Status::Conflict, AUDIENCE_TAKEN);
    }
    assert_eq!(stored(&svc, &b).await, None);
    let elsewhere = ResourceServer {
        audience: format!("https://{a}.example/b"),
        ..server_of(&b)
    };
    declare_server(&svc, &b, elsewhere.clone()).await.unwrap();
    assert_eq!(stored(&svc, &b).await, Some(elsewhere));
    cleanup(&pool, &[&a, &b], &[]).await;
}

#[tokio::test]
async fn an_overlapping_template_of_another_kind_is_refused_and_a_disjoint_one_stores() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let a = declared_kind(&svc, &pool, "rs-tpl-a").await;
    let b = declared_kind(&svc, &pool, "rs-tpl-b").await;
    declare_server(&svc, &a, server_of(&a)).await.unwrap();

    let overlapping = ResourceServer {
        resource_template: format!("https://{a}.example/r/{{id}}a"),
        ..server_of(&b)
    };
    expect_err(
        declare_server(&svc, &b, overlapping).await,
        Status::Conflict,
        RESOURCE_TEMPLATE_OVERLAPS,
    );
    assert_eq!(stored(&svc, &b).await, None);
    let disjoint = ResourceServer {
        resource_template: format!("https://{a}.example/r/x{{id}}"),
        ..server_of(&b)
    };
    declare_server(&svc, &b, disjoint.clone()).await.unwrap();
    assert_eq!(stored(&svc, &b).await, Some(disjoint));
    cleanup(&pool, &[&a, &b], &[]).await;
}

#[tokio::test]
async fn a_declaration_over_the_grant_bound_is_invalid_and_stores_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = declared_kind(&svc, &pool, "rs-bound").await;

    let actions: Vec<String> = (0..16).map(|i| format!("{i:0>64}")).collect();
    let server = ResourceServer {
        required_action: actions[0].clone(),
        actions,
        ..server_of(&kind)
    };
    let err = declare_server(&svc, &kind, server).await.unwrap_err();
    assert_eq!(err.status, Status::Invalid, "{err:?}");
    assert!(err.msg.contains(&MAX_RESOURCE_GRANT_BYTES.to_string()), "{}", err.msg);
    assert_eq!(stored(&svc, &kind).await, None);
    cleanup(&pool, &[&kind], &[]).await;
}

#[tokio::test]
async fn migrate_refuses_a_resource_servers_table_without_root_domains() {
    let Some(pool) = test_pool().await else { return };
    let schema: String = sqlx::query_scalar("SELECT 'authz_stale_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let run = |sql: String| {
        let pool = pool.clone();
        async move { sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap() }
    };
    crate::refuse_stale_resource_servers(&pool, &schema)
        .await
        .expect("an absent table passes");
    run(format!("CREATE SCHEMA {schema}")).await;
    run(format!(
        "CREATE TABLE {schema}.resource_servers (kind text PRIMARY KEY, resource_wildcard text NOT NULL)"
    ))
    .await;
    let refused = crate::refuse_stale_resource_servers(&pool, &schema)
        .await
        .unwrap_err()
        .to_string();
    let remedy = format!("DROP SCHEMA {schema} CASCADE");
    assert!(
        refused.contains("no root_domains column") && refused.contains(&remedy),
        "{refused}"
    );
    run(format!(
        "ALTER TABLE {schema}.resource_servers ADD COLUMN root_domains text[] NOT NULL"
    ))
    .await;
    crate::refuse_stale_resource_servers(&pool, &schema)
        .await
        .expect("a current table passes");
    run(format!("DROP SCHEMA {schema} CASCADE")).await;
}

/// A held registry lock queues both declarations, so the second runs only after the first
/// committed and its overlap check sees that row. The declarations run on a pool of their own
/// `application_name`, so no other test's session counts as one of them.
#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_overlapping_declarations_store_exactly_one() {
    let Some(pool) = test_pool().await else { return };
    let _serial = HOLDER_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let a = declared_kind(&svc, &pool, "rs-race-a").await;
    let b = declared_kind(&svc, &pool, "rs-race-b").await;
    let app = format!("authz-rs-race-{}", random_suffix(&pool).await);
    let racers = Arc::new(Service {
        lock_wait: Duration::from_secs(600),
        ..Service::new(own_pool(&app).await)
    });
    let first = server_of(&a);
    let second = ResourceServer {
        resource_template: format!("https://{a}.example/r/{{id}}a"),
        ..server_of(&b)
    };

    let mut holder = pool.begin().await.unwrap();
    let holder_pid = backend_pid(&mut holder).await;
    svc.store
        .lock_tx(&mut holder, resource_servers_lock_key())
        .await
        .unwrap();
    let spawn = |kind: &str, server: ResourceServer| {
        let (racers, kind) = (racers.clone(), kind.to_string());
        tokio::spawn(async move { declare_server(&racers, &kind, server).await })
    };
    let (x, y) = (spawn(&a, first), spawn(&b, second));
    let queued = own_waiters(&pool, &app, holder_pid, 2).await;
    holder.rollback().await.unwrap();
    let outcomes = [x.await.unwrap(), y.await.unwrap()];
    assert!(
        queued,
        "the declarations never queued on the registry lock: {outcomes:?}"
    );

    let won = outcomes.iter().filter(|o| o.is_ok()).count();
    let lost = outcomes
        .iter()
        .filter(|o| matches!(o, Err(e) if e.msg == RESOURCE_TEMPLATE_OVERLAPS))
        .count();
    assert_eq!((won, lost), (1, 1), "{outcomes:?}");
    let rows = [stored(&svc, &a).await.is_some(), stored(&svc, &b).await.is_some()];
    assert_eq!(rows.iter().filter(|row| **row).count(), 1, "{rows:?}");
    racers.store.pool.close().await;
    cleanup(&pool, &[&a, &b], &[]).await;
}

/// The holder keeps the lock until the declaration answers, so the answer comes from the
/// declaration's own lock wait; the outer timeout only guards against a hang.
#[tokio::test(flavor = "multi_thread")]
async fn a_declaration_waiting_past_its_lock_wait_is_unavailable() {
    let Some(pool) = test_pool().await else { return };
    let _serial = HOLDER_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    assert_eq!(svc.lock_wait, RESOURCE_SERVER_LOCK_WAIT);
    assert_eq!(RESOURCE_SERVER_LOCK_WAIT, Duration::from_secs(5));
    let kind = declared_kind(&svc, &pool, "rs-busy").await;
    let impatient = Service {
        lock_wait: Duration::from_millis(100),
        ..Service::new(pool.clone())
    };

    let mut holder = pool.begin().await.unwrap();
    svc.store
        .lock_tx(&mut holder, resource_servers_lock_key())
        .await
        .unwrap();
    let answer = tokio::time::timeout(
        Duration::from_secs(60),
        declare_server(&impatient, &kind, server_of(&kind)),
    )
    .await;
    holder.rollback().await.unwrap();
    let err = answer.expect("the declaration waited past its lock wait").unwrap_err();
    assert_eq!(err.status, Status::Unavailable, "{err:?}");
    assert_eq!(stored(&svc, &kind).await, None);
    cleanup(&pool, &[&kind], &[]).await;
}

// ---- the query -------------------------------------------------------------------------------

/// A declared kind with [`server_of`] behind a `/view` suffix; the kind and the resource URL of
/// an id.
async fn served_kind(svc: &Service, pool: &PgPool, tag: &str) -> (String, impl Fn(&str) -> String) {
    let kind = declared_kind(svc, pool, tag).await;
    let server = ResourceServer {
        resource_template: format!("https://{kind}.example/r/{{id}}/view"),
        ..server_of(&kind)
    };
    declare_server(svc, &kind, server).await.unwrap();
    let host = kind.clone();
    (kind, move |id: &str| format!("https://{host}.example/r/{id}/view"))
}

async fn access(svc: &Service, principal: Principal, resource: &str) -> ResourceAccess {
    svc.resource_access(principal, resource.to_string()).await.unwrap()
}

fn granted(kind: &str, id: &str, permission: &[&str]) -> ResourceAccess {
    let grant = ResourceGrant {
        resource_id: format!("urc-{id}"),
        permission: strings(permission),
    };
    ResourceAccess::Granted {
        audience: format!("https://{kind}.example"),
        root_domains: root_domains_of(kind),
        grant,
    }
}

#[tokio::test]
async fn a_resource_no_template_admits_is_not_a_resource() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let (kind, url) = served_kind(&svc, &pool, "rs-none").await;
    let p = unique_user(&pool).await;

    let too_long = "f".repeat(MAX_RESOURCE_ID_BYTES + 1);
    let misses = [
        format!("https://{kind}.example/q/0/view"),
        url(""),
        url("ABCDEF"),
        url("xyz"),
        url("ab/cd"),
        url(&too_long),
        String::new(),
        format!("{}\u{7}", url("0")),
    ];
    for resource in misses {
        assert_eq!(
            access(&svc, user(&p), &resource).await,
            ResourceAccess::NotAResource,
            "{resource:?}"
        );
    }
    let malformed = svc.resource_access(user("not-a-uuid"), url("0")).await;
    expect_err(malformed, Status::Invalid, MALFORMED_USER_ID);
    cleanup(&pool, &[&kind], &[]).await;
}

/// A resource over `MAX_RESOURCE_URL_BYTES`, which no template can produce, is NotAResource, not
/// Invalid, even behind a declared template's prefix and suffix.
#[tokio::test]
async fn a_resource_over_the_url_bound_is_not_a_resource() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let (kind, url) = served_kind(&svc, &pool, "rs-long").await;
    let p = unique_user(&pool).await;

    let resource = url(&"f".repeat(MAX_RESOURCE_URL_BYTES + 1 - url("").len()));
    assert_eq!(resource.len(), MAX_RESOURCE_URL_BYTES + 1);
    assert_eq!(access(&svc, user(&p), &resource).await, ResourceAccess::NotAResource);
    cleanup(&pool, &[&kind], &[]).await;
}

/// The answer is the union of the global and the resource role, cut to the server's actions
/// and the current catalog, in catalog order; without `required_action` it is Denied.
#[tokio::test]
async fn resource_access_grants_the_held_actions_the_server_carries() {
    let Some(pool) = test_pool().await else { return };
    let (p, q) = (unique_user(&pool).await, unique_user(&pool).await);
    let (_ctx, svc) = wired(&pool, Some(&[p.as_str(), q.as_str()])).await;
    let (kind, url) = served_kind(&svc, &pool, "rs-grant").await;
    svc.create_role(&kind, "global-r", strings(&["create-repo", "write"]))
        .await
        .unwrap();
    svc.create_role(&kind, "on-r", strings(&["read", "admin"]))
        .await
        .unwrap();
    let id = "0123456789abcdef";
    svc.set_global_role(&kind, &user(&p), "global-r").await.unwrap();
    grant(&svc, &kind, id, &p, "on-r").await.unwrap();
    svc.set_global_role(&kind, &user(&q), "global-r").await.unwrap();

    assert_eq!(
        access(&svc, user(&p), &url(id)).await,
        granted(&kind, id, &["admin", "read", "write"])
    );
    assert_eq!(access(&svc, user(&q), &url(id)).await, ResourceAccess::Denied);
    assert_eq!(
        access(&svc, user(&p), &url("0")).await,
        ResourceAccess::Denied,
        "the role on another id"
    );

    declare(&svc, &kind, &["admin", "create-repo", "read"]).await;
    assert_eq!(
        access(&svc, user(&p), &url(id)).await,
        granted(&kind, id, &["admin", "read"])
    );
    declare(&svc, &kind, &["admin", "create-repo", "write"]).await;
    assert_eq!(
        access(&svc, user(&p), &url(id)).await,
        ResourceAccess::Denied,
        "read left the catalog"
    );
    cleanup(&pool, &[&kind], &[]).await;
}

#[tokio::test]
async fn a_global_role_alone_grants_every_resource() {
    let Some(pool) = test_pool().await else { return };
    let p = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[p.as_str()])).await;
    let (kind, url) = served_kind(&svc, &pool, "rs-global").await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    svc.set_global_role(&kind, &user(&p), "reader").await.unwrap();

    for id in ["0", "abc", &"f".repeat(MAX_RESOURCE_ID_BYTES)] {
        assert_eq!(access(&svc, user(&p), &url(id)).await, granted(&kind, id, &["read"]));
    }
    cleanup(&pool, &[&kind], &[]).await;
}

/// The planted grant is the creator role, every action, so a client is answered as a user is.
#[tokio::test]
async fn a_client_resource_grant_is_granted() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let (kind, url) = served_kind(&svc, &pool, "rs-client").await;
    plant_client_grant(&pool, &kind, "abc", "svc-a", CREATOR_ROLE).await;

    assert_eq!(
        access(&svc, client("svc-a"), &url("abc")).await,
        granted(&kind, "abc", &["admin", "read", "write"])
    );
    assert_eq!(access(&svc, client("svc-b"), &url("abc")).await, ResourceAccess::Denied);
    cleanup(&pool, &[&kind], &[]).await;
}

async fn audience_access(svc: &Service, principal: Principal, audience: &str) -> ResourceAccess {
    svc.audience_access(principal, audience.to_string()).await.unwrap()
}

fn wildcard(kind: &str, permission: &[&str]) -> ResourceAccess {
    let grant = ResourceGrant {
        resource_id: "urc-*".into(),
        permission: strings(permission),
    };
    ResourceAccess::Granted {
        audience: format!("https://{kind}.example"),
        root_domains: root_domains_of(kind),
        grant,
    }
}

/// The global role answers first, cut to the server's actions and the current catalog, as a
/// grant on the wildcard; a role on one resource holding the required action is only Listing.
#[tokio::test]
async fn audience_access_grants_the_global_role_on_the_wildcard() {
    let Some(pool) = test_pool().await else { return };
    let p = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[p.as_str()])).await;
    let (kind, _) = served_kind(&svc, &pool, "aud-grant").await;
    svc.create_role(&kind, "service", strings(&["create-repo", "read", "write"]))
        .await
        .unwrap();
    plant_client_global_role(&pool, &kind, "svc-a", "service").await;
    plant_client_grant(&pool, &kind, "abc", "svc-b", CREATOR_ROLE).await;
    svc.set_global_role(&kind, &user(&p), "service").await.unwrap();
    let audience = format!("https://{kind}.example");

    assert_eq!(
        audience_access(&svc, client("svc-a"), &audience).await,
        wildcard(&kind, &["read", "write"])
    );
    assert_eq!(
        audience_access(&svc, user(&p), &audience).await,
        wildcard(&kind, &["read", "write"])
    );
    let respelled = format!("HTTPS://{}.EXAMPLE/", kind.to_uppercase());
    assert_eq!(
        audience_access(&svc, client("svc-a"), &respelled).await,
        wildcard(&kind, &["read", "write"])
    );
    assert_eq!(
        audience_access(&svc, client("svc-b"), &audience).await,
        listing(&kind),
        "a resource role"
    );
    assert_eq!(
        audience_access(&svc, client("svc-c"), &audience).await,
        ResourceAccess::Denied,
        "no role"
    );

    declare(&svc, &kind, &["admin", "create-repo", "read"]).await;
    assert_eq!(
        audience_access(&svc, client("svc-a"), &audience).await,
        wildcard(&kind, &["read"])
    );
    cleanup(&pool, &[&kind], &[]).await;
}

fn listing(kind: &str) -> ResourceAccess {
    ResourceAccess::Listing {
        audience: format!("https://{kind}.example"),
        root_domains: root_domains_of(kind),
    }
}

/// Without a global role that answers, a role on one resource whose actions, in the current
/// catalog, hold the required action is Listing; one that lacks it, no grant, and a client authz
/// recorded as deleted are Denied.
#[tokio::test]
async fn audience_access_lists_for_a_role_on_one_resource() {
    let Some(pool) = test_pool().await else { return };
    let _purge = crate::tests::PURGE_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let (kind, _) = served_kind(&svc, &pool, "aud-list").await;
    svc.create_role(&kind, "viewer", strings(&["read"])).await.unwrap();
    svc.create_role(&kind, "writer", strings(&["admin", "write"]))
        .await
        .unwrap();
    plant_client_grant(&pool, &kind, "abc", "svc-v", "viewer").await;
    plant_client_grant(&pool, &kind, "abc", "svc-w", "writer").await;
    plant_client_global_role(&pool, &kind, "svc-w", "writer").await;
    let gone = format!("svc-gone-{kind}");
    plant_client_grant(&pool, &kind, "abc", &gone, "viewer").await;
    let audience = format!("https://{kind}.example");
    assert_eq!(
        audience_access(&svc, client(&gone), &audience).await,
        listing(&kind),
        "before the delete"
    );
    let mut tx = pool.begin().await.unwrap();
    svc.store.plant_purged_client_tx(&mut tx, &gone).await.unwrap();
    tx.commit().await.unwrap();

    assert_eq!(audience_access(&svc, client("svc-v"), &audience).await, listing(&kind));
    let p = unique_user(&pool).await;
    sqlx::query(
        "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) VALUES ($1, 'def', 'user', $2, 'viewer')",
    )
    .bind(&kind)
    .bind(&p)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        audience_access(&svc, user(&p), &audience).await,
        listing(&kind),
        "a user"
    );
    assert_eq!(
        audience_access(&svc, client("svc-w"), &audience).await,
        ResourceAccess::Denied,
        "no read anywhere"
    );
    assert_eq!(
        audience_access(&svc, client("svc-n"), &audience).await,
        ResourceAccess::Denied,
        "no grant"
    );
    assert_eq!(
        audience_access(&svc, client(&gone), &audience).await,
        ResourceAccess::Denied,
        "a deleted client"
    );
    let _ = sqlx::query("DELETE FROM authz.purged_clients WHERE client_id = $1")
        .bind(&gone)
        .execute(&pool)
        .await;
    cleanup(&pool, &[&kind], &[]).await;
}

#[tokio::test]
async fn audience_access_without_the_required_action_is_denied() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let (kind, _) = served_kind(&svc, &pool, "aud-deny").await;
    svc.create_role(&kind, "writer", strings(&["admin", "write"]))
        .await
        .unwrap();
    plant_client_global_role(&pool, &kind, "svc-a", "writer").await;

    let audience = format!("https://{kind}.example");
    assert_eq!(
        audience_access(&svc, client("svc-a"), &audience).await,
        ResourceAccess::Denied
    );
    cleanup(&pool, &[&kind], &[]).await;
}

/// An audience no server has is NotAResource up to the cap, and Invalid past it.
#[tokio::test]
async fn an_unknown_audience_is_not_a_resource() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let (kind, url) = served_kind(&svc, &pool, "aud-none").await;
    plant_client_global_role(&pool, &kind, "svc-a", CREATOR_ROLE).await;

    let at_cap = format!(
        "https://h/{}",
        "a".repeat(MAX_RESOURCE_AUDIENCE_BYTES - "https://h/".len())
    );
    for audience in [
        format!("https://{kind}.example.org"),
        url("0"),
        String::new(),
        at_cap.clone(),
    ] {
        assert_eq!(
            audience_access(&svc, client("svc-a"), &audience).await,
            ResourceAccess::NotAResource,
            "{audience}"
        );
    }
    let over = svc.audience_access(client("svc-a"), format!("{at_cap}a")).await;
    assert_eq!(over.unwrap_err().status, Status::Invalid);
    let malformed = svc
        .audience_access(user("not-a-uuid"), format!("https://{kind}.example"))
        .await;
    expect_err(malformed, Status::Invalid, MALFORMED_USER_ID);
    cleanup(&pool, &[&kind], &[]).await;
}

// ---- the pure half -----------------------------------------------------------------------------

fn overlap(a: &str, b: &str) -> bool {
    let ab = resource_templates_overlap(a, b).unwrap();
    assert_eq!(ab, resource_templates_overlap(b, a).unwrap(), "{a} vs {b} is symmetric");
    ab
}

#[test]
fn templates_overlap_exactly_when_their_resources_meet() {
    assert!(overlap("https://h/{id}a", "https://h/{id}"), "https://h/0a is both");
    assert!(overlap("https://h/a{id}", "https://h/{id}b"), "https://h/ab is both");
    assert!(!overlap("https://h/{id}", "https://h/x{id}"), "x is no id digit");
    assert!(overlap("https://h/{id}", "https://h/{id}"));
    assert!(!overlap("https://h/{id}", "https://g/{id}"));
    assert!(!overlap("https://h/{id}/x", "https://h/{id}/y"));
    assert!(!overlap("https://h/{id}/", "https://h/{id}"), "/ is no id digit");
}

#[test]
fn template_overlap_respects_the_id_length_bound() {
    let digits = |n: usize| "0".repeat(n);
    let longest = format!("https://h/{}{{id}}", digits(MAX_RESOURCE_ID_BYTES - 1));
    assert!(
        overlap("https://h/{id}", &longest),
        "an id of MAX_RESOURCE_ID_BYTES zeros is both"
    );
    let beyond = format!("https://h/{}{{id}}", digits(MAX_RESOURCE_ID_BYTES));
    assert!(
        !overlap("https://h/{id}", &beyond),
        "the second needs more digits than an id holds"
    );
}

#[test]
fn a_template_without_one_placeholder_is_invalid_to_compare() {
    for bad in ["https://h/", "https://h/{id}{id}"] {
        let err = resource_templates_overlap(bad, "https://h/{id}").expect_err(bad);
        assert_eq!(err.status, Status::Invalid);
        let err = resource_templates_overlap("https://h/{id}", bad).expect_err(bad);
        assert_eq!(err.status, Status::Invalid);
    }
}

#[test]
fn the_id_is_what_lies_between_the_prefix_and_the_suffix() {
    assert_eq!(resource_id("https://h/{id}a", "https://h/abca"), Some("abc"));
    assert_eq!(resource_id("https://h/{id}", "https://h/x0"), None);
    assert_eq!(resource_id("https://h/x{id}", "https://h/x"), None);
    assert_eq!(resource_id("https://h/{id}/a", "https://g/0/a"), None);
}

#[test]
fn an_audience_compares_in_the_form_the_url_parser_writes() {
    assert_eq!(canonical_audience("https://H.Example"), "https://h.example/");
    assert_eq!(canonical_audience("https://h.example:443/"), "https://h.example/");
    assert_eq!(canonical_audience("http://h.example:80"), "http://h.example/");
    assert_ne!(
        canonical_audience("https://h.example/A"),
        canonical_audience("https://h.example/a")
    );
    assert_ne!(
        canonical_audience("https://h.example/a"),
        canonical_audience("https://h.example/a/")
    );
}
