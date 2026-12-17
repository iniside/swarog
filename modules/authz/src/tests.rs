//! The authz module's tests against the local Postgres. Each test declares kinds of its own,
//! named with a random suffix, so parallel tests and repeated runs share the schema but no
//! rows. A race holds the lock under test in a test transaction and waits, through
//! `pg_stat_activity`, until the op under test queues behind it; no test races a clock.

use super::*;
use crate::service::{
    decode_global_cursor, decode_grants_cursor, decode_holders_cursor, decode_holders_of_kind_cursor,
    decode_resources_cursor, encode_cursor, grants_cursor, page_limit, Explanation, GrantEntry, GrantsPage,
    GLOBAL_CURSOR, GRANTS_CURSOR, HOLDERS_CURSOR, HOLDERS_OF_KIND_CURSOR, MALFORMED_CURSOR, RESOURCES_CURSOR,
};
use crate::store::{
    client_lock_key, resource_lock_key, user_lock_key, HeldRole, KindEntry, KindRow, Lock, RoleEntry, Store,
};
use authzapi::{
    Actions, Holder, HoldersPage, Principal, PrincipalKind, Resources, CLIENT_DELETED, CREATOR_ROLE, FULL_CATALOG_ROLE,
    KIND_OWNED_ELSEWHERE, MALFORMED_USER_ID, MAX_ACTIONS, MAX_CURSOR_BYTES, MAX_NAME_BYTES, MAX_PAGE_LIMIT,
    MAX_PRINCIPAL_ID_BYTES, MAX_RESOURCE_BYTES, RESOURCE_DROPPED, UNKNOWN_ACTION, UNKNOWN_CLIENT, UNKNOWN_KIND,
    UNKNOWN_ROLE, UNKNOWN_USER, USER_DELETED,
};
use bus::{AnyTx, Delivery, TxHandler};
use opsapi::{Error, Status};
use sqlx::{PgConnection, PgPool};
use std::time::Duration;
use testdb::test_pool;
use tokio::task::JoinHandle;

const OWNER: &str = "owner-a";

/// Serializes the tests that hold a transaction open while an op waits behind it, and the
/// test that adds foreign keys onto `authz.roles`: that DDL queues behind an open holder and
/// every later op on the table queues behind the DDL, so a waiter would never show as
/// blocked by the holder.
static HOLDER_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The accounts `Directory` stand-in: it knows exactly `known` (canonical spellings), and
/// `None` fails every call the way an unreachable accounts peer does.
struct FakeDirectory(Option<Vec<String>>);

#[async_trait]
impl accountsapi::Directory for FakeDirectory {
    async fn users_by_id(&self, ids: Vec<String>) -> Result<Vec<accountsapi::UserSummary>, Error> {
        let known = self.0.as_ref().ok_or_else(|| Error::internal("directory offline"))?;
        Ok(ids
            .into_iter()
            .filter(|id| known.contains(id))
            .map(|user_id| accountsapi::UserSummary {
                user_id,
                ..Default::default()
            })
            .collect())
    }

    async fn find_by_handle(&self, _handle: String) -> Result<Option<accountsapi::UserSummary>, Error> {
        self.0
            .as_ref()
            .map(|_| None)
            .ok_or_else(|| Error::internal("directory offline"))
    }
}

/// The accounts `ClientDirectory` stand-in: it knows exactly `known`, and `None` fails every
/// call the way an unreachable accounts peer does.
struct FakeClients(Option<Vec<String>>);

#[async_trait]
impl accountsapi::ClientDirectory for FakeClients {
    async fn find_client(&self, client_id: String) -> Result<Option<accountsapi::ClientSummary>, Error> {
        let known = self
            .0
            .as_ref()
            .ok_or_else(|| Error::internal("client directory offline"))?;
        Ok(known.contains(&client_id).then(|| accountsapi::ClientSummary {
            client_id,
            ..Default::default()
        }))
    }
}

/// [`wired_with_clients`] with a client directory that knows no client, or with `None` one
/// that is down alongside the user directory.
async fn wired(pool: &PgPool, known: Option<&[&str]>) -> (Context, Arc<Service>) {
    wired_with_clients(pool, known, known.map(|_| &[][..])).await
}

/// Registers and migrates `Authz` on `pool` and sets its directories to a [`FakeDirectory`]
/// knowing the users `known` and a [`FakeClients`] knowing `clients` (`None`: an outage),
/// as `init` would from the registry.
async fn wired_with_clients(
    pool: &PgPool,
    known: Option<&[&str]>,
    clients: Option<&[&str]>,
) -> (Context, Arc<Service>) {
    let ctx = Context::with_db(pool.clone());
    let module = Authz::new();
    module.register(&ctx).unwrap();
    module.migrate(&ctx).await.unwrap();
    let svc = module.svc();
    let owned = |ids: Option<&[&str]>| ids.map(|ids| ids.iter().map(|id| id.to_string()).collect());
    svc.directory
        .set(Arc::new(FakeDirectory(owned(known))) as Arc<dyn accountsapi::Directory>)
        .unwrap_or_else(|_| panic!("directory OnceLock set once"));
    svc.client_directory
        .set(Arc::new(FakeClients(owned(clients))) as Arc<dyn accountsapi::ClientDirectory>)
        .unwrap_or_else(|_| panic!("client directory OnceLock set once"));
    (ctx, svc)
}

async fn random_suffix(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT substr(md5(random()::text), 1, 12)")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A kind no other test or run declares.
async fn unique_kind(pool: &PgPool, tag: &str) -> String {
    format!("t-{tag}-{}", random_suffix(pool).await)
}

/// A fresh canonical user id.
async fn unique_user(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await
        .unwrap()
}

fn user(id: &str) -> Principal {
    Principal {
        kind: PrincipalKind::User,
        id: id.to_string(),
    }
}

fn client(id: &str) -> Principal {
    Principal {
        kind: PrincipalKind::Client,
        id: id.to_string(),
    }
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[track_caller]
fn expect_err<T: std::fmt::Debug>(r: Result<T, Error>, status: Status, msg: &str) {
    let e = r.expect_err("expected an error");
    assert_eq!((e.status, e.msg.as_str()), (status, msg));
}

#[track_caller]
fn expect_invalid<T: std::fmt::Debug>(r: Result<T, Error>) {
    let e = r.expect_err("expected Invalid");
    assert_eq!(e.status, Status::Invalid, "{}", e.msg);
}

async fn declare(svc: &Service, kind: &str, actions: &[&str]) {
    svc.declare_kind(kind.into(), OWNER.into(), strings(actions))
        .await
        .unwrap();
}

async fn grant(svc: &Service, kind: &str, resource: &str, user_id: &str, role: &str) -> Result<(), Error> {
    svc.grant(kind.into(), resource.into(), user(user_id), role.into())
        .await
}

/// The kind's (owner, actions, creator_role, revision).
async fn kind_state(pool: &PgPool, kind: &str) -> Option<(String, Vec<String>, String, i64)> {
    sqlx::query_as("SELECT owner, actions, creator_role, revision FROM authz.kinds WHERE kind = $1")
        .bind(kind)
        .fetch_optional(pool)
        .await
        .unwrap()
}

/// The role's (actions, full_catalog, revision).
async fn role_state(pool: &PgPool, kind: &str, name: &str) -> Option<(Vec<String>, bool, i64)> {
    sqlx::query_as("SELECT actions, full_catalog, revision FROM authz.roles WHERE kind = $1 AND name = $2")
        .bind(kind)
        .bind(name)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn grant_of(pool: &PgPool, kind: &str, resource: &str, user: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT role FROM authz.grants \
         WHERE kind = $1 AND resource = $2 AND principal_kind = 'user' AND principal_id = $3",
    )
    .bind(kind)
    .bind(resource)
    .bind(user)
    .fetch_optional(pool)
    .await
    .unwrap()
}

async fn grants_on(pool: &PgPool, kind: &str, resource: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM authz.grants WHERE kind = $1 AND resource = $2")
        .bind(kind)
        .bind(resource)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn global_of(pool: &PgPool, kind: &str, user: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT role FROM authz.global_roles \
         WHERE kind = $1 AND principal_kind = 'user' AND principal_id = $2",
    )
    .bind(kind)
    .bind(user)
    .fetch_optional(pool)
    .await
    .unwrap()
}

async fn client_grant_of(pool: &PgPool, kind: &str, resource: &str, client_id: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT role FROM authz.grants \
         WHERE kind = $1 AND resource = $2 AND principal_kind = 'client' AND principal_id = $3",
    )
    .bind(kind)
    .bind(resource)
    .bind(client_id)
    .fetch_optional(pool)
    .await
    .unwrap()
}

async fn client_global_of(pool: &PgPool, kind: &str, client_id: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT role FROM authz.global_roles \
         WHERE kind = $1 AND principal_kind = 'client' AND principal_id = $2",
    )
    .bind(kind)
    .bind(client_id)
    .fetch_optional(pool)
    .await
    .unwrap()
}

async fn is_dropped(pool: &PgPool, kind: &str, resource: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM authz.dropped_resources WHERE kind = $1 AND resource = $2)")
        .bind(kind)
        .bind(resource)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Records the user as deleted, as the tombstone subscription does.
async fn plant_purged(pool: &PgPool, user: &str) {
    sqlx::query("INSERT INTO authz.purged_users (user_id) VALUES ($1::uuid)")
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
}

/// The kind's row versions: `xmin` of its `kinds` row and of its creator role row.
async fn row_versions(pool: &PgPool, kind: &str) -> (String, String) {
    sqlx::query_as(
        "SELECT k.xmin::text, r.xmin::text FROM authz.kinds k \
         JOIN authz.roles r ON r.kind = k.kind AND r.name = k.creator_role WHERE k.kind = $1",
    )
    .bind(kind)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Deletes every row of `kinds` and the users' deletion records; kinds are never deleted
/// through the service.
async fn cleanup(pool: &PgPool, kinds: &[&str], users: &[&str]) {
    for kind in kinds {
        for table in [
            "resource_servers",
            "grants",
            "global_roles",
            "dropped_resources",
            "kinds",
            "roles",
        ] {
            let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM authz.{table} WHERE kind = $1"
            )))
            .bind(kind)
            .execute(pool)
            .await;
        }
    }
    for user in users {
        let _ = sqlx::query("DELETE FROM authz.purged_users WHERE user_id = $1::uuid")
            .bind(user)
            .execute(pool)
            .await;
    }
}

async fn backend_pid(conn: &mut PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *conn)
        .await
        .unwrap()
}

/// Polls until a backend waits on a lock held by `holder` and answers the query it runs;
/// `None` when none does within about twenty seconds.
async fn blocked_query(pool: &PgPool, holder: i32) -> Option<String> {
    for _ in 0..4000 {
        let query: Option<String> = sqlx::query_scalar(
            "SELECT query FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock' \
                AND $1::int = ANY(pg_blocking_pids(pid)) \
              LIMIT 1",
        )
        .bind(holder)
        .fetch_optional(pool)
        .await
        .unwrap();
        if query.is_some() {
            return query;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    None
}

/// As [`blocked_query`], answering the waiting backend's pid.
async fn blocked_pid(pool: &PgPool, holder: i32) -> Option<i32> {
    for _ in 0..4000 {
        let pid: Option<i32> = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock' \
                AND $1::int = ANY(pg_blocking_pids(pid)) \
              LIMIT 1",
        )
        .bind(holder)
        .fetch_optional(pool)
        .await
        .unwrap();
        if pid.is_some() {
            return pid;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    None
}

/// Polls until `n` backends wait behind `holder`. A lock's waiters queue in arrival order, and
/// a waiter behind another conflicting one counts it as a blocker too, so the backends wait
/// on `holder` in the order they arrived.
async fn waiters(pool: &PgPool, holder: i32, n: i64) -> bool {
    for _ in 0..4000 {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
              WHERE datname = current_database() AND wait_event_type = 'Lock' \
                AND $1::int = ANY(pg_blocking_pids(pid))",
        )
        .bind(holder)
        .fetch_one(pool)
        .await
        .unwrap();
        if count >= n {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    false
}

// ---- the catalog --------------------------------------------------------------------------

/// The first declaration creates the kind with its sorted action set and its `creator` role, a
/// `full_catalog` role storing no actions of its own, set as the creator role.
#[tokio::test]
async fn the_first_declaration_creates_the_creator_role_with_the_full_catalog() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = unique_kind(&pool, "first").await;

    declare(&svc, &kind, &["write", "read"]).await;
    assert_eq!(
        kind_state(&pool, &kind).await,
        Some((
            OWNER.to_string(),
            strings(&["read", "write"]),
            CREATOR_ROLE.to_string(),
            1
        ))
    );
    assert_eq!(role_state(&pool, &kind, CREATOR_ROLE).await, Some((vec![], true, 1)));
    let roles: i64 = sqlx::query_scalar("SELECT count(*) FROM authz.roles WHERE kind = $1")
        .bind(&kind)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(roles, 1, "the first declaration creates only the creator role");
    cleanup(&pool, &[&kind], &[]).await;
}

/// The boot-time redeclaration of an unchanged set, in any order, writes no row version.
#[tokio::test]
async fn an_unchanged_redeclare_writes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = unique_kind(&pool, "same").await;

    declare(&svc, &kind, &["read", "write"]).await;
    let before = row_versions(&pool, &kind).await;
    declare(&svc, &kind, &["write", "read"]).await;
    declare(&svc, &kind, &["read", "write"]).await;
    assert_eq!(
        row_versions(&pool, &kind).await,
        before,
        "an unchanged redeclare wrote a row"
    );
    cleanup(&pool, &[&kind], &[]).await;
}

/// A changed set replaces the catalog; the kind's revision, which guards the creator role,
/// stays, and a role keeps its stored actions.
#[tokio::test]
async fn a_changed_redeclare_replaces_the_set_and_keeps_the_revision() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = unique_kind(&pool, "change").await;

    declare(&svc, &kind, &["read", "write"]).await;
    svc.create_role(&kind, "viewer", strings(&["read"])).await.unwrap();
    declare(&svc, &kind, &["delete", "write"]).await;
    assert_eq!(
        kind_state(&pool, &kind).await,
        Some((
            OWNER.to_string(),
            strings(&["delete", "write"]),
            CREATOR_ROLE.to_string(),
            1
        ))
    );
    assert_eq!(
        role_state(&pool, &kind, "viewer").await,
        Some((strings(&["read"]), false, 1))
    );
    cleanup(&pool, &[&kind], &[]).await;
}

/// Another owner is Conflict whether or not it changes the set, and changes nothing.
#[tokio::test]
async fn another_owner_is_conflict() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = unique_kind(&pool, "owner").await;

    declare(&svc, &kind, &["read"]).await;
    for actions in [&["read"][..], &["read", "write"][..]] {
        let r = svc.declare_kind(kind.clone(), "owner-b".into(), strings(actions)).await;
        expect_err(r, Status::Conflict, KIND_OWNED_ELSEWHERE);
    }
    assert_eq!(
        kind_state(&pool, &kind).await,
        Some((OWNER.to_string(), strings(&["read"]), CREATOR_ROLE.to_string(), 1))
    );
    cleanup(&pool, &[&kind], &[]).await;
}

/// Names outside the vocabulary or over the cap, too many actions and a repeated action are
/// Invalid and write nothing; the caps themselves are accepted.
#[tokio::test]
async fn declare_kind_refuses_bad_names_and_caps() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = unique_kind(&pool, "caps").await;
    let long_name = "a".repeat(MAX_NAME_BYTES + 1);

    for bad in ["", "Upper", "-lead", "a/b", "a b", long_name.as_str()] {
        expect_invalid(svc.declare_kind(bad.into(), OWNER.into(), strings(&["read"])).await);
        expect_invalid(svc.declare_kind(kind.clone(), bad.into(), strings(&["read"])).await);
        expect_invalid(
            svc.declare_kind(kind.clone(), OWNER.into(), vec![bad.to_string()])
                .await,
        );
    }
    let too_many: Vec<String> = (0..=MAX_ACTIONS).map(|i| format!("a{i}")).collect();
    expect_invalid(svc.declare_kind(kind.clone(), OWNER.into(), too_many.clone()).await);
    expect_invalid(
        svc.declare_kind(kind.clone(), OWNER.into(), strings(&["read", "read"]))
            .await,
    );
    assert_eq!(
        kind_state(&pool, &kind).await,
        None,
        "an Invalid declaration wrote the kind"
    );

    let at_cap = format!("{kind}{}", "x".repeat(MAX_NAME_BYTES - kind.len()));
    svc.declare_kind(at_cap.clone(), OWNER.into(), too_many[..MAX_ACTIONS].to_vec())
        .await
        .unwrap();
    assert_eq!(kind_state(&pool, &at_cap).await.unwrap().1.len(), MAX_ACTIONS);
    cleanup(&pool, &[&at_cap], &[]).await;
}

/// Two first declarations of one kind, the second queued behind the first's kind insert: the
/// loser reads the winner's row and answers as a redeclaration would, an unchanged set or
/// Conflict, never the creator-role foreign key. A test transaction holding an uncommitted
/// creator role row parks the winner between its kind insert and its role insert; it rolls
/// back, so the winner then inserts its own.
#[tokio::test(flavor = "multi_thread")]
async fn racing_first_declarations_leave_one_kind() {
    let Some(pool) = test_pool().await else { return };
    let _serial = HOLDER_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let store = Store { pool: pool.clone() };

    for (tag, loser_owner) in [("race-same", OWNER), ("race-other", "owner-b")] {
        let kind = unique_kind(&pool, tag).await;
        let mut holder = pool.begin().await.unwrap();
        let holder_pid = backend_pid(&mut holder).await;
        store
            .insert_role_tx(&mut holder, &kind, CREATOR_ROLE, &[], true)
            .await
            .unwrap()
            .unwrap();

        let winner = tokio::spawn({
            let (svc, kind) = (svc.clone(), kind.clone());
            async move { svc.declare_kind(kind, OWNER.into(), strings(&["read"])).await }
        });
        let winner_pid = blocked_pid(&pool, holder_pid)
            .await
            .expect("the winner never waited on the role row");
        let loser = tokio::spawn({
            let (svc, kind) = (svc.clone(), kind.clone());
            let owner = loser_owner.to_string();
            async move { svc.declare_kind(kind, owner, strings(&["read"])).await }
        });
        let queued = blocked_query(&pool, winner_pid).await;
        assert!(queued.is_some(), "the loser never waited on the winner's kind insert");
        holder.rollback().await.unwrap();

        winner.await.unwrap().unwrap();
        let lost = loser.await.unwrap();
        if loser_owner == OWNER {
            lost.unwrap();
        } else {
            expect_err(lost, Status::Conflict, KIND_OWNED_ELSEWHERE);
        }
        assert_eq!(
            kind_state(&pool, &kind).await,
            Some((OWNER.to_string(), strings(&["read"]), CREATOR_ROLE.to_string(), 1))
        );
        assert_eq!(role_state(&pool, &kind, CREATOR_ROLE).await, Some((vec![], true, 1)));
        cleanup(&pool, &[&kind], &[]).await;
    }
}

// ---- grants -------------------------------------------------------------------------------

/// Every write op and every role edit on an undeclared kind is NotFound [`UNKNOWN_KIND`] and
/// writes nothing. `grant`, `grant_creator` and `set_global_role` ask the Directory before the
/// kind, so the user is one it knows.
#[tokio::test]
async fn every_op_on_an_undeclared_kind_is_unknown_kind() {
    let Some(pool) = test_pool().await else { return };
    let user_id = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[&user_id])).await;
    let kind = unique_kind(&pool, "nokind").await;
    let (k, r, p) = (|| kind.clone(), || "res".to_string(), || user(&user_id));
    let nf = |e: Result<(), Error>| expect_err(e, Status::NotFound, UNKNOWN_KIND);

    nf(svc.grant(k(), r(), p(), "viewer".into()).await);
    nf(svc.revoke(k(), r(), p()).await);
    nf(svc.grant_creator(k(), r(), p()).await);
    nf(svc.drop_resource(k(), r()).await);
    expect_err(
        svc.create_role(&kind, "viewer", strings(&["read"])).await,
        Status::NotFound,
        UNKNOWN_KIND,
    );
    expect_err(
        svc.update_role(&kind, "viewer", strings(&["read"]), 1).await,
        Status::NotFound,
        UNKNOWN_KIND,
    );
    nf(svc.delete_role(&kind, "viewer").await);
    nf(svc.set_global_role(&kind, &p(), "viewer").await);
    nf(svc.clear_global_role(&kind, &p()).await);
    expect_err(
        svc.set_creator_role(&kind, "viewer", 1).await,
        Status::NotFound,
        UNKNOWN_KIND,
    );

    assert_eq!(kind_state(&pool, &kind).await, None);
    assert_eq!(role_state(&pool, &kind, "viewer").await, None);
    assert!(
        !is_dropped(&pool, &kind, "res").await,
        "drop_resource marked a resource of an undeclared kind"
    );
}

/// A grant's principal: an unknown user, a malformed id, an unknown `Client` and an id over
/// the cap are refused; any spelling of a known uuid is one principal, stored canonical; a
/// Directory or ClientDirectory outage is Unavailable.
#[tokio::test]
async fn grant_checks_its_principal() {
    let Some(pool) = test_pool().await else { return };
    let (user, stranger) = (unique_user(&pool).await, unique_user(&pool).await);
    let (_ctx, svc) = wired(&pool, Some(&[&user])).await;
    let (_down_ctx, down) = wired(&pool, None).await;
    let kind = unique_kind(&pool, "principal").await;
    declare(&svc, &kind, &["read"]).await;
    svc.create_role(&kind, "viewer", strings(&["read"])).await.unwrap();

    expect_err(
        grant(&svc, &kind, "r", &stranger, CREATOR_ROLE).await,
        Status::NotFound,
        UNKNOWN_USER,
    );
    let moved_hyphen = format!("{}-{}{}", &user[..7], &user[7..8], &user[9..]);
    let too_long = format!("{user}0");
    for bad in ["not-a-uuid", "", moved_hyphen.as_str(), too_long.as_str()] {
        expect_err(
            grant(&svc, &kind, "r", bad, CREATOR_ROLE).await,
            Status::Invalid,
            MALFORMED_USER_ID,
        );
        expect_err(
            svc.revoke(kind.clone(), "r".into(), self::user(bad)).await,
            Status::Invalid,
            MALFORMED_USER_ID,
        );
    }
    let oversized = "a".repeat(MAX_PRINCIPAL_ID_BYTES + 1);
    let e = grant(&svc, &kind, "r", &oversized, CREATOR_ROLE).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    assert_ne!(e.msg, MALFORMED_USER_ID, "the byte cap runs before the uuid parse");

    let bot = || client("svc-a");
    let unknown = |e: Result<(), Error>| expect_err(e, Status::NotFound, UNKNOWN_CLIENT);
    unknown(svc.grant(kind.clone(), "r".into(), bot(), CREATOR_ROLE.into()).await);
    unknown(svc.grant_creator(kind.clone(), "r".into(), bot()).await);
    unknown(svc.set_global_role(&kind, &bot(), CREATOR_ROLE).await);
    svc.revoke(kind.clone(), "r".into(), bot()).await.unwrap();
    assert_eq!(grants_on(&pool, &kind, "r").await, 0);
    assert_eq!(principal_rows(&pool, &kind, "client", "svc-a").await, 0);

    grant(&svc, &kind, "r", &user.to_uppercase(), CREATOR_ROLE)
        .await
        .unwrap();
    assert_eq!(grant_of(&pool, &kind, "r", &user).await.as_deref(), Some(CREATOR_ROLE));
    grant(&svc, &kind, "r", &user.replace('-', ""), "viewer").await.unwrap();
    assert_eq!(grant_of(&pool, &kind, "r", &user).await.as_deref(), Some("viewer"));
    assert_eq!(
        grants_on(&pool, &kind, "r").await,
        1,
        "two spellings of one uuid made two principals"
    );

    let r = down
        .grant(kind.clone(), "r2".into(), self::user(&user), CREATOR_ROLE.into())
        .await;
    assert_eq!(r.unwrap_err().status, Status::Unavailable);
    let r = down.grant_creator(kind.clone(), "r2".into(), self::user(&user)).await;
    assert_eq!(r.unwrap_err().status, Status::Unavailable);
    let e = down
        .grant(kind.clone(), "r2".into(), bot(), CREATOR_ROLE.into())
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Unavailable);
    assert!(e.msg.starts_with("client directory unavailable: "), "{}", e.msg);
    assert_eq!(
        down.set_global_role(&kind, &bot(), CREATOR_ROLE)
            .await
            .unwrap_err()
            .status,
        Status::Unavailable
    );
    assert_eq!(grants_on(&pool, &kind, "r2").await, 0);
    cleanup(&pool, &[&kind], &[]).await;
}

/// A known client's writes land as `client` rows under its id as given: grant, creator grant,
/// global set and change, revoke and global clear; no `user` row is written for it.
#[tokio::test]
async fn client_writes_bind_the_client_principal() {
    let Some(pool) = test_pool().await else { return };
    let id = format!("svc-{}", random_suffix(&pool).await);
    let (_ctx, svc) = wired_with_clients(&pool, Some(&[]), Some(&[&id])).await;
    let kind = unique_kind(&pool, "client").await;
    declare(&svc, &kind, &["read"]).await;
    svc.create_role(&kind, "viewer", strings(&["read"])).await.unwrap();
    let bot = client(&id);
    let grant_role = |resource: &'static str| client_grant_of(&pool, &kind, resource, &id);
    let global_role = || client_global_of(&pool, &kind, &id);

    svc.grant(kind.clone(), "r1".into(), bot.clone(), "viewer".into())
        .await
        .unwrap();
    svc.grant_creator(kind.clone(), "r2".into(), bot.clone()).await.unwrap();
    svc.set_global_role(&kind, &bot, "viewer").await.unwrap();
    assert_eq!(grant_role("r1").await.as_deref(), Some("viewer"));
    assert_eq!(grant_role("r2").await.as_deref(), Some(CREATOR_ROLE));
    assert_eq!(global_role().await.as_deref(), Some("viewer"));
    svc.change_global_role(&kind, &bot, "viewer", CREATOR_ROLE)
        .await
        .unwrap();
    assert_eq!(global_role().await.as_deref(), Some(CREATOR_ROLE));
    assert_eq!(principal_rows(&pool, &kind, "client", &id).await, 3);
    assert_eq!(principal_rows(&pool, &kind, "user", &id).await, 0);

    svc.revoke(kind.clone(), "r1".into(), bot.clone()).await.unwrap();
    assert_eq!(grant_role("r1").await, None);
    svc.clear_global_role(&kind, &bot).await.unwrap();
    assert_eq!(global_role().await, None);
    assert_eq!(
        principal_rows(&pool, &kind, "client", &id).await,
        1,
        "the creator grant on r2 stays"
    );
    cleanup(&pool, &[&kind], &[]).await;
}

/// A client's grant and global set wait on the client's advisory lock, held here by a test
/// transaction, and finish once it is released.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_write_waits_on_the_client_lock() {
    let Some(pool) = test_pool().await else { return };
    let _serial = HOLDER_LOCK.lock().await;
    let id = format!("svc-{}", random_suffix(&pool).await);
    let (_ctx, svc) = wired_with_clients(&pool, Some(&[]), Some(&[&id])).await;
    let kind = unique_kind(&pool, "clientlock").await;
    declare(&svc, &kind, &["read"]).await;

    for op in ["grant", "global set"] {
        let mut gate = pool.begin().await.unwrap();
        let gate_pid = backend_pid(&mut gate).await;
        svc.store.lock_tx(&mut gate, client_lock_key(&id)).await.unwrap();
        let writer = tokio::spawn({
            let (svc, kind, bot) = (svc.clone(), kind.clone(), client(&id));
            async move {
                match op {
                    "grant" => svc.grant(kind, "r".into(), bot, CREATOR_ROLE.into()).await,
                    _ => svc.set_global_role(&kind, &bot, CREATOR_ROLE).await,
                }
            }
        });
        let waiting = blocked_query(&pool, gate_pid).await;
        assert!(
            waiting.as_deref().is_some_and(|q| q.contains("pg_advisory_xact_lock")),
            "the {op} must wait on the client lock, saw {waiting:?}"
        );
        gate.rollback().await.unwrap();
        writer.await.unwrap().unwrap();
    }
    assert_eq!(principal_rows(&pool, &kind, "client", &id).await, 2);
    cleanup(&pool, &[&kind], &[]).await;
}

/// A grant's own fields: a resource empty, over the cap or holding a control character and a
/// role name outside the vocabulary are Invalid; a resource at the cap is accepted.
#[tokio::test]
async fn grant_refuses_bad_resources_and_role_names() {
    let Some(pool) = test_pool().await else { return };
    let user = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[&user])).await;
    let kind = unique_kind(&pool, "resource").await;
    declare(&svc, &kind, &["read"]).await;

    let over = "r".repeat(MAX_RESOURCE_BYTES + 1);
    for bad in ["", "a\nb", "a\u{7f}b", over.as_str()] {
        expect_invalid(grant(&svc, &kind, bad, &user, CREATOR_ROLE).await);
        expect_invalid(svc.drop_resource(kind.clone(), bad.into()).await);
    }
    expect_invalid(grant(&svc, &kind, "r", &user, "Viewer").await);
    let at_cap = "r".repeat(MAX_RESOURCE_BYTES);
    grant(&svc, &kind, &at_cap, &user, CREATOR_ROLE).await.unwrap();
    assert_eq!(
        grant_of(&pool, &kind, &at_cap, &user).await.as_deref(),
        Some(CREATOR_ROLE)
    );
    cleanup(&pool, &[&kind], &[]).await;
}

/// A second grant replaces the principal's role on the resource; `grant_creator` grants the
/// kind's creator role; a role the kind lacks is NotFound.
#[tokio::test]
async fn grant_replaces_the_role() {
    let Some(pool) = test_pool().await else { return };
    let user_id = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[&user_id])).await;
    let kind = unique_kind(&pool, "replace").await;
    declare(&svc, &kind, &["read", "write"]).await;
    svc.create_role(&kind, "viewer", strings(&["read"])).await.unwrap();

    svc.grant_creator(kind.clone(), "r".into(), user(&user_id))
        .await
        .unwrap();
    assert_eq!(
        grant_of(&pool, &kind, "r", &user_id).await.as_deref(),
        Some(CREATOR_ROLE)
    );
    grant(&svc, &kind, "r", &user_id, "viewer").await.unwrap();
    grant(&svc, &kind, "r", &user_id, "viewer").await.unwrap();
    assert_eq!(grant_of(&pool, &kind, "r", &user_id).await.as_deref(), Some("viewer"));
    assert_eq!(grants_on(&pool, &kind, "r").await, 1);
    expect_err(
        grant(&svc, &kind, "r", &user_id, "editor").await,
        Status::NotFound,
        UNKNOWN_ROLE,
    );
    assert_eq!(grant_of(&pool, &kind, "r", &user_id).await.as_deref(), Some("viewer"));
    cleanup(&pool, &[&kind], &[]).await;
}

/// Revoking removes the grant; revoking an absent one is Ok; revoke asks the Directory
/// nothing, so an outage does not stop it.
#[tokio::test]
async fn revoke_is_idempotent() {
    let Some(pool) = test_pool().await else { return };
    let user_id = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[&user_id])).await;
    let (_down_ctx, down) = wired(&pool, None).await;
    let kind = unique_kind(&pool, "revoke").await;
    declare(&svc, &kind, &["read"]).await;

    svc.revoke(kind.clone(), "r".into(), user(&user_id)).await.unwrap();
    grant(&svc, &kind, "r", &user_id, CREATOR_ROLE).await.unwrap();
    grant(&svc, &kind, "r2", &user_id, CREATOR_ROLE).await.unwrap();
    down.revoke(kind.clone(), "r".into(), user(&user_id.to_uppercase()))
        .await
        .unwrap();
    assert_eq!(grant_of(&pool, &kind, "r", &user_id).await, None);
    svc.revoke(kind.clone(), "r".into(), user(&user_id)).await.unwrap();
    assert_eq!(
        grant_of(&pool, &kind, "r2", &user_id).await.as_deref(),
        Some(CREATOR_ROLE)
    );
    cleanup(&pool, &[&kind], &[]).await;
}

/// `drop_resource` deletes every grant on the resource and only there, marks it dropped, and a
/// later grant on it is Conflict; dropping it again is Ok.
#[tokio::test]
async fn drop_resource_deletes_its_grants_and_refuses_later_ones() {
    let Some(pool) = test_pool().await else { return };
    let (a, b) = (unique_user(&pool).await, unique_user(&pool).await);
    let (_ctx, svc) = wired(&pool, Some(&[&a, &b])).await;
    let kind = unique_kind(&pool, "drop").await;
    declare(&svc, &kind, &["read"]).await;

    for user in [&a, &b] {
        grant(&svc, &kind, "r", user, CREATOR_ROLE).await.unwrap();
    }
    grant(&svc, &kind, "kept", &a, CREATOR_ROLE).await.unwrap();
    svc.drop_resource(kind.clone(), "r".into()).await.unwrap();
    assert_eq!(grants_on(&pool, &kind, "r").await, 0);
    assert!(is_dropped(&pool, &kind, "r").await, "the drop planted no tombstone");
    assert_eq!(grants_on(&pool, &kind, "kept").await, 1);

    expect_err(
        grant(&svc, &kind, "r", &a, CREATOR_ROLE).await,
        Status::Conflict,
        RESOURCE_DROPPED,
    );
    let r = svc.grant_creator(kind.clone(), "r".into(), user(&b)).await;
    expect_err(r, Status::Conflict, RESOURCE_DROPPED);
    svc.drop_resource(kind.clone(), "r".into()).await.unwrap();
    assert_eq!(grants_on(&pool, &kind, "r").await, 0);
    cleanup(&pool, &[&kind], &[]).await;
}

/// A user authz has recorded as deleted is Conflict on every write that names it, in any
/// spelling, and gets nothing; another user is unaffected.
#[tokio::test]
async fn a_deleted_user_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    let (gone, alive) = (unique_user(&pool).await, unique_user(&pool).await);
    let (_ctx, svc) = wired(&pool, Some(&[&gone, &alive])).await;
    let kind = unique_kind(&pool, "purged").await;
    declare(&svc, &kind, &["read"]).await;
    plant_purged(&pool, &gone).await;

    let deleted = |e: Result<(), Error>| expect_err(e, Status::Conflict, USER_DELETED);
    deleted(grant(&svc, &kind, "r", &gone, CREATOR_ROLE).await);
    deleted(grant(&svc, &kind, "r", &gone.to_uppercase(), CREATOR_ROLE).await);
    deleted(svc.grant_creator(kind.clone(), "r".into(), user(&gone)).await);
    deleted(svc.set_global_role(&kind, &user(&gone), CREATOR_ROLE).await);
    assert_eq!(grants_on(&pool, &kind, "r").await, 0);
    assert_eq!(global_of(&pool, &kind, &gone).await, None);

    grant(&svc, &kind, "r", &alive, CREATOR_ROLE).await.unwrap();
    cleanup(&pool, &[&kind], &[&gone]).await;
}

/// A user or a client authz has recorded as deleted holds nothing in the reads that answer
/// actions: no global or resource role from `actions`, no global scope from `action_scope`, no
/// resource from `resources_page`; a live user's same rows still answer.
#[tokio::test]
async fn a_deleted_principal_holds_nothing_in_the_action_reads() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    let (gone, alive) = (unique_user(&pool).await, unique_user(&pool).await);
    let gone_client = format!("c-{}", random_suffix(&pool).await);
    let (_ctx, svc) = wired(&pool, Some(&[&gone, &alive])).await;
    let kind = unique_kind(&pool, "purged-reads").await;
    declare(&svc, &kind, &["read"]).await;
    for id in [&gone, &alive] {
        grant(&svc, &kind, "r", id, CREATOR_ROLE).await.unwrap();
        svc.set_global_role(&kind, &user(id), CREATOR_ROLE).await.unwrap();
    }
    plant_client_grant(&pool, &kind, "r", &gone_client, CREATOR_ROLE).await;
    plant_client_global_role(&pool, &kind, &gone_client, CREATOR_ROLE).await;
    plant_purged(&pool, &gone).await;
    plant_client_tombstone(&svc, &pool, &gone_client).await;
    let store = Store { pool: pool.clone() };

    for (pk, id) in [("user", gone.as_str()), ("client", gone_client.as_str())] {
        let (_, global, on_r) = store.actions(&kind, pk, id, Some("r")).await.unwrap().unwrap();
        assert_eq!((global, on_r), (None, None), "{pk}: actions answered a role");
        assert_eq!(
            store.action_scope(&kind, "read", pk, id).await.unwrap(),
            Some((true, false)),
            "{pk}"
        );
        assert!(
            store
                .resources_page(&kind, "read", pk, id, None, 10)
                .await
                .unwrap()
                .is_empty(),
            "{pk}"
        );
    }
    let (_, global, on_r) = store.actions(&kind, "user", &alive, Some("r")).await.unwrap().unwrap();
    assert!(global.is_some() && on_r.is_some());
    assert_eq!(
        store.action_scope(&kind, "read", "user", &alive).await.unwrap(),
        Some((true, true))
    );
    assert_eq!(
        store
            .resources_page(&kind, "read", "user", &alive, None, 10)
            .await
            .unwrap(),
        strings(&["r"])
    );

    let _ = sqlx::query("DELETE FROM authz.purged_clients WHERE client_id = $1")
        .bind(&gone_client)
        .execute(&pool)
        .await;
    cleanup(&pool, &[&kind], &[&gone]).await;
}

/// With every refusal true at once, a grant answers them in order: the kind, the role, the
/// dropped resource, the deleted user.
#[tokio::test]
async fn grant_answers_its_refusals_in_order() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    let user = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[&user])).await;
    let kind = unique_kind(&pool, "order").await;
    sqlx::query("INSERT INTO authz.dropped_resources (kind, resource) VALUES ($1, 'r')")
        .bind(&kind)
        .execute(&pool)
        .await
        .unwrap();
    plant_purged(&pool, &user).await;

    expect_err(
        grant(&svc, &kind, "r", &user, "ghost").await,
        Status::NotFound,
        UNKNOWN_KIND,
    );
    declare(&svc, &kind, &["read"]).await;
    expect_err(
        grant(&svc, &kind, "r", &user, "ghost").await,
        Status::NotFound,
        UNKNOWN_ROLE,
    );
    expect_err(
        grant(&svc, &kind, "r", &user, CREATOR_ROLE).await,
        Status::Conflict,
        RESOURCE_DROPPED,
    );
    expect_err(
        grant(&svc, &kind, "r2", &user, CREATOR_ROLE).await,
        Status::Conflict,
        USER_DELETED,
    );
    cleanup(&pool, &[&kind], &[&user]).await;
}

fn spawn_drop(svc: &Arc<Service>, kind: &str, resource: &str) -> JoinHandle<Result<(), Error>> {
    let (svc, kind, resource) = (svc.clone(), kind.to_string(), resource.to_string());
    tokio::spawn(async move { svc.drop_resource(kind, resource).await })
}

fn spawn_grant(svc: &Arc<Service>, kind: &str, resource: &str, user_id: &str) -> JoinHandle<Result<(), Error>> {
    let (svc, kind, resource, user_id) = (svc.clone(), kind.to_string(), resource.to_string(), user(user_id));
    tokio::spawn(async move { svc.grant(kind, resource, user_id, CREATOR_ROLE.into()).await })
}

/// Both orders of a grant and a drop of its resource, queued in that order behind a test
/// transaction holding the resource lock both take. Drop first: the grant then finds the
/// tombstone and is Conflict. Grant first: the drop then deletes it. No grant survives.
#[tokio::test(flavor = "multi_thread")]
async fn a_grant_racing_drop_resource_leaves_no_grant() {
    let Some(pool) = test_pool().await else { return };
    let _serial = HOLDER_LOCK.lock().await;
    let user = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[&user])).await;
    let kind = unique_kind(&pool, "race-drop").await;
    declare(&svc, &kind, &["read"]).await;
    let store = Store { pool: pool.clone() };

    for (resource, drop_first) in [("drop-first", true), ("grant-first", false)] {
        let mut holder = pool.begin().await.unwrap();
        let holder_pid = backend_pid(&mut holder).await;
        store
            .lock_tx(&mut holder, resource_lock_key(&kind, resource))
            .await
            .unwrap();
        let spawn = |drop: bool| {
            if drop {
                spawn_drop(&svc, &kind, resource)
            } else {
                spawn_grant(&svc, &kind, resource, &user)
            }
        };
        let first = spawn(drop_first);
        assert!(
            waiters(&pool, holder_pid, 1).await,
            "{resource}: the first op never waited on the lock"
        );
        let second = spawn(!drop_first);
        assert!(
            waiters(&pool, holder_pid, 2).await,
            "{resource}: the second op never queued behind it"
        );
        holder.commit().await.unwrap();

        let (first, second) = (first.await.unwrap(), second.await.unwrap());
        let (dropped, granted) = if drop_first { (first, second) } else { (second, first) };
        dropped.unwrap();
        if drop_first {
            expect_err(granted, Status::Conflict, RESOURCE_DROPPED);
        } else {
            granted.unwrap();
        }
        assert_eq!(
            grants_on(&pool, &kind, resource).await,
            0,
            "{resource}: a grant survived the drop"
        );
        assert!(is_dropped(&pool, &kind, resource).await);
    }
    cleanup(&pool, &[&kind], &[]).await;
}

// ---- role edits ---------------------------------------------------------------------------

/// `create_role` refuses a taken name and actions outside the catalog; `update_role` swaps on
/// the role's revision, checks the catalog before the revision, and refuses the `full_catalog`
/// creator role. A narrowed catalog refuses the actions it dropped.
#[tokio::test]
async fn role_edits_check_the_catalog_and_compare_the_revision() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = unique_kind(&pool, "roles").await;
    declare(&svc, &kind, &["read", "write"]).await;

    assert_eq!(svc.create_role(&kind, "viewer", strings(&["read"])).await.unwrap(), 1);
    expect_err(
        svc.create_role(&kind, "viewer", strings(&["write"])).await,
        Status::Conflict,
        ROLE_EXISTS,
    );
    expect_err(
        svc.create_role(&kind, CREATOR_ROLE, vec![]).await,
        Status::Conflict,
        ROLE_EXISTS,
    );
    let r = svc.create_role(&kind, "editor", strings(&["read", "admin"])).await;
    expect_err(r, Status::Invalid, UNKNOWN_ACTION);
    assert_eq!(role_state(&pool, &kind, "editor").await, None);
    expect_invalid(svc.create_role(&kind, "Editor", strings(&["read"])).await);
    expect_invalid(svc.create_role(&kind, "editor", strings(&["read", "read"])).await);

    assert_eq!(
        svc.update_role(&kind, "viewer", strings(&["write", "read"]), 1)
            .await
            .unwrap(),
        2
    );
    let r = svc.update_role(&kind, "viewer", strings(&["read"]), 1).await;
    expect_err(r, Status::Conflict, STALE_REVISION);
    let r = svc.update_role(&kind, "viewer", strings(&["admin"]), 1).await;
    expect_err(r, Status::Invalid, UNKNOWN_ACTION);
    assert_eq!(
        role_state(&pool, &kind, "viewer").await,
        Some((strings(&["read", "write"]), false, 2))
    );
    expect_err(
        svc.update_role(&kind, "ghost", strings(&["read"]), 1).await,
        Status::NotFound,
        UNKNOWN_ROLE,
    );

    let r = svc.update_role(&kind, CREATOR_ROLE, strings(&["read"]), 1).await;
    expect_err(r, Status::Invalid, FULL_CATALOG_ROLE);
    assert_eq!(role_state(&pool, &kind, CREATOR_ROLE).await, Some((vec![], true, 1)));

    declare(&svc, &kind, &["write"]).await;
    let r = svc.update_role(&kind, "viewer", strings(&["read"]), 2).await;
    expect_err(r, Status::Invalid, UNKNOWN_ACTION);
    assert_eq!(
        svc.update_role(&kind, "viewer", strings(&["write"]), 2).await.unwrap(),
        3
    );
    cleanup(&pool, &[&kind], &[]).await;
}

/// `set_creator_role` swaps on the kind's revision; `grant_creator` then grants the new role.
#[tokio::test]
async fn set_creator_role_compares_the_kind_revision() {
    let Some(pool) = test_pool().await else { return };
    let user_id = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[&user_id])).await;
    let kind = unique_kind(&pool, "creator").await;
    declare(&svc, &kind, &["read"]).await;
    svc.create_role(&kind, "editor", strings(&["read"])).await.unwrap();

    expect_err(
        svc.set_creator_role(&kind, "ghost", 1).await,
        Status::NotFound,
        UNKNOWN_ROLE,
    );
    assert_eq!(svc.set_creator_role(&kind, "editor", 1).await.unwrap(), 2);
    expect_err(
        svc.set_creator_role(&kind, CREATOR_ROLE, 1).await,
        Status::Conflict,
        STALE_REVISION,
    );
    assert_eq!(
        kind_state(&pool, &kind).await,
        Some((OWNER.to_string(), strings(&["read"]), "editor".to_string(), 2))
    );
    svc.grant_creator(kind.clone(), "r".into(), user(&user_id))
        .await
        .unwrap();
    assert_eq!(grant_of(&pool, &kind, "r", &user_id).await.as_deref(), Some("editor"));
    cleanup(&pool, &[&kind], &[]).await;
}

/// `delete_role` refuses a role a grant or a global role holds and the kind's creator role,
/// and deletes it once nothing holds it. The default creator role is a `full_catalog` role,
/// refused as one.
#[tokio::test]
async fn delete_role_refuses_a_held_or_creator_role() {
    let Some(pool) = test_pool().await else { return };
    let user_id = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[&user_id])).await;
    let kind = unique_kind(&pool, "delete").await;
    declare(&svc, &kind, &["read"]).await;
    for role in ["viewer", "keeper", "editor"] {
        svc.create_role(&kind, role, strings(&["read"])).await.unwrap();
    }

    grant(&svc, &kind, "r", &user_id, "viewer").await.unwrap();
    expect_err(svc.delete_role(&kind, "viewer").await, Status::Conflict, ROLE_IN_USE);
    svc.revoke(kind.clone(), "r".into(), user(&user_id)).await.unwrap();
    svc.delete_role(&kind, "viewer").await.unwrap();
    assert_eq!(role_state(&pool, &kind, "viewer").await, None);

    svc.set_global_role(&kind, &user(&user_id), "keeper").await.unwrap();
    expect_err(svc.delete_role(&kind, "keeper").await, Status::Conflict, ROLE_IN_USE);
    svc.clear_global_role(&kind, &user(&user_id)).await.unwrap();
    svc.delete_role(&kind, "keeper").await.unwrap();

    expect_err(
        svc.delete_role(&kind, CREATOR_ROLE).await,
        Status::Invalid,
        FULL_CATALOG_ROLE,
    );
    svc.set_creator_role(&kind, "editor", 1).await.unwrap();
    expect_err(svc.delete_role(&kind, "editor").await, Status::Conflict, ROLE_IN_USE);
    assert!(role_state(&pool, &kind, "editor").await.is_some());
    assert!(role_state(&pool, &kind, CREATOR_ROLE).await.is_some());
    expect_err(svc.delete_role(&kind, "ghost").await, Status::NotFound, UNKNOWN_ROLE);
    cleanup(&pool, &[&kind], &[]).await;
}

/// `set_global_role` checks as a grant does and replaces the principal's global role;
/// `clear_global_role` of an absent one is Ok.
#[tokio::test]
async fn set_global_role_replaces_and_clear_is_idempotent() {
    let Some(pool) = test_pool().await else { return };
    let (user, stranger) = (unique_user(&pool).await, unique_user(&pool).await);
    let (_ctx, svc) = wired(&pool, Some(&[&user])).await;
    let (_down_ctx, down) = wired(&pool, None).await;
    let kind = unique_kind(&pool, "global").await;
    declare(&svc, &kind, &["read"]).await;
    svc.create_role(&kind, "viewer", strings(&["read"])).await.unwrap();

    svc.set_global_role(&kind, &self::user(&user), "viewer").await.unwrap();
    svc.set_global_role(&kind, &self::user(&user.to_uppercase()), CREATOR_ROLE)
        .await
        .unwrap();
    assert_eq!(global_of(&pool, &kind, &user).await.as_deref(), Some(CREATOR_ROLE));
    let r = svc.set_global_role(&kind, &self::user(&user), "ghost").await;
    expect_err(r, Status::NotFound, UNKNOWN_ROLE);
    let r = svc.set_global_role(&kind, &self::user(&stranger), "viewer").await;
    expect_err(r, Status::NotFound, UNKNOWN_USER);
    let r = down.set_global_role(&kind, &self::user(&user), "viewer").await;
    assert_eq!(r.unwrap_err().status, Status::Unavailable);
    assert_eq!(global_of(&pool, &kind, &user).await.as_deref(), Some(CREATOR_ROLE));

    svc.clear_global_role(&kind, &self::user(&user)).await.unwrap();
    svc.clear_global_role(&kind, &self::user(&user)).await.unwrap();
    assert_eq!(global_of(&pool, &kind, &user).await, None);
    cleanup(&pool, &[&kind], &[]).await;
}

/// Both orders of a `delete_role` and a `set_creator_role` naming the same role, each run as
/// the holder's transaction with the store's own steps. Creator change first: the delete waits
/// on its key-share lock on the role, then re-reads the kind and is Conflict. Delete first:
/// the creator change waits on the deleted row, then finds no role and changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn delete_role_racing_set_creator_role_never_deletes_the_creator() {
    let Some(pool) = test_pool().await else { return };
    let _serial = HOLDER_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = unique_kind(&pool, "race-creator").await;
    declare(&svc, &kind, &["read"]).await;
    for role in ["editor", "writer"] {
        svc.create_role(&kind, role, strings(&["read"])).await.unwrap();
    }
    let store = Store { pool: pool.clone() };

    let mut holder = pool.begin().await.unwrap();
    let holder_pid = backend_pid(&mut holder).await;
    store.kind_tx(&mut holder, &kind, Lock::Update).await.unwrap().unwrap();
    store
        .role_tx(&mut holder, &kind, "editor", Lock::KeyShare)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store
            .set_creator_role_tx(&mut holder, &kind, "editor", 1)
            .await
            .unwrap(),
        Some(2)
    );
    let delete = tokio::spawn({
        let (svc, kind) = (svc.clone(), kind.clone());
        async move { svc.delete_role(&kind, "editor").await }
    });
    assert!(
        blocked_query(&pool, holder_pid).await.is_some(),
        "the delete never waited on the creator change"
    );
    holder.commit().await.unwrap();
    expect_err(delete.await.unwrap(), Status::Conflict, ROLE_IN_USE);
    assert!(
        role_state(&pool, &kind, "editor").await.is_some(),
        "the creator role was deleted"
    );

    let mut holder = pool.begin().await.unwrap();
    let holder_pid = backend_pid(&mut holder).await;
    store
        .role_tx(&mut holder, &kind, "writer", Lock::Update)
        .await
        .unwrap()
        .unwrap();
    store.kind_tx(&mut holder, &kind, Lock::None).await.unwrap().unwrap();
    assert!(!store.role_held_tx(&mut holder, &kind, "writer").await.unwrap());
    store.delete_role_tx(&mut holder, &kind, "writer").await.unwrap();
    let change = tokio::spawn({
        let (svc, kind) = (svc.clone(), kind.clone());
        async move { svc.set_creator_role(&kind, "writer", 2).await }
    });
    assert!(
        blocked_query(&pool, holder_pid).await.is_some(),
        "the creator change never waited on the delete"
    );
    holder.commit().await.unwrap();
    expect_err(change.await.unwrap(), Status::NotFound, UNKNOWN_ROLE);
    assert_eq!(
        kind_state(&pool, &kind).await,
        Some((OWNER.to_string(), strings(&["read"]), "editor".to_string(), 2))
    );
    assert_eq!(role_state(&pool, &kind, "writer").await, None);
    cleanup(&pool, &[&kind], &[]).await;
}

/// A foreign key onto a role that `delete_role`'s held check does not read stands in for a
/// reference that check missed: its violation, raised by the delete statement or by a
/// deferred key at commit, answers Conflict [`ROLE_IN_USE`], never Internal.
#[tokio::test(flavor = "multi_thread")]
async fn a_foreign_key_violation_on_delete_role_is_role_in_use() {
    let Some(pool) = test_pool().await else { return };
    let _serial = HOLDER_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = unique_kind(&pool, "fk").await;
    declare(&svc, &kind, &["read"]).await;
    for role in ["now", "later"] {
        svc.create_role(&kind, role, strings(&["read"])).await.unwrap();
    }
    let schema = format!("authz_fk_{}", random_suffix(&pool).await);
    let refs = "(kind text, role text, FOREIGN KEY (kind, role) REFERENCES authz.roles (kind, name)";
    for sql in [
        format!("CREATE SCHEMA {schema}"),
        format!("CREATE TABLE {schema}.now_refs {refs})"),
        format!("CREATE TABLE {schema}.later_refs {refs} DEFERRABLE INITIALLY DEFERRED)"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap();
    }
    for table in ["now", "later"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {schema}.{table}_refs VALUES ($1, $2)"
        )))
        .bind(&kind)
        .bind(table)
        .execute(&pool)
        .await
        .unwrap();
    }

    let now = svc.delete_role(&kind, "now").await;
    let later = svc.delete_role(&kind, "later").await;
    // The roles lock first: a parallel delete of roles rows locks roles, then these fk tables,
    // so a drop that locked the tables first could deadlock with it.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE authz.roles IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    expect_err(now, Status::Conflict, ROLE_IN_USE);
    expect_err(later, Status::Conflict, ROLE_IN_USE);
    assert!(role_state(&pool, &kind, "now").await.is_some());
    assert!(role_state(&pool, &kind, "later").await.is_some());
    cleanup(&pool, &[&kind], &[]).await;
}

// ---- AuthzQuery ----

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

/// A `Client` principal's grant row, written past the service.
async fn plant_client_grant(pool: &PgPool, kind: &str, resource: &str, client_id: &str, role: &str) {
    sqlx::query(
        "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
         VALUES ($1, $2, 'client', $3, $4)",
    )
    .bind(kind)
    .bind(resource)
    .bind(client_id)
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
}

/// A `Client` principal's global role row, written past the service.
async fn plant_client_global_role(pool: &PgPool, kind: &str, client_id: &str, role: &str) {
    sqlx::query(
        "INSERT INTO authz.global_roles (kind, principal_kind, principal_id, role) \
         VALUES ($1, 'client', $2, $3)",
    )
    .bind(kind)
    .bind(client_id)
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
}

fn holder(p: Principal, role: &str, global: bool) -> Holder {
    Holder {
        principal: p,
        role: role.to_string(),
        global,
    }
}

#[tokio::test]
async fn actions_answer_the_global_and_the_resource_role() {
    let Some(pool) = test_pool().await else { return };
    let p = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[&p])).await;
    let kind = unique_kind(&pool, "qa").await;
    declare(&svc, &kind, &["delete", "read", "write"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    svc.create_role(&kind, "editor", strings(&["read", "write"]))
        .await
        .unwrap();
    svc.set_global_role(&kind, &user(&p), "reader").await.unwrap();
    grant(&svc, &kind, "r1", &p, "editor").await.unwrap();
    svc.grant_creator(kind.clone(), "r2".into(), user(&p)).await.unwrap();

    let ask = |principal: Principal, resource: Option<&str>| {
        svc.actions(principal, kind.clone(), resource.map(str::to_string))
    };
    assert_eq!(
        ask(user(&p), None).await.unwrap(),
        Actions {
            global: strings(&["read"]),
            resource: vec![]
        }
    );
    assert_eq!(
        ask(user(&p), Some("r1")).await.unwrap(),
        Actions {
            global: strings(&["read"]),
            resource: strings(&["read", "write"])
        }
    );
    // The creator role is full_catalog: the whole catalog, in catalog order.
    assert_eq!(
        ask(user(&p), Some("r2")).await.unwrap().resource,
        strings(&["delete", "read", "write"])
    );
    assert_eq!(ask(user(&p), Some("r3")).await.unwrap().resource, Vec::<String>::new());
    // Another spelling of the same uuid is the same principal.
    assert_eq!(
        ask(user(&p.to_ascii_uppercase()), Some("r1")).await.unwrap().resource,
        strings(&["read", "write"])
    );
    expect_err(ask(user("not-a-uuid"), None).await, Status::Invalid, MALFORMED_USER_ID);
    // A client principal matches only its own rows: none, then the planted one.
    let none = Actions {
        global: vec![],
        resource: vec![],
    };
    assert_eq!(ask(client("svc-a"), Some("r1")).await.unwrap(), none);
    plant_client_grant(&pool, &kind, "r1", "svc-a", "reader").await;
    assert_eq!(
        ask(client("svc-a"), Some("r1")).await.unwrap().resource,
        strings(&["read"])
    );
    cleanup(&pool, &[&kind], &[]).await;
}

#[tokio::test]
async fn a_redeclare_reshapes_every_answer_through_the_catalog() {
    let Some(pool) = test_pool().await else { return };
    let p = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[&p])).await;
    let kind = unique_kind(&pool, "qr").await;
    declare(&svc, &kind, &["read", "write"]).await;
    svc.create_role(&kind, "editor", strings(&["read", "write"]))
        .await
        .unwrap();
    grant(&svc, &kind, "r1", &p, "editor").await.unwrap();
    svc.grant_creator(kind.clone(), "r2".into(), user(&p)).await.unwrap();

    // Drops write, adds share: the editor keeps its stored actions, the answers do not.
    declare(&svc, &kind, &["read", "share"]).await;
    let on = |r: &str| svc.actions(user(&p), kind.clone(), Some(r.to_string()));
    assert_eq!(on("r1").await.unwrap().resource, strings(&["read"]));
    assert_eq!(on("r2").await.unwrap().resource, strings(&["read", "share"]));
    let only = |r: Resources| match r {
        Resources::Only { resources, next: None } => resources,
        other => panic!("expected one Only page, got {other:?}"),
    };
    let rf = |a: &str| svc.resources_for(user(&p), kind.clone(), a.to_string(), None, 10);
    expect_err(rf("write").await, Status::Invalid, UNKNOWN_ACTION);
    assert_eq!(only(rf("share").await.unwrap()), strings(&["r2"]));
    assert_eq!(only(rf("read").await.unwrap()), strings(&["r1", "r2"]));
    cleanup(&pool, &[&kind], &[]).await;
}

#[tokio::test]
async fn resources_for_is_all_for_a_global_holder_and_pages_otherwise() {
    let Some(pool) = test_pool().await else { return };
    let p = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[&p])).await;
    let kind = unique_kind(&pool, "qp").await;
    declare(&svc, &kind, &["read", "write"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    svc.create_role(&kind, "editor", strings(&["read", "write"]))
        .await
        .unwrap();
    svc.set_global_role(&kind, &user(&p), "reader").await.unwrap();
    for r in ["c", "a", "b"] {
        grant(&svc, &kind, r, &p, "editor").await.unwrap();
    }
    let rf = |a: &str, cursor: Option<String>, limit: u32| {
        svc.resources_for(user(&p), kind.clone(), a.to_string(), cursor, limit)
    };
    assert_eq!(rf("read", None, 2).await.unwrap(), Resources::All);

    let Resources::Only {
        resources,
        next: Some(next),
    } = rf("write", None, 2).await.unwrap()
    else {
        panic!("expected a first page with a next cursor");
    };
    assert_eq!(resources, strings(&["a", "b"]));
    assert_eq!(
        rf("write", Some(next), 2).await.unwrap(),
        Resources::Only {
            resources: strings(&["c"]),
            next: None
        }
    );
    expect_invalid(rf("write", None, 0).await);
    expect_err(
        rf("write", Some("!!".into()), 2).await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    // A cursor minted by another op names another order.
    let foreign = encode_cursor(HOLDERS_CURSOR, &["user", &p]);
    expect_err(rf("write", Some(foreign), 2).await, Status::Invalid, MALFORMED_CURSOR);
    let over = rf("write", Some("a".repeat(MAX_CURSOR_BYTES + 1)), 2)
        .await
        .expect_err("over the cap");
    assert_eq!(over.status, Status::Invalid);
    assert_ne!(over.msg, MALFORMED_CURSOR);
    cleanup(&pool, &[&kind], &[]).await;
}

/// A global role that is a full_catalog role holds every action the current catalog lists, one
/// added after the role was stored included, so resources_for answers All for it.
#[tokio::test]
async fn resources_for_is_all_for_a_global_full_catalog_role_after_a_redeclare() {
    let Some(pool) = test_pool().await else { return };
    let p = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[&p])).await;
    let kind = unique_kind(&pool, "qc").await;
    declare(&svc, &kind, &["read"]).await;
    svc.set_global_role(&kind, &user(&p), CREATOR_ROLE).await.unwrap();
    // share is in no stored role's action list; only the creator role's full_catalog flag
    // grants it.
    declare(&svc, &kind, &["read", "share"]).await;
    let rf = |a: &str| svc.resources_for(user(&p), kind.clone(), a.to_string(), None, 10);
    assert_eq!(rf("share").await.unwrap(), Resources::All);
    assert_eq!(rf("read").await.unwrap(), Resources::All);
    cleanup(&pool, &[&kind], &[]).await;
}

#[tokio::test]
async fn holders_page_by_principal_and_leave_out_a_deleted_user() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    let users = [
        unique_user(&pool).await,
        unique_user(&pool).await,
        unique_user(&pool).await,
    ];
    let ids: Vec<&str> = users.iter().map(String::as_str).collect();
    let (_ctx, svc) = wired(&pool, Some(&ids)).await;
    let kind = unique_kind(&pool, "qh").await;
    declare(&svc, &kind, &["read"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    for p in &ids {
        grant(&svc, &kind, "r1", p, "reader").await.unwrap();
    }
    grant(&svc, &kind, "r2", ids[0], "reader").await.unwrap();
    plant_client_grant(&pool, &kind, "r1", "svc-a", "reader").await;
    // The grant row stays until the purge sweep; the answer leaves it out at once.
    plant_purged(&pool, ids[2]).await;

    let page = |cursor: Option<String>| svc.holders(kind.clone(), "r1".into(), cursor, 2);
    let live = sorted(vec![users[0].clone(), users[1].clone()]);
    let first = page(None).await.unwrap();
    // "client" sorts before "user".
    assert_eq!(
        first.holders,
        vec![
            holder(client("svc-a"), "reader", false),
            holder(user(&live[0]), "reader", false)
        ]
    );
    let second = page(first.next.clone()).await.unwrap();
    assert_eq!(
        second,
        HoldersPage {
            holders: vec![holder(user(&live[1]), "reader", false)],
            next: None
        }
    );
    expect_err(page(Some(B64_GARBAGE.into())).await, Status::Invalid, MALFORMED_CURSOR);
    expect_invalid(svc.holders(kind.clone(), "r1".into(), None, 0).await);
    cleanup(&pool, &[&kind], &ids).await;
}

/// Valid base64url whose text is no cursor.
const B64_GARBAGE: &str = "bm90LWEtY3Vyc29y";

#[tokio::test]
async fn holders_of_kind_has_a_row_per_principal_role_and_scope() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    let users = [
        unique_user(&pool).await,
        unique_user(&pool).await,
        unique_user(&pool).await,
    ];
    let ids: Vec<&str> = users.iter().map(String::as_str).collect();
    let (_ctx, svc) = wired(&pool, Some(&ids)).await;
    let kind = unique_kind(&pool, "qk").await;
    declare(&svc, &kind, &["read", "write"]).await;
    svc.create_role(&kind, "editor", strings(&["read", "write"]))
        .await
        .unwrap();
    svc.create_role(&kind, "viewer", strings(&["read"])).await.unwrap();
    // ids[0]: editor globally and on two resources (one resource row), viewer on a third.
    svc.set_global_role(&kind, &user(ids[0]), "editor").await.unwrap();
    grant(&svc, &kind, "r1", ids[0], "editor").await.unwrap();
    grant(&svc, &kind, "r2", ids[0], "editor").await.unwrap();
    grant(&svc, &kind, "r3", ids[0], "viewer").await.unwrap();
    grant(&svc, &kind, "r1", ids[1], "viewer").await.unwrap();
    svc.set_global_role(&kind, &user(ids[2]), "viewer").await.unwrap();
    grant(&svc, &kind, "r1", ids[2], "editor").await.unwrap();
    plant_purged(&pool, ids[2]).await;

    let mut want = vec![
        holder(user(ids[0]), "editor", true),
        holder(user(ids[0]), "editor", false),
        holder(user(ids[0]), "viewer", false),
        holder(user(ids[1]), "viewer", false),
    ];
    if ids[1] < ids[0] {
        want.rotate_right(1);
    }
    // One row a page walks every boundary, the global and resource rows of ids[0] included.
    let mut got = Vec::new();
    let mut cursor = None;
    for _ in 0..10 {
        let page = svc.holders_of_kind(kind.clone(), cursor, 1).await.unwrap();
        got.extend(page.holders);
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(got, want);
    // A page cut between ids[0]'s global and resource rows resumes between them.
    let cut = want.iter().position(|h| h.global).unwrap() + 1;
    let head = svc.holders_of_kind(kind.clone(), None, cut as u32).await.unwrap();
    assert_eq!(head.holders, want[..cut]);
    assert_eq!(
        svc.holders_of_kind(kind.clone(), head.next, 500).await.unwrap().holders,
        want[cut..]
    );
    expect_err(
        svc.holders_of_kind(kind.clone(), Some(B64_GARBAGE.into()), 1).await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    cleanup(&pool, &[&kind], &ids).await;
}

/// A last page exactly `limit` rows long carries no cursor: the `limit + 1` read finds no
/// further row, so no client follows a cursor to an empty page.
#[tokio::test]
async fn an_exactly_full_last_page_has_no_next_cursor() {
    let Some(pool) = test_pool().await else { return };
    let users = [unique_user(&pool).await, unique_user(&pool).await];
    let ids: Vec<&str> = users.iter().map(String::as_str).collect();
    let (_ctx, svc) = wired(&pool, Some(&ids)).await;
    let kind = unique_kind(&pool, "qf").await;
    declare(&svc, &kind, &["read"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    for p in &ids {
        grant(&svc, &kind, "r1", p, "reader").await.unwrap();
    }
    grant(&svc, &kind, "r2", ids[0], "reader").await.unwrap();

    assert_eq!(
        svc.resources_for(user(ids[0]), kind.clone(), "read".into(), None, 2)
            .await
            .unwrap(),
        Resources::Only {
            resources: strings(&["r1", "r2"]),
            next: None
        }
    );
    // Two grants on r1, and two (principal, role) rows on the kind.
    let both: Vec<Holder> = sorted(users.to_vec())
        .iter()
        .map(|p| holder(user(p), "reader", false))
        .collect();
    assert_eq!(
        svc.holders(kind.clone(), "r1".into(), None, 2).await.unwrap(),
        HoldersPage {
            holders: both.clone(),
            next: None
        }
    );
    assert_eq!(
        svc.holders_of_kind(kind.clone(), None, 2).await.unwrap(),
        HoldersPage {
            holders: both,
            next: None
        }
    );
    expect_invalid(svc.holders_of_kind(kind.clone(), None, 0).await);
    cleanup(&pool, &[&kind], &ids).await;
}

#[tokio::test]
async fn every_query_on_an_undeclared_kind_is_unknown_kind() {
    let Some(pool) = test_pool().await else { return };
    let p = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = unique_kind(&pool, "qu").await;
    let unknown = |r: Result<(), Error>| expect_err(r, Status::NotFound, UNKNOWN_KIND);
    unknown(svc.actions(user(&p), kind.clone(), None).await.map(drop));
    unknown(svc.actions(user(&p), kind.clone(), Some("r".into())).await.map(drop));
    unknown(
        svc.resources_for(user(&p), kind.clone(), "read".into(), None, 1)
            .await
            .map(drop),
    );
    unknown(svc.holders(kind.clone(), "r".into(), None, 1).await.map(drop));
    unknown(svc.holders_of_kind(kind.clone(), None, 1).await.map(drop));
}

#[test]
fn cursors_round_trip_and_refuse_what_this_module_did_not_mint() {
    let id = "00000000-0000-4000-8000-000000000001";
    assert_eq!(
        decode_resources_cursor(&encode_cursor(RESOURCES_CURSOR, &["a|b"])).unwrap(),
        "a|b"
    );
    assert_eq!(
        decode_holders_cursor(&encode_cursor(HOLDERS_CURSOR, &["client", "x|y"])).unwrap(),
        ("client".to_string(), "x|y".to_string())
    );
    assert_eq!(
        decode_holders_of_kind_cursor(&encode_cursor(HOLDERS_OF_KIND_CURSOR, &["user", "g", "editor", id])).unwrap(),
        ("user".to_string(), id.to_string(), true, "editor".to_string())
    );
    let malformed = |r: Result<(), Error>| expect_err(r, Status::Invalid, MALFORMED_CURSOR);
    malformed(decode_resources_cursor("").map(drop));
    malformed(decode_resources_cursor("%%").map(drop));
    malformed(decode_resources_cursor(&encode_cursor(HOLDERS_CURSOR, &["user", id])).map(drop));
    malformed(decode_holders_cursor(&encode_cursor(HOLDERS_CURSOR, &["group", id])).map(drop));
    malformed(decode_holders_cursor(&encode_cursor(HOLDERS_CURSOR, &["user"])).map(drop));
    malformed(
        decode_holders_of_kind_cursor(&encode_cursor(HOLDERS_OF_KIND_CURSOR, &["user", "x", "editor", id])).map(drop),
    );
    malformed(
        decode_holders_of_kind_cursor(&encode_cursor(HOLDERS_OF_KIND_CURSOR, &["user", "g", "Editor", id])).map(drop),
    );
    let over = decode_resources_cursor(&"a".repeat(MAX_CURSOR_BYTES + 1)).unwrap_err();
    assert_eq!(over.status, Status::Invalid);
    assert_ne!(over.msg, MALFORMED_CURSOR);
    assert_eq!(page_limit(1).unwrap(), 1);
    assert_eq!(page_limit(u32::MAX).unwrap(), MAX_PAGE_LIMIT as usize);
    expect_invalid(page_limit(0));
}

// ---- the purge ----------------------------------------------------------------------------

/// Serializes the tests that plant or sweep `authz.purged_users` or `authz.purged_clients`: a
/// sweep claims every unswept tombstone in both, not only its own test's. Taken after [`HOLDER_LOCK`].
pub(super) static PURGE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A fixed user id sorting below every random one, so the next fire claims it first.
fn fixed_user(n: u64) -> String {
    format!("00000000-0000-0000-0000-{n:012x}")
}

/// Deletes every tombstone and principal row in the fixed-id range, which only the purge tests
/// use, so a red earlier run cannot starve this one's fire.
async fn clear_fixed_users(pool: &PgPool) {
    for table in ["grants", "global_roles"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM authz.{table} WHERE principal_id LIKE '00000000-0000-0000-0000-%'"
        )))
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query("DELETE FROM authz.purged_users WHERE user_id < '00000000-0000-0000-0001-000000000000'")
        .execute(pool)
        .await
        .unwrap();
}

/// `Some(swept)` for a planted user, `None` for one never planted.
async fn tombstone(pool: &PgPool, user: &str) -> Option<bool> {
    sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM authz.purged_users WHERE user_id = $1::uuid")
        .bind(user)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn plant_tombstone(svc: &Service, pool: &PgPool, user: &str) {
    let mut tx = pool.begin().await.unwrap();
    svc.store.plant_purged_user_tx(&mut tx, user).await.unwrap();
    tx.commit().await.unwrap();
}

/// One fire with a budget that never runs out, so only the per-fire caps bound it.
async fn sweep(svc: &Service, pool: &PgPool) {
    let mut tx = pool.begin().await.unwrap();
    svc.sweep_purged(&mut tx, Duration::MAX).await.unwrap();
    tx.commit().await.unwrap();
}

/// Rows of every principal kind whose id is `id`, over grants and global roles of `kind`.
async fn principal_rows(pool: &PgPool, kind: &str, principal_kind: &str, id: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM authz.grants \
                  WHERE kind = $1 AND principal_kind = $2 AND principal_id = $3) \
              + (SELECT count(*) FROM authz.global_roles \
                  WHERE kind = $1 AND principal_kind = $2 AND principal_id = $3)",
    )
    .bind(kind)
    .bind(principal_kind)
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn fired(name: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "name": name })).unwrap()
}

/// Planting deletes nothing, and a redelivery, in any spelling, never resets `swept_at`.
#[tokio::test]
async fn the_tombstone_only_plants_and_never_resets_swept_at() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_users(&pool).await;
    let user_id = fixed_user(0x10);
    let (_ctx, svc) = wired(&pool, Some(&[&user_id])).await;
    let kind = unique_kind(&pool, "plant").await;
    declare(&svc, &kind, &["read"]).await;
    grant(&svc, &kind, "r", &user_id, CREATOR_ROLE).await.unwrap();
    svc.set_global_role(&kind, &user(&user_id), CREATOR_ROLE).await.unwrap();

    plant_tombstone(&svc, &pool, &user_id).await;
    assert_eq!(tombstone(&pool, &user_id).await, Some(false));
    assert_eq!(
        principal_rows(&pool, &kind, "user", &user_id).await,
        2,
        "planting deletes nothing"
    );

    sweep(&svc, &pool).await;
    assert_eq!(tombstone(&pool, &user_id).await, Some(true));
    plant_tombstone(&svc, &pool, &user_id.to_uppercase()).await;
    assert_eq!(
        tombstone(&pool, &user_id).await,
        Some(true),
        "a redelivery must not reset swept_at"
    );
    cleanup(&pool, &[&kind], &[&user_id]).await;
}

/// The sweep deletes the deleted user's grants and global role, and leaves another user's and a
/// client's under the same id; a second fire changes nothing.
#[tokio::test]
async fn the_sweep_deletes_the_users_rows_and_leaves_the_rest() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_users(&pool).await;
    let (gone, kept) = (fixed_user(0x20), fixed_user(0x21));
    let (_ctx, svc) = wired(&pool, Some(&[&gone, &kept])).await;
    let kind = unique_kind(&pool, "sweep").await;
    declare(&svc, &kind, &["read"]).await;
    for user_id in [&gone, &kept] {
        grant(&svc, &kind, "r1", user_id, CREATOR_ROLE).await.unwrap();
        grant(&svc, &kind, "r2", user_id, CREATOR_ROLE).await.unwrap();
        svc.set_global_role(&kind, &user(user_id), CREATOR_ROLE).await.unwrap();
    }
    plant_client_grant(&pool, &kind, "r1", &gone, CREATOR_ROLE).await;
    plant_client_global_role(&pool, &kind, &gone, CREATOR_ROLE).await;

    plant_tombstone(&svc, &pool, &gone).await;
    sweep(&svc, &pool).await;
    assert_eq!(principal_rows(&pool, &kind, "user", &gone).await, 0);
    assert_eq!(tombstone(&pool, &gone).await, Some(true));
    assert_eq!(principal_rows(&pool, &kind, "user", &kept).await, 3);
    assert_eq!(tombstone(&pool, &kept).await, None);
    assert_eq!(
        principal_rows(&pool, &kind, "client", &gone).await,
        2,
        "client rows are not a user's"
    );

    sweep(&svc, &pool).await;
    assert_eq!(principal_rows(&pool, &kind, "user", &kept).await, 3);
    assert_eq!(principal_rows(&pool, &kind, "client", &gone).await, 2);
    cleanup(&pool, &[&kind], &[&gone]).await;
}

/// Every write stores a user's canonical spelling, so the sweep's delete by the tombstone's
/// canonical id finds every row a variant spelling wrote.
#[tokio::test]
async fn a_variant_spelling_is_stored_canonical_and_swept() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_users(&pool).await;
    let user_id = fixed_user(0x5abc);
    let (upper, bare) = (user_id.to_uppercase(), user_id.replace('-', "").to_uppercase());
    let (_ctx, svc) = wired(&pool, Some(&[&user_id])).await;
    let kind = unique_kind(&pool, "spelling").await;
    declare(&svc, &kind, &["read"]).await;
    grant(&svc, &kind, "r1", &upper, CREATOR_ROLE).await.unwrap();
    grant(&svc, &kind, "r2", &bare, CREATOR_ROLE).await.unwrap();
    svc.set_global_role(&kind, &user(&bare), CREATOR_ROLE).await.unwrap();
    let stored: Vec<String> = sqlx::query_scalar(
        "SELECT principal_id FROM authz.grants WHERE kind = $1 \
         UNION SELECT principal_id FROM authz.global_roles WHERE kind = $1",
    )
    .bind(&kind)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(stored, vec![user_id.clone()]);

    plant_tombstone(&svc, &pool, &upper).await;
    sweep(&svc, &pool).await;
    assert_eq!(principal_rows(&pool, &kind, "user", &user_id).await, 0);
    cleanup(&pool, &[&kind], &[&user_id]).await;
}

/// A fire for another schedule sweeps nothing; the purge schedule's sweeps the same tombstone.
#[tokio::test]
async fn the_sweep_handler_ignores_a_foreign_schedule_name() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_users(&pool).await;
    let user = fixed_user(0x30);
    let (_ctx, svc) = wired(&pool, Some(&[&user])).await;
    let kind = unique_kind(&pool, "fired").await;
    declare(&svc, &kind, &["read"]).await;
    grant(&svc, &kind, "r", &user, CREATOR_ROLE).await.unwrap();
    plant_tombstone(&svc, &pool, &user).await;
    let handler = projection::PurgeSweepHandler { svc: svc.clone() };

    for (name, rows, swept) in [("some-other-job", 1, false), (projection::PURGE_SCHEDULE_NAME, 0, true)] {
        let mut tx = pool.begin().await.unwrap();
        let delivery = Delivery {
            event_id: "authz:test",
            tx: AnyTx::new(&mut *tx),
        };
        handler.call(delivery, fired(name)).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            principal_rows(&pool, &kind, "user", &user).await,
            rows,
            "after a {name} fire"
        );
        assert_eq!(tombstone(&pool, &user).await, Some(swept), "after a {name} fire");
    }
    cleanup(&pool, &[&kind], &[&user]).await;
}

/// One fire sweeps the lowest [`projection::USERS_PER_FIRE`] of 65 tombstones; the next
/// fire sweeps the last.
#[tokio::test]
async fn one_fire_sweeps_at_most_64_users() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_users(&pool).await;
    let ids: Vec<String> = (0x100..0x100 + 65).map(fixed_user).collect();
    let (_ctx, svc) = wired(&pool, None).await;
    for id in &ids {
        plant_tombstone(&svc, &pool, id).await;
    }
    let unswept = || async {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT user_id::text FROM authz.purged_users \
              WHERE user_id = ANY($1::uuid[]) AND swept_at IS NULL ORDER BY user_id",
        )
        .bind(&ids)
        .fetch_all(&pool)
        .await
        .unwrap();
        rows
    };

    sweep(&svc, &pool).await;
    assert_eq!(unswept().await, vec![ids[64].clone()]);
    sweep(&svc, &pool).await;
    assert!(unswept().await.is_empty());
    clear_fixed_users(&pool).await;
}

/// A grant arriving while a sweep that swept its user is open waits on the user lock, then
/// finds the tombstone: Conflict and no row.
#[tokio::test(flavor = "multi_thread")]
async fn a_grant_behind_an_open_sweep_is_user_deleted() {
    let Some(pool) = test_pool().await else { return };
    let _serial = HOLDER_LOCK.lock().await;
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_users(&pool).await;
    let user = fixed_user(0x40);
    let (_ctx, svc) = wired(&pool, Some(&[&user])).await;
    let kind = unique_kind(&pool, "behind").await;
    declare(&svc, &kind, &["read"]).await;
    plant_tombstone(&svc, &pool, &user).await;

    let mut sweep_tx = pool.begin().await.unwrap();
    let holder = backend_pid(&mut sweep_tx).await;
    svc.sweep_purged(&mut sweep_tx, Duration::MAX).await.unwrap();
    let racer = spawn_grant(&svc, &kind, "r", &user);
    let waiting = blocked_query(&pool, holder).await;
    assert!(
        waiting.as_deref().is_some_and(|q| q.contains("pg_advisory_xact_lock")),
        "the grant must wait on the user lock the open sweep holds, saw {waiting:?}"
    );
    sweep_tx.commit().await.unwrap();

    expect_err(racer.await.unwrap(), Status::Conflict, USER_DELETED);
    assert_eq!(grant_of(&pool, &kind, "r", &user).await, None);
    cleanup(&pool, &[&kind], &[&user]).await;
}

/// A grant past its tombstone check when the user is deleted holds the user lock, so the
/// sweep waits for it to commit and then deletes its row.
#[tokio::test(flavor = "multi_thread")]
async fn a_grant_in_flight_when_the_sweep_starts_is_swept() {
    let Some(pool) = test_pool().await else { return };
    let _serial = HOLDER_LOCK.lock().await;
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_users(&pool).await;
    let user = fixed_user(0x50);
    let (_ctx, svc) = wired(&pool, Some(&[&user])).await;
    let kind = unique_kind(&pool, "inflight").await;
    declare(&svc, &kind, &["read"]).await;

    // An uncommitted row of the same key parks the grant at its upsert, after its checks.
    let mut row_tx = pool.begin().await.unwrap();
    let holder = backend_pid(&mut row_tx).await;
    sqlx::query(
        "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
         VALUES ($1, 'r', 'user', $2, $3)",
    )
    .bind(&kind)
    .bind(&user)
    .bind(CREATOR_ROLE)
    .execute(&mut *row_tx)
    .await
    .unwrap();
    let racer = spawn_grant(&svc, &kind, "r", &user);
    let granter = blocked_pid(&pool, holder)
        .await
        .expect("the grant must park on the uncommitted row");

    plant_tombstone(&svc, &pool, &user).await;
    let sweeper = tokio::spawn({
        let (svc, pool) = (svc.clone(), pool.clone());
        async move { sweep(&svc, &pool).await }
    });
    let waiting = blocked_query(&pool, granter).await;
    assert!(
        waiting.as_deref().is_some_and(|q| q.contains("pg_advisory_xact_lock")),
        "the sweep must wait on the user lock the in-flight grant holds, saw {waiting:?}"
    );
    row_tx.rollback().await.unwrap();

    racer.await.unwrap().unwrap();
    sweeper.await.unwrap();
    assert_eq!(grant_of(&pool, &kind, "r", &user).await, None);
    assert_eq!(tombstone(&pool, &user).await, Some(true));
    expect_err(
        grant(&svc, &kind, "r", &user, CREATOR_ROLE).await,
        Status::Conflict,
        USER_DELETED,
    );
    cleanup(&pool, &[&kind], &[&user]).await;
}

/// A drop of a resource on which a sweep holds one deleted user's rows and has yet to sweep
/// another's: the drop waits on the first row the sweep holds without holding the second, so
/// the sweep finishes and then the drop does. User `b` sorts after `a` but its row is
/// written first, so a drop locking in write order would hold it and deadlock the sweep.
#[tokio::test(flavor = "multi_thread")]
async fn a_drop_racing_a_sweep_waits_and_never_deadlocks() {
    let Some(pool) = test_pool().await else { return };
    let _serial = HOLDER_LOCK.lock().await;
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_users(&pool).await;
    let (a, b) = (fixed_user(0x60), fixed_user(0x61));
    let (_ctx, svc) = wired(&pool, Some(&[&a, &b])).await;
    let kind = unique_kind(&pool, "dropsweep").await;
    declare(&svc, &kind, &["read"]).await;
    grant(&svc, &kind, "r", &b, CREATOR_ROLE).await.unwrap();
    grant(&svc, &kind, "r", &a, CREATOR_ROLE).await.unwrap();
    plant_tombstone(&svc, &pool, &a).await;
    plant_tombstone(&svc, &pool, &b).await;

    // Holding b's user lock parks the sweep after it deleted a's rows.
    let mut gate = pool.begin().await.unwrap();
    let gate_pid = backend_pid(&mut gate).await;
    svc.store.lock_tx(&mut gate, user_lock_key(&b)).await.unwrap();
    let mut sweep_tx = pool.begin().await.unwrap();
    let sweep_pid = backend_pid(&mut sweep_tx).await;
    let sweeper = tokio::spawn({
        let svc = svc.clone();
        async move {
            svc.sweep_purged(&mut sweep_tx, Duration::MAX).await?;
            sweep_tx.commit().await.map_err(bus::Error::transport)
        }
    });
    let waiting = blocked_query(&pool, gate_pid).await;
    assert!(
        waiting.as_deref().is_some_and(|q| q.contains("pg_advisory_xact_lock")),
        "the sweep must park on b's user lock, saw {waiting:?}"
    );

    let dropper = spawn_drop(&svc, &kind, "r");
    let waiting = blocked_query(&pool, sweep_pid).await;
    assert!(
        waiting.as_deref().is_some_and(|q| q.contains("authz.grants")),
        "the drop must wait on a's row the sweep holds, saw {waiting:?}"
    );
    gate.rollback().await.unwrap();

    let swept = sweeper.await.unwrap();
    let dropped = dropper.await.unwrap();
    assert!(swept.is_ok(), "the sweep must commit, got {swept:?}");
    assert!(dropped.is_ok(), "the drop must commit, got {dropped:?}");
    assert_eq!(grants_on(&pool, &kind, "r").await, 0);
    assert!(is_dropped(&pool, &kind, "r").await);
    assert_eq!(tombstone(&pool, &a).await, Some(true));
    assert_eq!(tombstone(&pool, &b).await, Some(true));
    cleanup(&pool, &[&kind], &[&a, &b]).await;
}

// ---- the client purge ---------------------------------------------------------------------

/// A fixed client id sorting bytewise below every `svc-` one, so the next fire claims it first.
fn fixed_client(tag: &str) -> String {
    format!("!purge-{tag}")
}

/// Deletes every client tombstone and principal row in the fixed client-id range, which only the
/// client purge tests use, so a red earlier run cannot starve this one's fire.
async fn clear_fixed_clients(pool: &PgPool) {
    for table in ["grants", "global_roles"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM authz.{table} WHERE principal_id LIKE '!purge-%'"
        )))
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query("DELETE FROM authz.purged_clients WHERE client_id LIKE '!purge-%'")
        .execute(pool)
        .await
        .unwrap();
}

/// `Some(swept)` for a planted client, `None` for one never planted.
async fn client_tombstone(pool: &PgPool, client_id: &str) -> Option<bool> {
    sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM authz.purged_clients WHERE client_id = $1")
        .bind(client_id)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn plant_client_tombstone(svc: &Service, pool: &PgPool, client_id: &str) {
    let mut tx = pool.begin().await.unwrap();
    svc.store.plant_purged_client_tx(&mut tx, client_id).await.unwrap();
    tx.commit().await.unwrap();
}

async fn client_grant(svc: &Service, kind: &str, resource: &str, client_id: &str) -> Result<(), Error> {
    svc.grant(
        kind.to_string(),
        resource.to_string(),
        client(client_id),
        CREATOR_ROLE.to_string(),
    )
    .await
}

/// A client authz recorded as deleted, which the ClientDirectory still knows, is refused every
/// write that gives it a role and gets nothing; another client is unaffected.
#[tokio::test]
async fn a_deleted_client_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_clients(&pool).await;
    let (gone, alive) = (fixed_client("refused-gone"), fixed_client("refused-alive"));
    let (_ctx, svc) = wired_with_clients(&pool, Some(&[]), Some(&[&gone, &alive])).await;
    let kind = unique_kind(&pool, "cpurged").await;
    declare(&svc, &kind, &["read"]).await;
    svc.set_global_role(&kind, &client(&gone), CREATOR_ROLE).await.unwrap();
    plant_client_tombstone(&svc, &pool, &gone).await;

    let deleted = |e: Result<(), Error>| expect_err(e, Status::Conflict, CLIENT_DELETED);
    deleted(client_grant(&svc, &kind, "r", &gone).await);
    deleted(svc.grant_creator(kind.clone(), "r".into(), client(&gone)).await);
    deleted(svc.set_global_role(&kind, &client(&gone), CREATOR_ROLE).await);
    deleted(
        svc.change_global_role(&kind, &client(&gone), CREATOR_ROLE, CREATOR_ROLE)
            .await,
    );
    assert_eq!(client_grant_of(&pool, &kind, "r", &gone).await, None);
    assert_eq!(
        principal_rows(&pool, &kind, "client", &gone).await,
        1,
        "only the global role set before"
    );

    client_grant(&svc, &kind, "r", &alive).await.unwrap();
    cleanup(&pool, &[&kind], &[]).await;
    clear_fixed_clients(&pool).await;
}

/// The operator write gives a client the ClientDirectory does not know a global role, which
/// `actions` then answers; the repeat is a no-op; an undeclared kind or role is NotDeclared,
/// a malformed name Refused, and none of them writes.
#[tokio::test]
async fn an_operator_sets_a_client_global_role_without_the_directory() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired_with_clients(&pool, Some(&[]), Some(&[])).await;
    let kind = unique_kind(&pool, "opgrant").await;
    let bot = format!("c_op{}", random_suffix(&pool).await);
    let not_declared = |r: Result<(), OperatorGrantError>, msg: &str| match r {
        Err(OperatorGrantError::NotDeclared(e)) => assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, msg)),
        other => panic!("expected NotDeclared {msg}, got {other:?}"),
    };
    not_declared(
        svc.set_client_global_role_unchecked(&kind, &bot, CREATOR_ROLE).await,
        UNKNOWN_KIND,
    );
    declare(&svc, &kind, &["read", "write"]).await;
    not_declared(
        svc.set_client_global_role_unchecked(&kind, &bot, "ghost").await,
        UNKNOWN_ROLE,
    );
    match svc.set_client_global_role_unchecked(&kind, &bot, "").await {
        Err(OperatorGrantError::Refused(e)) => assert_eq!(e.status, Status::Invalid),
        other => panic!("expected Refused Invalid, got {other:?}"),
    }
    assert_eq!(principal_rows(&pool, &kind, "client", &bot).await, 0);
    let unknown = svc.set_global_role(&kind, &client(&bot), CREATOR_ROLE).await;
    expect_err(unknown, Status::NotFound, UNKNOWN_CLIENT);

    svc.set_client_global_role_unchecked(&kind, &bot, CREATOR_ROLE)
        .await
        .unwrap();
    svc.set_client_global_role_unchecked(&kind, &bot, CREATOR_ROLE)
        .await
        .unwrap();
    assert_eq!(principal_rows(&pool, &kind, "client", &bot).await, 1);
    let actions = svc.actions(client(&bot), kind.clone(), None).await.unwrap();
    assert_eq!(actions.global, strings(&["read", "write"]));
    cleanup(&pool, &[&kind], &[]).await;
}

/// A client authz recorded as deleted is refused the operator write too, and gets nothing.
#[tokio::test]
async fn an_operator_global_role_refuses_a_deleted_client() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_clients(&pool).await;
    let gone = fixed_client("operator-gone");
    let (_ctx, svc) = wired_with_clients(&pool, Some(&[]), Some(&[])).await;
    let kind = unique_kind(&pool, "oppurged").await;
    declare(&svc, &kind, &["read"]).await;
    plant_client_tombstone(&svc, &pool, &gone).await;
    match svc.set_client_global_role_unchecked(&kind, &gone, CREATOR_ROLE).await {
        Err(OperatorGrantError::Refused(e)) => {
            assert_eq!((e.status, e.msg.as_str()), (Status::Conflict, CLIENT_DELETED))
        }
        other => panic!("expected Refused CLIENT_DELETED, got {other:?}"),
    }
    assert_eq!(principal_rows(&pool, &kind, "client", &gone).await, 0);
    cleanup(&pool, &[&kind], &[]).await;
    clear_fixed_clients(&pool).await;
}

/// A client grant arriving while a sweep that swept its client is open waits on the client
/// lock, then finds the tombstone: Conflict and no row.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_grant_behind_an_open_sweep_is_client_deleted() {
    let Some(pool) = test_pool().await else { return };
    let _serial = HOLDER_LOCK.lock().await;
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_clients(&pool).await;
    let id = fixed_client("behind");
    let (_ctx, svc) = wired_with_clients(&pool, Some(&[]), Some(&[&id])).await;
    let kind = unique_kind(&pool, "cbehind").await;
    declare(&svc, &kind, &["read"]).await;
    plant_client_tombstone(&svc, &pool, &id).await;

    let mut sweep_tx = pool.begin().await.unwrap();
    let holder = backend_pid(&mut sweep_tx).await;
    svc.sweep_purged(&mut sweep_tx, Duration::MAX).await.unwrap();
    let racer = tokio::spawn({
        let (svc, kind, id) = (svc.clone(), kind.clone(), id.clone());
        async move { client_grant(&svc, &kind, "r", &id).await }
    });
    let waiting = blocked_query(&pool, holder).await;
    assert!(
        waiting.as_deref().is_some_and(|q| q.contains("pg_advisory_xact_lock")),
        "the grant must wait on the client lock the open sweep holds, saw {waiting:?}"
    );
    sweep_tx.commit().await.unwrap();

    expect_err(racer.await.unwrap(), Status::Conflict, CLIENT_DELETED);
    assert_eq!(client_grant_of(&pool, &kind, "r", &id).await, None);
    assert_eq!(client_tombstone(&pool, &id).await, Some(true));
    cleanup(&pool, &[&kind], &[]).await;
    clear_fixed_clients(&pool).await;
}

/// Planting deletes nothing, and a redelivered `client.deleted`, before or after the sweep,
/// changes nothing, `swept_at` included.
#[tokio::test]
async fn a_redelivered_client_tombstone_changes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_clients(&pool).await;
    let id = fixed_client("plant");
    let (_ctx, svc) = wired_with_clients(&pool, Some(&[]), Some(&[&id])).await;
    let kind = unique_kind(&pool, "cplant").await;
    declare(&svc, &kind, &["read"]).await;
    client_grant(&svc, &kind, "r", &id).await.unwrap();
    svc.set_global_role(&kind, &client(&id), CREATOR_ROLE).await.unwrap();

    plant_client_tombstone(&svc, &pool, &id).await;
    plant_client_tombstone(&svc, &pool, &id).await;
    assert_eq!(client_tombstone(&pool, &id).await, Some(false));
    assert_eq!(
        principal_rows(&pool, &kind, "client", &id).await,
        2,
        "planting deletes nothing"
    );

    sweep(&svc, &pool).await;
    assert_eq!(client_tombstone(&pool, &id).await, Some(true));
    plant_client_tombstone(&svc, &pool, &id).await;
    assert_eq!(
        client_tombstone(&pool, &id).await,
        Some(true),
        "a redelivery must not reset swept_at"
    );
    cleanup(&pool, &[&kind], &[]).await;
    clear_fixed_clients(&pool).await;
}

/// A tombstoned, unswept client's grants and global role answer no holder listing, the operator
/// pages included, while its rows stay until the sweep.
#[tokio::test]
async fn holder_listings_leave_out_a_deleted_client() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_clients(&pool).await;
    let (gone, kept) = (fixed_client("hidden-gone"), fixed_client("hidden-kept"));
    let (_ctx, svc) = wired_with_clients(&pool, Some(&[]), Some(&[&gone, &kept])).await;
    let kind = unique_kind(&pool, "chidden").await;
    declare(&svc, &kind, &["read"]).await;
    for id in [&gone, &kept] {
        client_grant(&svc, &kind, "r", id).await.unwrap();
        svc.set_global_role(&kind, &client(id), CREATOR_ROLE).await.unwrap();
    }
    plant_client_tombstone(&svc, &pool, &gone).await;

    let holders = svc.holders(kind.clone(), "r".into(), None, 10).await.unwrap();
    assert_eq!(holders.holders, vec![holder(client(&kept), CREATOR_ROLE, false)]);
    let of_kind = svc.holders_of_kind(kind.clone(), None, 10).await.unwrap();
    assert_eq!(
        of_kind.holders,
        vec![
            holder(client(&kept), CREATOR_ROLE, true),
            holder(client(&kept), CREATOR_ROLE, false)
        ]
    );
    let global = svc.global_holders_page(&kind, None, 10).await.unwrap();
    assert_eq!(global.holders, vec![holder(client(&kept), CREATOR_ROLE, true)]);
    let grants = svc.grants_page(&kind, None, None, None, 10).await.unwrap();
    assert_eq!(
        grants.grants.into_iter().map(|g| g.principal).collect::<Vec<_>>(),
        vec![client(&kept)]
    );
    assert_eq!(
        principal_rows(&pool, &kind, "client", &gone).await,
        2,
        "the rows stay until the sweep"
    );
    cleanup(&pool, &[&kind], &[]).await;
    clear_fixed_clients(&pool).await;
}

/// The sweep deletes the deleted client's grants and global role, and leaves another client's, a
/// user's and a user row under the deleted client's id; a second fire changes nothing.
#[tokio::test]
async fn the_sweep_deletes_the_clients_rows_and_leaves_the_rest() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_users(&pool).await;
    clear_fixed_clients(&pool).await;
    let (gone, kept) = (fixed_client("sweep-gone"), fixed_client("sweep-kept"));
    let user_id = fixed_user(0x70);
    let (_ctx, svc) = wired_with_clients(&pool, Some(&[&user_id]), Some(&[&gone, &kept])).await;
    let kind = unique_kind(&pool, "csweep").await;
    declare(&svc, &kind, &["read"]).await;
    for id in [&gone, &kept] {
        client_grant(&svc, &kind, "r1", id).await.unwrap();
        client_grant(&svc, &kind, "r2", id).await.unwrap();
        svc.set_global_role(&kind, &client(id), CREATOR_ROLE).await.unwrap();
    }
    grant(&svc, &kind, "r1", &user_id, CREATOR_ROLE).await.unwrap();
    svc.set_global_role(&kind, &user(&user_id), CREATOR_ROLE).await.unwrap();
    sqlx::query(
        "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
         VALUES ($1, 'r1', 'user', $2, $3)",
    )
    .bind(&kind)
    .bind(&gone)
    .bind(CREATOR_ROLE)
    .execute(&pool)
    .await
    .unwrap();

    plant_client_tombstone(&svc, &pool, &gone).await;
    sweep(&svc, &pool).await;
    assert_eq!(principal_rows(&pool, &kind, "client", &gone).await, 0);
    assert_eq!(client_tombstone(&pool, &gone).await, Some(true));
    assert_eq!(principal_rows(&pool, &kind, "client", &kept).await, 3);
    assert_eq!(client_tombstone(&pool, &kept).await, None);
    assert_eq!(principal_rows(&pool, &kind, "user", &user_id).await, 2);
    assert_eq!(
        principal_rows(&pool, &kind, "user", &gone).await,
        1,
        "a user row is not a client's"
    );

    sweep(&svc, &pool).await;
    assert_eq!(principal_rows(&pool, &kind, "client", &kept).await, 3);
    assert_eq!(principal_rows(&pool, &kind, "user", &user_id).await, 2);
    assert_eq!(principal_rows(&pool, &kind, "user", &gone).await, 1);
    cleanup(&pool, &[&kind], &[&user_id]).await;
    clear_fixed_clients(&pool).await;
}

/// One fire sweeps the lowest [`projection::CLIENTS_PER_FIRE`] of 65 client tombstones in
/// bytewise order, where `B` sorts before `a` as no linguistic collation sorts them; the
/// next fire sweeps the last.
#[tokio::test]
async fn one_fire_sweeps_at_most_64_clients_in_bytewise_order() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_clients(&pool).await;
    let mut ids: Vec<String> = (0..63).map(|n| fixed_client(&format!("{n:02}"))).collect();
    ids.push(fixed_client("B"));
    ids.push(fixed_client("a"));
    let (_ctx, svc) = wired(&pool, None).await;
    for id in &ids {
        plant_client_tombstone(&svc, &pool, id).await;
    }
    let unswept = || async {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT client_id FROM authz.purged_clients \
              WHERE client_id = ANY($1) AND swept_at IS NULL ORDER BY client_id",
        )
        .bind(&ids)
        .fetch_all(&pool)
        .await
        .unwrap();
        rows
    };

    sweep(&svc, &pool).await;
    assert_eq!(unswept().await, vec![fixed_client("a")]);
    sweep(&svc, &pool).await;
    assert!(unswept().await.is_empty());
    clear_fixed_clients(&pool).await;
}

/// A drop of a resource on which a sweep holds a deleted client's row and has yet to sweep a
/// deleted user's: the sweep takes clients before users, the order the drop locks rows in,
/// so the drop waits on the client's row without holding the user's, and both commit.
#[tokio::test(flavor = "multi_thread")]
async fn a_drop_racing_a_client_and_user_sweep_never_deadlocks() {
    let Some(pool) = test_pool().await else { return };
    let _serial = HOLDER_LOCK.lock().await;
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_users(&pool).await;
    clear_fixed_clients(&pool).await;
    let (bot, user) = (fixed_client("dropsweep"), fixed_user(0x80));
    let (_ctx, svc) = wired_with_clients(&pool, Some(&[&user]), Some(&[&bot])).await;
    let kind = unique_kind(&pool, "cdropsweep").await;
    declare(&svc, &kind, &["read"]).await;
    grant(&svc, &kind, "r", &user, CREATOR_ROLE).await.unwrap();
    client_grant(&svc, &kind, "r", &bot).await.unwrap();
    plant_client_tombstone(&svc, &pool, &bot).await;
    plant_tombstone(&svc, &pool, &user).await;

    // Holding the user's lock parks the sweep after it deleted the client's rows.
    let mut gate = pool.begin().await.unwrap();
    let gate_pid = backend_pid(&mut gate).await;
    svc.store.lock_tx(&mut gate, user_lock_key(&user)).await.unwrap();
    let mut sweep_tx = pool.begin().await.unwrap();
    let sweep_pid = backend_pid(&mut sweep_tx).await;
    let sweeper = tokio::spawn({
        let svc = svc.clone();
        async move {
            svc.sweep_purged(&mut sweep_tx, Duration::MAX).await?;
            sweep_tx.commit().await.map_err(bus::Error::transport)
        }
    });
    let waiting = blocked_query(&pool, gate_pid).await;
    assert!(
        waiting.as_deref().is_some_and(|q| q.contains("pg_advisory_xact_lock")),
        "the sweep must park on the user's lock, saw {waiting:?}"
    );

    let dropper = spawn_drop(&svc, &kind, "r");
    let waiting = blocked_query(&pool, sweep_pid).await;
    assert!(
        waiting.as_deref().is_some_and(|q| q.contains("authz.grants")),
        "the drop must wait on the client's row the sweep holds, saw {waiting:?}"
    );
    gate.rollback().await.unwrap();

    let swept = sweeper.await.unwrap();
    let dropped = dropper.await.unwrap();
    assert!(swept.is_ok(), "the sweep must commit, got {swept:?}");
    assert!(dropped.is_ok(), "the drop must commit, got {dropped:?}");
    assert_eq!(grants_on(&pool, &kind, "r").await, 0);
    assert!(is_dropped(&pool, &kind, "r").await);
    assert_eq!(client_tombstone(&pool, &bot).await, Some(true));
    assert_eq!(tombstone(&pool, &user).await, Some(true));
    cleanup(&pool, &[&kind], &[&user]).await;
    clear_fixed_clients(&pool).await;
}

// The wire path through the generated glue: a child module, so it shares these fixtures.
// ---- the operator page's reads -------------------------------------------------------------

#[tokio::test]
async fn kinds_lists_every_declared_kind_with_its_role_count() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let (a, b) = (unique_kind(&pool, "ka").await, unique_kind(&pool, "kb").await);
    declare(&svc, &a, &["read", "write"]).await;
    declare(&svc, &b, &["read"]).await;
    svc.create_role(&b, "reader", strings(&["read"])).await.unwrap();

    let listed: Vec<KindEntry> = svc
        .kinds()
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == a || e.kind == b)
        .collect();
    let mut expected = Vec::new();
    for (kind, roles) in [(&a, 1), (&b, 2)] {
        let (owner, actions, creator_role, revision) = kind_state(&pool, kind).await.unwrap();
        let row = KindRow {
            owner,
            actions,
            creator_role,
            revision,
        };
        expected.push(KindEntry {
            kind: kind.clone(),
            row,
            roles,
        });
    }
    expected.sort_by(|x, y| x.kind.as_bytes().cmp(y.kind.as_bytes()));
    assert_eq!(listed, expected);
    cleanup(&pool, &[&a, &b], &[]).await;
}

fn role_entry(name: &str, actions: &[&str], full_catalog: bool, revision: i64, holders: i64) -> RoleEntry {
    RoleEntry {
        name: name.to_string(),
        actions: strings(actions),
        full_catalog,
        revision,
        holders,
    }
}

#[tokio::test]
async fn roles_show_what_holders_get_and_count_every_holder_row() {
    let Some(pool) = test_pool().await else { return };
    let (p, q) = (unique_user(&pool).await, unique_user(&pool).await);
    let (_ctx, svc) = wired(&pool, Some(&[&p, &q])).await;
    let kind = unique_kind(&pool, "roles").await;
    declare(&svc, &kind, &["delete", "read", "write"]).await;
    svc.create_role(&kind, "editor", strings(&["read", "write"]))
        .await
        .unwrap();
    svc.create_role(&kind, "writer", strings(&["write"])).await.unwrap();
    svc.set_global_role(&kind, &user(&p), "editor").await.unwrap();
    grant(&svc, &kind, "r1", &p, "editor").await.unwrap();
    grant(&svc, &kind, "r1", &q, "editor").await.unwrap();
    grant(&svc, &kind, "r2", &q, "writer").await.unwrap();
    // The redeclare drops write: a stored role keeps it, the answer does not.
    declare(&svc, &kind, &["delete", "read"]).await;

    let revision = |name: &'static str| {
        let pool = pool.clone();
        let kind = kind.clone();
        async move { role_state(&pool, &kind, name).await.unwrap().2 }
    };
    let mut expected = vec![
        role_entry(CREATOR_ROLE, &["delete", "read"], true, revision(CREATOR_ROLE).await, 0),
        role_entry("editor", &["read"], false, revision("editor").await, 3),
        role_entry("writer", &[], false, revision("writer").await, 1),
    ];
    expected.sort_by(|x, y| x.name.as_bytes().cmp(y.name.as_bytes()));
    assert_eq!(svc.roles_of_kind(&kind).await.unwrap(), expected);
    assert_eq!(
        role_state(&pool, &kind, "editor").await.unwrap().0,
        strings(&["read", "write"])
    );
    cleanup(&pool, &[&kind], &[]).await;
}

#[tokio::test]
async fn global_and_grants_pages_page_filter_and_refuse_a_foreign_cursor() {
    let Some(pool) = test_pool().await else { return };
    let users = sorted(vec![
        unique_user(&pool).await,
        unique_user(&pool).await,
        unique_user(&pool).await,
    ]);
    let ids: Vec<&str> = users.iter().map(String::as_str).collect();
    let (_ctx, svc) = wired(&pool, Some(&ids)).await;
    let kind = unique_kind(&pool, "pages").await;
    declare(&svc, &kind, &["read"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    for p in &ids {
        svc.set_global_role(&kind, &user(p), "reader").await.unwrap();
    }
    // Bytewise: "a|b" < "r1" < "r2".
    let planted = [
        ("r1", ids[0]),
        ("r1", ids[1]),
        ("r2", ids[0]),
        ("r2", ids[2]),
        ("a|b", ids[1]),
    ];
    for (resource, p) in planted {
        grant(&svc, &kind, resource, p, "reader").await.unwrap();
    }
    let entry = |resource: &str, p: &str| GrantEntry {
        resource: resource.into(),
        principal: user(p),
        role: "reader".into(),
    };
    let all = vec![
        entry("a|b", ids[1]),
        entry("r1", ids[0]),
        entry("r1", ids[1]),
        entry("r2", ids[0]),
        entry("r2", ids[2]),
    ];

    let first = svc.global_holders_page(&kind, None, 2).await.unwrap();
    assert_eq!(
        first.holders,
        vec![
            holder(user(ids[0]), "reader", true),
            holder(user(ids[1]), "reader", true)
        ]
    );
    let second = svc.global_holders_page(&kind, first.next.as_deref(), 2).await.unwrap();
    assert_eq!(
        second,
        HoldersPage {
            holders: vec![holder(user(ids[2]), "reader", true)],
            next: None
        }
    );
    let full = svc.global_holders_page(&kind, None, 3).await.unwrap();
    assert_eq!((full.holders.len(), full.next), (3, None));

    let mut paged = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let page = svc.grants_page(&kind, None, None, cursor.as_deref(), 2).await.unwrap();
        paged.extend(page.grants);
        pages += 1;
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!((pages, &paged), (3, &all));
    assert_eq!(
        svc.grants_page(&kind, None, None, None, 5).await.unwrap(),
        GrantsPage {
            grants: all.clone(),
            next: None
        }
    );

    let filtered = |resource: Option<&'static str>, p: Option<&str>| {
        let principal = p.map(user);
        let svc = svc.clone();
        let kind = kind.clone();
        async move {
            svc.grants_page(&kind, resource, principal.as_ref(), None, 10)
                .await
                .unwrap()
                .grants
        }
    };
    assert_eq!(filtered(Some("r1"), None).await, vec![all[1].clone(), all[2].clone()]);
    assert_eq!(filtered(None, Some(ids[0])).await, vec![all[1].clone(), all[3].clone()]);
    assert_eq!(filtered(Some("r2"), Some(ids[2])).await, vec![all[4].clone()]);
    assert_eq!(filtered(Some("a|b"), Some(ids[0])).await, vec![]);
    assert_eq!(
        filtered(None, Some(&ids[1].to_ascii_uppercase())).await,
        vec![all[0].clone(), all[2].clone()]
    );
    expect_err(
        svc.grants_page(&kind, None, Some(&user("not-a-uuid")), None, 1).await,
        Status::Invalid,
        MALFORMED_USER_ID,
    );
    expect_invalid(svc.grants_page(&kind, Some(""), None, None, 1).await);
    expect_invalid(svc.grants_page(&kind, None, None, None, 0).await);
    expect_invalid(svc.global_holders_page(&kind, None, 0).await);

    // Each read takes only its own tag, though the global and holders cursors share a shape.
    let malformed = |r: Result<(), Error>| expect_err(r, Status::Invalid, MALFORMED_CURSOR);
    let holders_cursor = encode_cursor(HOLDERS_CURSOR, &["user", ids[0]]);
    malformed(svc.global_holders_page(&kind, Some(&holders_cursor), 2).await.map(drop));
    malformed(
        svc.grants_page(&kind, None, None, first.next.as_deref(), 2)
            .await
            .map(drop),
    );
    let grants_next = svc.grants_page(&kind, None, None, None, 2).await.unwrap().next.unwrap();
    malformed(svc.global_holders_page(&kind, Some(&grants_next), 2).await.map(drop));
    malformed(
        svc.holders(kind.clone(), "r1".into(), first.next.clone(), 2)
            .await
            .map(drop),
    );
    cleanup(&pool, &[&kind], &[]).await;
}

#[tokio::test]
async fn every_operator_read_of_an_undeclared_kind_is_unknown_kind() {
    let Some(pool) = test_pool().await else { return };
    let p = unique_user(&pool).await;
    let (_ctx, svc) = wired(&pool, Some(&[])).await;
    let kind = unique_kind(&pool, "ou").await;
    let unknown = |r: Result<(), Error>| expect_err(r, Status::NotFound, UNKNOWN_KIND);
    unknown(svc.roles_of_kind(&kind).await.map(drop));
    unknown(svc.global_holders_page(&kind, None, 1).await.map(drop));
    unknown(svc.grants_page(&kind, None, None, None, 1).await.map(drop));
    unknown(svc.explain(&user(&p), &kind, None).await.map(drop));
    unknown(svc.explain(&user(&p), &kind, Some("r")).await.map(drop));
}

#[test]
fn the_operator_cursors_round_trip_and_refuse_a_foreign_tag() {
    let id = "00000000-0000-4000-8000-000000000001";
    assert_eq!(
        decode_global_cursor(&encode_cursor(GLOBAL_CURSOR, &["client", "x|y"])).unwrap(),
        ("client".into(), "x|y".into())
    );
    assert_eq!(
        decode_grants_cursor(&grants_cursor("a|b", "client", "x|y")).unwrap(),
        ("a|b".to_string(), "client".to_string(), "x|y".to_string())
    );
    let malformed = |r: Result<(), Error>| expect_err(r, Status::Invalid, MALFORMED_CURSOR);
    malformed(decode_global_cursor(&encode_cursor(HOLDERS_CURSOR, &["user", id])).map(drop));
    malformed(decode_holders_cursor(&encode_cursor(GLOBAL_CURSOR, &["user", id])).map(drop));
    malformed(decode_grants_cursor(&encode_cursor(HOLDERS_OF_KIND_CURSOR, &["user", "cg", id])).map(drop));
    malformed(decode_grants_cursor(&encode_cursor(GRANTS_CURSOR, &["user", "%%", "r"])).map(drop));
    malformed(decode_grants_cursor(&encode_cursor(GRANTS_CURSOR, &["user", "", "r"])).map(drop));
    malformed(decode_grants_cursor(&encode_cursor(GRANTS_CURSOR, &["user", "eA", ""])).map(drop));
    malformed(decode_grants_cursor(&encode_cursor(GRANTS_CURSOR, &["group", "eA", "r"])).map(drop));
    malformed(decode_grants_cursor(&encode_cursor(GRANTS_CURSOR, &["user", "eA"])).map(drop));
}

/// Every cursor this module mints, at its longest (each field at its cap and holding `|`),
/// stays within [`MAX_CURSOR_BYTES`] and decodes back to its row, so no page's `next` is
/// refused by the next call.
#[test]
fn every_cursor_at_its_longest_fits_the_cap_and_decodes() {
    let resource = format!("a|{}", "r".repeat(MAX_RESOURCE_BYTES - 2));
    let id = format!("x|{}", "y".repeat(MAX_PRINCIPAL_ID_BYTES - 2));
    let role = "e".repeat(MAX_NAME_BYTES);
    let fits = |cursor: &str| assert!(cursor.len() <= MAX_CURSOR_BYTES, "a {}-byte cursor", cursor.len());
    let grants = grants_cursor(&resource, "client", &id);
    fits(&grants);
    assert_eq!(
        decode_grants_cursor(&grants).unwrap(),
        (resource.clone(), "client".to_string(), id.clone())
    );
    let global = encode_cursor(GLOBAL_CURSOR, &["client", &id]);
    fits(&global);
    assert_eq!(
        decode_global_cursor(&global).unwrap(),
        ("client".to_string(), id.clone())
    );
    let holders = encode_cursor(HOLDERS_CURSOR, &["client", &id]);
    fits(&holders);
    assert_eq!(
        decode_holders_cursor(&holders).unwrap(),
        ("client".to_string(), id.clone())
    );
    let of_kind = encode_cursor(HOLDERS_OF_KIND_CURSOR, &["client", "r", &role, &id]);
    fits(&of_kind);
    assert_eq!(
        decode_holders_of_kind_cursor(&of_kind).unwrap(),
        ("client".to_string(), id.clone(), false, role)
    );
    let resources = encode_cursor(RESOURCES_CURSOR, &[&resource]);
    fits(&resources);
    assert_eq!(decode_resources_cursor(&resources).unwrap(), resource);
}

fn held_role(role: &str, actions: &[&str]) -> Option<HeldRole> {
    Some(HeldRole {
        role: role.to_string(),
        actions: strings(actions),
    })
}

/// The explanation of `(principal, resource)`, after checking that its two action lists are
/// exactly `AuthzQuery::actions`' answer.
async fn explained(svc: &Service, kind: &str, principal: Principal, resource: Option<&str>) -> Explanation {
    let explanation = svc.explain(&principal, kind, resource).await.unwrap();
    let answer = svc
        .actions(principal, kind.to_string(), resource.map(str::to_string))
        .await
        .unwrap();
    let half = |h: &Option<HeldRole>| h.as_ref().map(|h| h.actions.clone()).unwrap_or_default();
    let named = Actions {
        global: half(&explanation.global),
        resource: half(&explanation.resource),
    };
    assert_eq!(named, answer, "explain and actions disagree on {resource:?}");
    explanation
}

#[tokio::test]
async fn explain_names_the_role_behind_each_half_of_the_answer() {
    let Some(pool) = test_pool().await else { return };
    let (p, q) = (unique_user(&pool).await, unique_user(&pool).await);
    let (_ctx, svc) = wired(&pool, Some(&[&p, &q])).await;
    let kind = unique_kind(&pool, "explain").await;
    declare(&svc, &kind, &["delete", "read", "write"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    svc.create_role(&kind, "editor", strings(&["read", "write"]))
        .await
        .unwrap();
    svc.set_global_role(&kind, &user(&p), "reader").await.unwrap();
    grant(&svc, &kind, "r1", &p, "editor").await.unwrap();
    svc.grant_creator(kind.clone(), "r2".into(), user(&p)).await.unwrap();
    grant(&svc, &kind, "r1", &q, "reader").await.unwrap();
    plant_client_grant(&pool, &kind, "r1", "svc-a", "editor").await;

    let e = |global, resource| Explanation {
        global,
        resource,
        purged: false,
    };
    let all = ["delete", "read", "write"];
    let fixtures = [
        (user(&p), None, e(held_role("reader", &["read"]), None)),
        (
            user(&p),
            Some("r1"),
            e(held_role("reader", &["read"]), held_role("editor", &["read", "write"])),
        ),
        (
            user(&p),
            Some("r2"),
            e(held_role("reader", &["read"]), held_role(CREATOR_ROLE, &all)),
        ),
        (user(&p), Some("r3"), e(held_role("reader", &["read"]), None)),
        (user(&q), None, e(None, None)),
        (user(&q), Some("r1"), e(None, held_role("reader", &["read"]))),
        (user(&q), Some("r2"), e(None, None)),
        (
            client("svc-a"),
            Some("r1"),
            e(None, held_role("editor", &["read", "write"])),
        ),
    ];
    for (principal, resource, expected) in &fixtures {
        assert_eq!(
            explained(&svc, &kind, principal.clone(), *resource).await,
            *expected,
            "{principal:?} {resource:?}"
        );
    }
    // A redeclare reshapes both answers through the catalog; the role names stay.
    declare(&svc, &kind, &["read", "write"]).await;
    assert_eq!(
        explained(&svc, &kind, user(&p), Some("r2")).await,
        e(
            held_role("reader", &["read"]),
            held_role(CREATOR_ROLE, &["read", "write"])
        )
    );
    declare(&svc, &kind, &["delete"]).await;
    assert_eq!(
        explained(&svc, &kind, user(&p), Some("r1")).await,
        e(held_role("reader", &[]), held_role("editor", &[]))
    );
    expect_err(
        svc.explain(&user("not-a-uuid"), &kind, None).await,
        Status::Invalid,
        MALFORMED_USER_ID,
    );
    cleanup(&pool, &[&kind], &[]).await;
}

/// A deleted user not yet swept still holds rows: the role count and `delete_role` see them,
/// while `actions` answers none of them and the pages leave the user out; the sweep removes them.
#[tokio::test]
async fn a_purge_pending_user_is_answered_flagged_and_counted_until_the_sweep() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    clear_fixed_users(&pool).await;
    let (gone, kept) = (fixed_user(0x70), fixed_user(0x71));
    let (_ctx, svc) = wired(&pool, Some(&[&gone, &kept])).await;
    let kind = unique_kind(&pool, "pending").await;
    declare(&svc, &kind, &["read"]).await;
    svc.create_role(&kind, "reader", strings(&["read"])).await.unwrap();
    for user_id in [&gone, &kept] {
        svc.set_global_role(&kind, &user(user_id), "reader").await.unwrap();
        grant(&svc, &kind, "r1", user_id, "reader").await.unwrap();
    }
    plant_tombstone(&svc, &pool, &gone).await;

    let reader = || held_role("reader", &["read"]);
    let flagged = Explanation {
        global: None,
        resource: None,
        purged: true,
    };
    assert_eq!(explained(&svc, &kind, user(&gone), Some("r1")).await, flagged);
    let alive = Explanation {
        global: reader(),
        resource: reader(),
        purged: false,
    };
    assert_eq!(explained(&svc, &kind, user(&kept), Some("r1")).await, alive);
    let holders = |svc: Arc<Service>, kind: String| async move {
        svc.roles_of_kind(&kind)
            .await
            .unwrap()
            .into_iter()
            .find(|r| r.name == "reader")
            .unwrap()
            .holders
    };
    assert_eq!(holders(svc.clone(), kind.clone()).await, 4);
    expect_err(svc.delete_role(&kind, "reader").await, Status::Conflict, ROLE_IN_USE);
    let globals = svc.global_holders_page(&kind, None, 10).await.unwrap();
    assert_eq!(globals.holders, vec![holder(user(&kept), "reader", true)]);
    let grants = svc.grants_page(&kind, None, None, None, 10).await.unwrap().grants;
    assert_eq!(
        grants,
        vec![GrantEntry {
            resource: "r1".into(),
            principal: user(&kept),
            role: "reader".into()
        }]
    );
    assert!(svc
        .grants_page(&kind, None, Some(&user(&gone)), None, 10)
        .await
        .unwrap()
        .grants
        .is_empty());

    sweep(&svc, &pool).await;
    let swept = Explanation {
        global: None,
        resource: None,
        purged: true,
    };
    assert_eq!(explained(&svc, &kind, user(&gone), Some("r1")).await, swept);
    assert_eq!(holders(svc.clone(), kind.clone()).await, 2);
    cleanup(&pool, &[&kind], &[&gone]).await;
}

#[path = "checked_grant_tests.rs"]
mod checked_grant_tests;
#[path = "grants_of_tests.rs"]
mod grants_of_tests;
#[path = "resource_servers_tests.rs"]
mod resource_servers_tests;
#[path = "role_decl_tests.rs"]
mod role_decl_tests;
#[path = "wire_tests.rs"]
mod wire_tests;
