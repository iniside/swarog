//! review tests. The cursor and limit codecs are pure; the op tests drive the real `Service` against
//! the local Postgres through a real durable plane, over in-memory authz, lore and directory fakes
//! (never another module's impl crate). An unreachable local DB fails them (`testdb::test_pool`
//! panics) unless `TESTDB_ALLOW_SKIP` is on, when they skip.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use accountsapi::{Directory, PlayerSummary, MAX_HANDLE_BYTES};
use async_trait::async_trait;
use authzapi::{Actions, AuthzQuery, HoldersPage, Principal, PrincipalKind, ResourceAccess, Resources, RoleInfo};
use lifecycle::{Context, Module};
use loreapi::{BranchHead, MergedHeads, Revisions, NO_HEAD, UNKNOWN_BRANCH};
use opsapi::{Error, Identity, Status};
use reviewapi::{
    MergeRequest, MergeRequestPage, Player as _, ReviewComment, Reviewer, StateCounts, ViewedFile, ViewedFilePage, DEFAULT_PAGE_LIMIT, MAX_BODY_BYTES, MAX_CURSOR_BYTES,
    MAX_DESCRIPTION_BYTES, MAX_FILE_BYTES, MAX_ID_BYTES, MAX_LABELS, MAX_LABEL_BYTES, MAX_PAGE_LIMIT, MAX_REVIEWERS,
    MAX_TITLE_BYTES, MAX_VIEWED_CURSOR_BYTES, MAX_VIEWED_FILES, REVIEWER_APPROVED, REVIEWER_CHANGES_REQUESTED,
    REVIEWER_REQUESTED, REVISION_LEN, STATE_OPEN,
};
use sqlx::PgPool;
use testdb::test_pool;

use crate::service::{
    cursor_over_cap, decode_cursor, decode_file_cursor, encode_cursor, encode_file_cursor, id_over_cap, resolve_limit,
    MALFORMED_CURSOR, MAX_CURSOR_MICROS, MERGED_IS_FINAL, NOT_AUTHOR, NOT_A_DRAFT, NOT_CLOSED, NOT_OPEN, NO_MERGE_REQUEST, NO_REPOSITORY, NO_THREAD, OPEN_EXISTS,
    REPLY_IS_NOT_A_THREAD, REPOSITORY_PURGING, UNKNOWN_REVIEWER, VIEWED_FULL,
};
use crate::{Review, Service};

#[path = "merge_checks_tests.rs"]
mod merge_checks;
#[path = "mentions_tests.rs"]
mod mentions;
#[path = "purge_tests.rs"]
mod purge;

/// Held by every test that plants a repository or player tombstone, since a sweep drains every
/// pending one. A test that also holds `PASSES` takes it first.
static PURGES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const ID: &str = "0b7a1c6e-3f1d-4b8e-9a2c-5d4e3f2a1b0c";

#[test]
fn cursor_round_trips() {
    let position = (1_764_668_000_123_456_i64, ID.to_string());
    assert_eq!(decode_cursor(&encode_cursor(&position)).unwrap(), Some(position));
    assert_eq!(decode_cursor("").unwrap(), None);
}

#[test]
fn malformed_or_oversized_cursor_is_invalid() {
    for bad in ["!!", "bm9waXBl", "MTIzfG5vdC1hLXV1aWQ"] {
        assert_eq!(decode_cursor(bad).unwrap_err().status, opsapi::Status::Invalid, "{bad}");
    }
    let long = "A".repeat(MAX_CURSOR_BYTES + 1);
    let e = decode_cursor(&long).unwrap_err();
    assert_eq!(e.status, opsapi::Status::Invalid);
    assert_eq!(e.msg, cursor_over_cap(MAX_CURSOR_BYTES));
    // A position Postgres cannot turn into a timestamp is malformed, not an Internal from the store.
    for micros in [-1, i64::MIN, MAX_CURSOR_MICROS + 1, i64::MAX] {
        let e = decode_cursor(&encode_cursor(&(micros, ID.to_string()))).unwrap_err();
        assert_eq!(e.status, opsapi::Status::Invalid, "{micros}");
        assert_eq!(e.msg, MALFORMED_CURSOR, "{micros}");
    }
    for micros in [0, MAX_CURSOR_MICROS] {
        assert!(decode_cursor(&encode_cursor(&(micros, ID.to_string()))).unwrap().is_some(), "{micros}");
    }
}

#[test]
fn limit_defaults_clamps_and_refuses_negative() {
    assert_eq!(resolve_limit(0).unwrap(), DEFAULT_PAGE_LIMIT);
    assert_eq!(resolve_limit(MAX_PAGE_LIMIT + 1).unwrap(), MAX_PAGE_LIMIT);
    assert_eq!(resolve_limit(-1).unwrap_err().status, opsapi::Status::Invalid);
}

// ---- fakes ----

#[derive(Clone, Copy, PartialEq)]
enum AuthzMode {
    Up,
    /// authz cannot be reached.
    Down,
    /// lore has not declared its kind yet: authz answers NotFound.
    Undeclared,
}

/// Holds `read` per (player, repository) or globally per player.
struct FakeAuthz {
    mode: Mutex<AuthzMode>,
    readers: Mutex<Vec<(String, String)>>,
    global_readers: Mutex<Vec<String>>,
    unreachable_for: Mutex<Vec<String>>,
}

impl FakeAuthz {
    fn new() -> Self {
        FakeAuthz {
            mode: Mutex::new(AuthzMode::Up),
            readers: Mutex::new(Vec::new()),
            global_readers: Mutex::new(Vec::new()),
            unreachable_for: Mutex::new(Vec::new()),
        }
    }

    fn grant_read(&self, player: &str, repository: &str) {
        self.readers.lock().unwrap().push((player.to_string(), repository.to_string()));
    }

    fn grant_global_read(&self, player: &str) {
        self.global_readers.lock().unwrap().push(player.to_string());
    }

    /// Every question about `player` fails Unavailable while others are answered.
    fn unreachable_for(&self, player: &str) {
        self.unreachable_for.lock().unwrap().push(player.to_string());
    }

    fn set_mode(&self, mode: AuthzMode) {
        *self.mode.lock().unwrap() = mode;
    }

    /// The failure the current mode answers `principal` with, if any.
    fn answers(&self, principal: &Principal) -> Result<(), Error> {
        match *self.mode.lock().unwrap() {
            AuthzMode::Up => {}
            AuthzMode::Down => return Err(Error::unavailable("fake authz unreachable")),
            AuthzMode::Undeclared => return Err(Error::not_found("fake authz: unknown kind lore")),
        }
        if self.unreachable_for.lock().unwrap().contains(&principal.id) {
            return Err(Error::unavailable("fake authz unreachable for this player"));
        }
        Ok(())
    }
}

#[async_trait]
impl AuthzQuery for FakeAuthz {
    async fn actions(&self, principal: Principal, kind: String, resource: Option<String>) -> Result<Actions, Error> {
        self.answers(&principal)?;
        assert_eq!(kind, "lore");
        assert_eq!(principal.kind, PrincipalKind::User);
        // A held action other than read must not let the caller in.
        let other = vec!["comment".to_string()];
        let global = if self.global_readers.lock().unwrap().contains(&principal.id) {
            vec!["read".to_string()]
        } else {
            other.clone()
        };
        let resource = resource.expect("review always asks on the repository");
        let held = self.readers.lock().unwrap().iter().any(|(p, r)| *p == principal.id && *r == resource);
        Ok(Actions { global, resource: if held { vec!["read".to_string()] } else { other } })
    }

    /// One resource per page, so a caller that stops before `next` runs out misses some.
    async fn resources_for(&self, principal: Principal, kind: String, action: String, cursor: Option<String>, limit: u32)
        -> Result<Resources, Error> {
        self.answers(&principal)?;
        assert_eq!((kind.as_str(), action.as_str()), ("lore", "read"));
        assert!(limit > 0);
        if self.global_readers.lock().unwrap().contains(&principal.id) {
            return Ok(Resources::All);
        }
        let mut held: Vec<String> =
            self.readers.lock().unwrap().iter().filter(|(p, _)| *p == principal.id).map(|(_, r)| r.clone()).collect();
        held.sort();
        let at: usize = cursor.map(|c| c.parse().expect("the fake's own cursor")).unwrap_or(0);
        let next = (at + 1 < held.len()).then(|| (at + 1).to_string());
        Ok(Resources::Only { resources: held.into_iter().skip(at).take(1).collect(), next })
    }

    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("review asks for no holders")
    }

    async fn roles(&self, _: String) -> Result<Vec<RoleInfo>, Error> {
        unreachable!("review lists no roles")
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("review asks for no holders")
    }

    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        unreachable!("review asks for no global role")
    }

    async fn grants_of(
        &self,
        _: Principal,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<authzapi::GrantsPage, Error> {
        unreachable!("review asks for no grants")
    }

    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("review asks for no resource access")
    }

    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("review asks for no audience access")
    }
}

/// Every branch exists with head = its id twice (64 hex) unless named unknown.
#[derive(Default)]
struct FakeLore {
    unknown: Mutex<Vec<String>>,
    no_head: Mutex<Vec<String>>,
    /// Heads that differ from [`head_of`].
    heads: Mutex<HashMap<String, String>>,
    /// The repositories whose merge checks this fake answers; once one is named, any other is
    /// Unavailable, so a pass in one test only backs off another test's rows.
    repositories: Mutex<Vec<String>>,
    /// The heads every target's history holds.
    merged: Mutex<Vec<String>>,
    /// Every call answers Unavailable.
    unavailable: Mutex<bool>,
    /// What `merged_heads` answers instead of its walk.
    failure: Mutex<Option<fn() -> Error>>,
    /// What `branch_head` answers instead of a head.
    head_failure: Mutex<Option<fn() -> Error>>,
    truncated: Mutex<bool>,
    /// `(head, stop_at, candidates)` of each answered `merged_heads`.
    calls: Mutex<Vec<(String, String, usize)>>,
    /// `(entered, release)` pairs: each `merged_heads` call takes the first, signals `entered` and
    /// waits for `release`.
    gates: Mutex<std::collections::VecDeque<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
}

fn head_of(branch: &str) -> String {
    branch.repeat(2)
}

#[async_trait]
impl Revisions for FakeLore {
    async fn branch_head(&self, repository: String, branch: String) -> Result<BranchHead, Error> {
        let repositories = self.repositories.lock().unwrap().clone();
        if *self.unavailable.lock().unwrap() || !(repositories.is_empty() || repositories.contains(&repository)) {
            return Err(Error::unavailable("fake lore down"));
        }
        if let Some(failure) = *self.head_failure.lock().unwrap() {
            return Err(failure());
        }
        if self.unknown.lock().unwrap().contains(&branch) {
            return Err(Error::not_found(UNKNOWN_BRANCH));
        }
        if self.no_head.lock().unwrap().contains(&branch) {
            return Err(Error::not_found(NO_HEAD));
        }
        let head = self.heads.lock().unwrap().get(&branch).cloned().unwrap_or_else(|| head_of(&branch));
        Ok(BranchHead { name: format!("branch-{branch}"), head })
    }

    async fn merged_heads(&self, repository: String, head: String, stop_at: String, candidates: Vec<String>)
        -> Result<MergedHeads, Error> {
        if !self.repositories.lock().unwrap().contains(&repository) {
            return Err(Error::unavailable("fake lore: another test's repository"));
        }
        self.calls.lock().unwrap().push((head, stop_at, candidates.len()));
        let gate = self.gates.lock().unwrap().pop_front();
        if let Some((entered, release)) = gate {
            entered.notify_one();
            release.notified().await;
        }
        if *self.unavailable.lock().unwrap() {
            return Err(Error::unavailable("fake lore down"));
        }
        if let Some(failure) = *self.failure.lock().unwrap() {
            return Err(failure());
        }
        let merged = self.merged.lock().unwrap();
        Ok(MergedHeads {
            merged: candidates.into_iter().filter(|c| merged.contains(c)).collect(),
            truncated: *self.truncated.lock().unwrap(),
        })
    }
}

struct FakeDirectory {
    players: Mutex<HashMap<String, String>>,
    down: Mutex<bool>,
    handle_lookups_down: Mutex<bool>,
}

impl FakeDirectory {
    fn insert(&self, id: &str, handle: &str) {
        self.players.lock().unwrap().insert(id.to_string(), handle.to_string());
    }

    fn summary(id: &str, handle: &str) -> PlayerSummary {
        PlayerSummary {
            player_id: id.to_string(),
            display_name: handle.to_string(),
            handle: handle.to_string(),
            online_until: String::new(),
        }
    }
}

#[async_trait]
impl Directory for FakeDirectory {
    // Internal, not Unavailable: only the service's own mapping may produce Unavailable.
    async fn players_by_id(&self, ids: Vec<String>) -> Result<Vec<PlayerSummary>, Error> {
        if *self.down.lock().unwrap() {
            return Err(Error::internal("fake directory down"));
        }
        let players = self.players.lock().unwrap();
        Ok(ids.iter().filter_map(|id| players.get(id).map(|h| Self::summary(id, h))).collect())
    }

    async fn find_by_handle(&self, handle: String) -> Result<Option<PlayerSummary>, Error> {
        if *self.down.lock().unwrap() || *self.handle_lookups_down.lock().unwrap() {
            return Err(Error::internal("fake directory down"));
        }
        // Folds case one character at a time, as Postgres `lower` does under a libc collation, so a
        // final sigma folds to σ where `str::to_lowercase` gives ς: two handles review keeps apart
        // can name one player.
        let fold = |s: &str| s.chars().flat_map(char::to_lowercase).collect::<String>();
        let players = self.players.lock().unwrap();
        Ok(players.iter().find(|(_, h)| fold(h) == fold(&handle)).map(|(id, h)| Self::summary(id, h)))
    }
}

// ---- harness ----

async fn ensure_schema(pool: &PgPool) {
    asyncevents::Plane::new(pool.clone(), testdb::dsn()).unwrap().migrate().await.unwrap();
    let ctx = Context::with_db(pool.clone());
    let module = Review::new();
    module.register(&ctx).unwrap();
    module.migrate(&ctx).await.unwrap();
}

#[derive(Clone)]
struct Fixture {
    svc: Arc<Service>,
    authz: Arc<FakeAuthz>,
    lore: Arc<FakeLore>,
    directory: Arc<FakeDirectory>,
}

fn fixture_over(pool: &PgPool, ctx: &Context) -> Fixture {
    let authz = Arc::new(FakeAuthz::new());
    let lore = Arc::new(FakeLore::default());
    let directory = Arc::new(FakeDirectory {
        players: Mutex::new(HashMap::new()),
        down: Mutex::new(false),
        handle_lookups_down: Mutex::new(false),
    });
    let svc = Arc::new(Service::new(pool.clone(), ctx.bus().clone()));
    svc.query.set(authz.clone()).ok().expect("authz set once");
    svc.revisions.set(lore.clone()).ok().expect("lore set once");
    svc.directory.set(directory.clone()).ok().expect("directory set once");
    Fixture { svc, authz, lore, directory }
}

/// A real durable plane over the live pool; the context must outlive the test body.
async fn wired(pool: &PgPool) -> (Context, Fixture) {
    ensure_schema(pool).await;
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let fixture = fixture_over(pool, &ctx);
    (ctx, fixture)
}

/// Every durable append fails, to prove the insert and its event share one transaction.
async fn wired_with_failing_bus(pool: &PgPool) -> (Context, Fixture) {
    ensure_schema(pool).await;
    let ctx = Context::with_db_and_transport(pool.clone(), asyncevents::testing::failing_transport());
    let fixture = fixture_over(pool, &ctx);
    (ctx, fixture)
}

static SUFFIX: AtomicU64 = AtomicU64::new(0);

fn unique() -> u64 {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64;
    nanos.wrapping_add(SUFFIX.fetch_add(1, Ordering::SeqCst))
}

/// A canonical uuid player id.
fn player() -> String {
    format!("7e000000-0000-4000-8000-{:012x}", unique() & 0xFFFF_FFFF_FFFF)
}

/// A Lore repository or branch id: 32 lowercase hex.
fn lore_id() -> String {
    format!("{:016x}{:016x}", unique(), unique())
}

/// Deletes every row and event the tests wrote for `repositories`: merge requests (reviewers and
/// comments cascade), merge checks, tombstones, and the events named by those merge requests' ids.
async fn cleanup(pool: &PgPool, repositories: &[String]) {
    let _ = sqlx::query(
        "DELETE FROM asyncevents.events WHERE payload->>'merge_request_id' IN \
           (SELECT id::text FROM review.merge_requests WHERE repository = ANY($1))",
    )
    .bind(repositories)
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM review.merge_requests WHERE repository = ANY($1)")
        .bind(repositories)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM review.merge_checks WHERE repository = ANY($1)")
        .bind(repositories)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM review.purged_repositories WHERE repository = ANY($1)")
        .bind(repositories)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM review.repository_generations WHERE repository = ANY($1)")
        .bind(repositories)
        .execute(pool)
        .await;
}

/// Runs `body` on its own task, cleans up even when it panicked, then re-raises the panic.
async fn with_cleanup<Fut>(pool: &PgPool, repositories: Vec<String>, body: Fut)
where
    Fut: Future<Output = ()> + Send + 'static,
{
    let outcome = tokio::spawn(body).await;
    cleanup(pool, &repositories).await;
    if let Err(e) = outcome {
        if e.is_panic() {
            std::panic::resume_unwind(e.into_panic());
        }
        panic!("review test task ended without completing: {e}");
    }
}

async fn rows_in(pool: &PgPool, repository: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM review.merge_requests WHERE repository = $1")
        .bind(repository)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn opened_events(pool: &PgPool, repository: &str) -> Vec<serde_json::Value> {
    sqlx::query_scalar("SELECT payload FROM asyncevents.events WHERE topic = 'review.opened' AND payload->>'repository' = $1")
        .bind(repository)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// `create` with no reviewers or labels, a valid title and not a draft.
async fn create_plain(
    f: &Fixture,
    caller: &str,
    repository: &str,
    source: &str,
    target: &str,
) -> Result<MergeRequest, Error> {
    f.svc
        .create(
            Identity::player(caller),
            repository.to_string(),
            source.to_string(),
            target.to_string(),
            "Add the thing".to_string(),
            String::new(),
            0,
            Vec::new(),
            Vec::new(),
        )
        .await
}

fn assert_err(result: Result<impl std::fmt::Debug, Error>, status: Status, msg: &str, what: &str) {
    let e = result.expect_err(what);
    assert_eq!(e.status, status, "{what}: {}", e.msg);
    assert!(e.msg.contains(msg), "{what}: {} does not name {msg}", e.msg);
}

// ---- op tests ----

#[tokio::test]
async fn create_stores_the_request_and_emits_opened_in_one_transaction() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let (author, bob) = (player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&bob, "Bob#0002");
        f.authz.grant_read(&bob, &repository);
        let mr = f
            .svc
            .create(
                Identity::player(&author),
                repository.clone(),
                source.clone(),
                target.clone(),
                "Add the thing".to_string(),
                "Why".to_string(),
                1,
                vec!["ui".to_string()],
                vec!["bob#0002".to_string()],
            )
            .await
            .unwrap();
        assert_eq!(mr.state, STATE_OPEN);
        assert_eq!(mr.draft, 1);
        assert_eq!(mr.source_head, head_of(&source));
        assert_eq!(mr.base_head, head_of(&target));
        assert_eq!(mr.author_id, author);
        assert_eq!(mr.author_handle, "Ann#0001");
        assert_eq!(mr.labels, vec!["ui".to_string()]);

        let view = f.svc.get(Identity::player(&author), mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(view.merge_request, mr);
        assert_eq!(view.reviewers.len(), 1);
        assert_eq!(view.reviewers[0].player_id, bob);
        assert_eq!(view.reviewers[0].handle, "Bob#0002");
        assert_eq!(view.reviewers[0].state, REVIEWER_REQUESTED);
        assert_eq!(view.approvals, 0);
        assert!(view.comments.is_empty() && view.next_cursor.is_empty());

        let events = opened_events(&p, &repository).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["merge_request_id"], mr.id.as_str());
        assert_eq!(events[0]["author_handle"], "Ann#0001");
        assert_eq!(events[0]["reviewer_ids"], serde_json::json!([bob]));
    })
    .await;
}

#[tokio::test]
async fn a_failing_append_leaves_no_merge_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired_with_failing_bus(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let author = player();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let e = create_plain(&f, &author, &repository, &source, &target).await.unwrap_err();
        assert_eq!(e.status, Status::Internal, "{}", e.msg);
        assert_eq!(rows_in(&p, &repository).await, 0, "the insert must roll back with its event");
        assert!(opened_events(&p, &repository).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_repository_the_caller_cannot_read_is_not_found() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let (author, stranger, admin) = (player(), player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.authz.grant_global_read(&admin);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&stranger, "Sam#0003");

        assert_err(create_plain(&f, &stranger, &repository, &source, &target).await, Status::NotFound, NO_REPOSITORY, "create");
        assert_eq!(rows_in(&p, &repository).await, 0);
        let mr = create_plain(&f, &author, &repository, &source, &target).await.unwrap();

        let list = f.svc.list(Identity::player(&stranger), repository.clone(), String::new(), String::new(), String::new(), String::new(), 0).await;
        assert_err(list, Status::NotFound, NO_REPOSITORY, "list");
        // The same answer as a merge request that does not exist: no oracle.
        let get = f.svc.get(Identity::player(&stranger), mr.id.clone(), String::new(), 0).await;
        assert_err(get, Status::NotFound, NO_MERGE_REQUEST, "get");
        let missing = f.svc.get(Identity::player(&author), ID.to_string(), String::new(), 0).await;
        assert_err(missing, Status::NotFound, NO_MERGE_REQUEST, "get unknown");

        // A global read is enough.
        let page = f.svc.list(Identity::player(&admin), repository.clone(), String::new(), String::new(), String::new(), String::new(), 0).await.unwrap();
        assert_eq!(page.items, vec![mr.clone()]);
        f.svc.get(Identity::player(&admin), mr.id.clone(), String::new(), 0).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn authz_down_or_undeclared_is_unavailable() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let author = player();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &source, &target).await.unwrap();
        let other = lore_id();
        for mode in [AuthzMode::Down, AuthzMode::Undeclared] {
            f.authz.set_mode(mode);
            let who = Identity::player(&author);
            let created = create_plain(&f, &author, &repository, &other, &target).await;
            assert_eq!(created.unwrap_err().status, Status::Unavailable);
            let listed = f.svc.list(who.clone(), repository.clone(), String::new(), String::new(), String::new(), String::new(), 0).await;
            assert_eq!(listed.unwrap_err().status, Status::Unavailable);
            let across = f.svc.list(who.clone(), String::new(), String::new(), String::new(), String::new(), String::new(), 0).await;
            assert_eq!(across.unwrap_err().status, Status::Unavailable);
            let got = f.svc.get(who, mr.id.clone(), String::new(), 0).await;
            assert_eq!(got.unwrap_err().status, Status::Unavailable);
        }
        assert_eq!(rows_in(&p, &repository).await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_second_open_request_for_the_same_branches_is_conflict() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let (author, other) = (player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for who in [&author, &other] {
            f.authz.grant_read(who, &repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&other, "Oli#0004");
        create_plain(&f, &author, &repository, &source, &target).await.unwrap();
        // Another author does not make it a different request.
        assert_err(create_plain(&f, &other, &repository, &source, &target).await, Status::Conflict, OPEN_EXISTS, "repeat");
        // The reverse direction is a different request.
        create_plain(&f, &author, &repository, &target, &source).await.unwrap();
        assert_eq!(rows_in(&p, &repository).await, 2);
        assert_eq!(opened_events(&p, &repository).await.len(), 2);
    })
    .await;
}

/// What, the refusal's message, title, description, draft, labels and reviewers of one refused
/// `create`.
type CreateCase = (&'static str, String, String, String, i64, Vec<String>, Vec<String>);

#[tokio::test]
async fn malformed_ids_same_branch_and_bounds_are_invalid() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let author = player();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let same = create_plain(&f, &author, &repository, &source, &source).await;
        assert_err(same, Status::Invalid, "must differ", "source == target");
        for bad in [repository.to_uppercase(), repository[1..].to_string(), String::new()] {
            let refused = create_plain(&f, &author, &bad, &source, &target).await;
            assert_err(refused, Status::Invalid, "repository must be", &format!("repository {bad}"));
            let refused = create_plain(&f, &author, &repository, &bad, &target).await;
            assert_err(refused, Status::Invalid, "source_branch must be", &format!("source {bad}"));
            let refused = create_plain(&f, &author, &repository, &source, &bad).await;
            assert_err(refused, Status::Invalid, "target_branch must be", &format!("target {bad}"));
        }

        // Every reviewer handle is a known reader, so only a bound can refuse them.
        let handles: Vec<String> = (0..=MAX_REVIEWERS).map(|i| format!("Rev{i}#{i:04}")).collect();
        let long_handle = "h".repeat(MAX_HANDLE_BYTES + 1);
        let nul_handle = "a\0b#0001".to_string();
        for handle in handles.iter().chain([&long_handle, &nul_handle]) {
            let reviewer = player();
            f.directory.insert(&reviewer, handle);
            f.authz.grant_global_read(&reviewer);
        }
        let ok_title = "t".to_string();
        let label = |n: usize| (0..n).map(|i| format!("l{i}")).collect::<Vec<_>>();
        let cases: Vec<CreateCase> = vec![
            ("empty title", "title must be".into(), String::new(), String::new(), 0, vec![], vec![]),
            ("long title", "title must be".into(), "t".repeat(MAX_TITLE_BYTES + 1), String::new(), 0, vec![], vec![]),
            (
                "long description",
                "description exceeds".into(),
                ok_title.clone(),
                "d".repeat(MAX_DESCRIPTION_BYTES + 1),
                0,
                vec![],
                vec![],
            ),
            ("draft 2", "draft must be".into(), ok_title.clone(), String::new(), 2, vec![], vec![]),
            ("draft -1", "draft must be".into(), ok_title.clone(), String::new(), -1, vec![], vec![]),
            (
                "too many labels",
                format!("at most {MAX_LABELS} labels"),
                ok_title.clone(),
                String::new(),
                0,
                label(MAX_LABELS + 1),
                vec![],
            ),
            ("empty label", "a label must be".into(), ok_title.clone(), String::new(), 0, vec![String::new()], vec![]),
            (
                "long label",
                "a label must be".into(),
                ok_title.clone(),
                String::new(),
                0,
                vec!["l".repeat(MAX_LABEL_BYTES + 1)],
                vec![],
            ),
            (
                "repeated label",
                "a label is repeated".into(),
                ok_title.clone(),
                String::new(),
                0,
                vec!["a".into(), "a".into()],
                vec![],
            ),
            (
                "too many reviewers",
                format!("at most {MAX_REVIEWERS} reviewers"),
                ok_title.clone(),
                String::new(),
                0,
                vec![],
                handles.clone(),
            ),
            (
                "long handle",
                "a reviewer handle exceeds".into(),
                ok_title.clone(),
                String::new(),
                0,
                vec![],
                vec![long_handle.clone()],
            ),
            (
                "NUL handle",
                "a reviewer handle must not contain a NUL byte".into(),
                ok_title.clone(),
                String::new(),
                0,
                vec![],
                vec![nul_handle.clone()],
            ),
        ];
        for (what, msg, title, description, draft, labels, reviewers) in cases {
            let refused = f
                .svc
                .create(
                    Identity::player(&author),
                    repository.clone(),
                    source.clone(),
                    target.clone(),
                    title,
                    description,
                    draft,
                    labels,
                    reviewers,
                )
                .await;
            assert_err(refused, Status::Invalid, &msg, what);
        }
        // The caps themselves are accepted: the longest title, description and labels, the most
        // labels and the most (known) reviewers.
        let cap_labels: Vec<String> = (0..MAX_LABELS).map(|i| format!("{i:l<MAX_LABEL_BYTES$}")).collect();
        let at_cap = f
            .svc
            .create(
                Identity::player(&author),
                repository.clone(),
                source.clone(),
                target.clone(),
                "t".repeat(MAX_TITLE_BYTES),
                "d".repeat(MAX_DESCRIPTION_BYTES),
                0,
                cap_labels.clone(),
                handles[..MAX_REVIEWERS].to_vec(),
            )
            .await
            .unwrap();
        assert_eq!(at_cap.labels, cap_labels);
        let view = f.svc.get(Identity::player(&author), at_cap.id.clone(), String::new(), 0).await.unwrap();
        let named: Vec<String> = view.reviewers.into_iter().map(|r| r.handle).collect();
        assert_eq!(named, handles[..MAX_REVIEWERS].to_vec());
        assert_eq!(rows_in(&p, &repository).await, 1);
    })
    .await;
}

#[tokio::test]
async fn unknown_own_or_repeated_reviewer_is_invalid_and_a_down_directory_unavailable() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let (author, bob) = (player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&bob, "Bob#0002");
        f.authz.grant_read(&bob, &repository);
        let with = |reviewers: Vec<&str>| {
            let f = f.clone();
            let (author, repository, source, target) = (author.clone(), repository.clone(), source.clone(), target.clone());
            let reviewers: Vec<String> = reviewers.into_iter().map(str::to_string).collect();
            async move {
                f.svc
                    .create(
                        Identity::player(&author),
                        repository,
                        source,
                        target,
                        "t".to_string(),
                        String::new(),
                        0,
                        Vec::new(),
                        reviewers,
                    )
                    .await
            }
        };
        assert_err(with(vec!["Nobody#9999"]).await, Status::Invalid, UNKNOWN_REVIEWER, "unknown");
        assert_err(with(vec!["ann#0001"]).await, Status::Invalid, "author", "own");
        assert_err(with(vec!["Bob#0002", "BOB#0002"]).await, Status::Invalid, "twice", "repeated");
        *f.directory.down.lock().unwrap() = true;
        assert_eq!(with(vec!["Bob#0002"]).await.unwrap_err().status, Status::Unavailable);
        assert_eq!(with(vec![]).await.unwrap_err().status, Status::Unavailable, "the author handle lookup");
        assert_eq!(rows_in(&p, &repository).await, 0);
        *f.directory.down.lock().unwrap() = false;
        with(vec!["Bob#0002"]).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_tombstoned_repository_or_unknown_branch_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target, gone) = (lore_id(), lore_id(), lore_id(), lore_id());
    let author = player();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _purges = PURGES.lock().await;
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.lore.unknown.lock().unwrap().push(gone.clone());
        assert_err(create_plain(&f, &author, &repository, &gone, &target).await, Status::NotFound, UNKNOWN_BRANCH, "source");
        assert_err(create_plain(&f, &author, &repository, &source, &gone).await, Status::NotFound, UNKNOWN_BRANCH, "target");

        sqlx::query("INSERT INTO review.purged_repositories (repository) VALUES ($1)")
            .bind(&repository)
            .execute(&p)
            .await
            .unwrap();
        let refused = create_plain(&f, &author, &repository, &source, &target).await;
        assert_err(refused, Status::Unavailable, REPOSITORY_PURGING, "tombstoned");
        assert_eq!(rows_in(&p, &repository).await, 0);
        assert!(opened_events(&p, &repository).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn list_pages_newest_first_and_filters_by_state() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = player();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mut made = Vec::new();
        for _ in 0..3 {
            made.push(create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap());
        }
        let who = Identity::player(&author);
        let first = f.svc.list(who.clone(), repository.clone(), String::new(), String::new(), String::new(), String::new(), 2).await.unwrap();
        assert_eq!(first.items, vec![made[2].clone(), made[1].clone()]);
        assert!(!first.next_cursor.is_empty());
        let second = f.svc.list(who.clone(), repository.clone(), String::new(), String::new(), String::new(), first.next_cursor, 2).await.unwrap();
        assert_eq!(second.items, vec![made[0].clone()]);
        assert!(second.next_cursor.is_empty());

        sqlx::query("UPDATE review.merge_requests SET state = 'closed' WHERE id = $1::uuid")
            .bind(&made[1].id)
            .execute(&p)
            .await
            .unwrap();
        let open = f.svc.list(who.clone(), repository.clone(), "open".into(), String::new(), String::new(), String::new(), 0).await.unwrap();
        assert_eq!(open.items.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), vec![made[2].id.clone(), made[0].id.clone()]);
        let closed = f.svc.list(who.clone(), repository.clone(), "closed".into(), String::new(), String::new(), String::new(), 0).await.unwrap();
        assert_eq!(closed.items.len(), 1);
        assert_eq!(closed.items[0].id, made[1].id);
        let merged = f.svc.list(who.clone(), repository.clone(), "merged".into(), String::new(), String::new(), String::new(), 0).await.unwrap();
        assert!(merged.items.is_empty());
        let bad = f.svc.list(who.clone(), repository.clone(), "draft".into(), String::new(), String::new(), String::new(), 0).await;
        assert_eq!(bad.unwrap_err().status, Status::Invalid);
        let bad = f.svc.list(who, repository.clone(), String::new(), String::new(), String::new(), "!!".into(), 0).await;
        assert_eq!(bad.unwrap_err().status, Status::Invalid);
    })
    .await;
}

/// The arguments of one `list` call; empty strings ask for no filter.
#[derive(Default)]
struct Ask<'a> {
    repository: &'a str,
    state: &'a str,
    author: &'a str,
    reviewer: &'a str,
    cursor: String,
    limit: i64,
}

async fn list_as(f: &Fixture, caller: &str, ask: Ask<'_>) -> Result<MergeRequestPage, Error> {
    f.svc
        .list(
            Identity::player(caller),
            ask.repository.to_string(),
            ask.state.to_string(),
            ask.author.to_string(),
            ask.reviewer.to_string(),
            ask.cursor,
            ask.limit,
        )
        .await
}

fn ids_of(page: &MergeRequestPage) -> Vec<String> {
    page.items.iter().map(|m| m.id.clone()).collect()
}

fn counts(open: i64, merged: i64, closed: i64) -> StateCounts {
    StateCounts { open, merged, closed }
}

#[tokio::test]
async fn the_cross_list_shows_and_counts_only_readable_repositories() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (a, b, c, target) = (lore_id(), lore_id(), lore_id(), lore_id());
    let (author, reader, outsider) = (player(), player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![a.clone(), b.clone(), c.clone()], async move {
        for repository in [&a, &b, &c] {
            f.authz.grant_read(&author, repository);
        }
        f.authz.grant_read(&reader, &a);
        f.authz.grant_read(&reader, &b);
        f.directory.insert(&author, "Ann#0001");
        let in_a = create_with(&f, &author, &a, &target, 0, &[]).await;
        let in_c = create_with(&f, &author, &c, &target, 0, &[]).await;
        let in_b = create_with(&f, &author, &b, &target, 0, &[]).await;
        let closed_in_c = create_with(&f, &author, &c, &target, 0, &[]).await;
        set_state(&p, &closed_in_c.id, "closed").await;

        // The reader's two repositories come one per authz page; c is in neither the rows nor the counts.
        let page = list_as(&f, &reader, Ask::default()).await.unwrap();
        assert_eq!(ids_of(&page), vec![in_b.id.clone(), in_a.id.clone()]);
        assert_eq!(page.counts, counts(2, 0, 0));
        let by_author = list_as(&f, &reader, Ask { author: &author, ..Ask::default() }).await.unwrap();
        assert_eq!(ids_of(&by_author), vec![in_b.id.clone(), in_a.id.clone()]);
        assert_eq!(by_author.counts, counts(2, 0, 0));
        let closed = list_as(&f, &reader, Ask { state: "closed", ..Ask::default() }).await.unwrap();
        assert!(closed.items.is_empty());
        assert_eq!(closed.counts, counts(2, 0, 0));
        assert_err(list_as(&f, &reader, Ask { repository: &c, ..Ask::default() }).await, Status::NotFound, NO_REPOSITORY, "c");

        // A caller who reads no repository gets an empty page and zero counts.
        assert_eq!(list_as(&f, &outsider, Ask::default()).await.unwrap(), MergeRequestPage::default());

        // A global read sees every repository.
        f.authz.grant_global_read(&outsider);
        let all = list_as(&f, &outsider, Ask { author: &author, ..Ask::default() }).await.unwrap();
        assert_eq!(ids_of(&all), vec![closed_in_c.id.clone(), in_b.id.clone(), in_c.id.clone(), in_a.id.clone()]);
        assert_eq!(all.counts, counts(3, 0, 1));
    })
    .await;
}

#[tokio::test]
async fn list_filters_by_author_and_reviewer_and_counts_ignore_only_the_state() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (ann, zed, rex, max) = (player(), player(), player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for (who, handle) in [(&ann, "Ann#0001"), (&rex, "Rex#0002"), (&max, "Max#0003"), (&zed, "Zed#0004")] {
            f.authz.grant_read(who, &repository);
            f.directory.insert(who, handle);
        }
        let mr1 = create_with(&f, &ann, &repository, &target, 0, &["Rex#0002"]).await;
        let mr2 = create_with(&f, &ann, &repository, &target, 0, &[]).await;
        let mr3 = create_with(&f, &zed, &repository, &target, 0, &["Rex#0002", "Max#0003"]).await;
        let mr4 = create_with(&f, &zed, &repository, &target, 0, &["Max#0003"]).await;
        set_state(&p, &mr2.id, "closed").await;
        set_state(&p, &mr4.id, "merged").await;
        // A reviewer who already answered still counts as a reviewer.
        sqlx::query("UPDATE review.reviewers SET state = 'approved' WHERE merge_request_id = $1::uuid AND player_id = $2")
            .bind(&mr1.id)
            .bind(&rex)
            .execute(&p)
            .await
            .unwrap();
        let r = repository.as_str();
        let by_ann = list_as(&f, &ann, Ask { repository: r, author: &ann, ..Ask::default() }).await.unwrap();
        assert_eq!(ids_of(&by_ann), vec![mr2.id.clone(), mr1.id.clone()]);
        assert_eq!(by_ann.counts, counts(1, 0, 1));
        let open_by_ann = list_as(&f, &ann, Ask { repository: r, state: "open", author: &ann, ..Ask::default() }).await.unwrap();
        assert_eq!(ids_of(&open_by_ann), vec![mr1.id.clone()]);
        assert_eq!(open_by_ann.counts, counts(1, 0, 1));
        let for_rex = list_as(&f, &ann, Ask { repository: r, reviewer: &rex, ..Ask::default() }).await.unwrap();
        assert_eq!(ids_of(&for_rex), vec![mr3.id.clone(), mr1.id.clone()]);
        assert_eq!(for_rex.counts, counts(2, 0, 0));
        let merged_for_max = list_as(&f, &ann, Ask { repository: r, state: "merged", reviewer: &max, ..Ask::default() }).await.unwrap();
        assert_eq!(ids_of(&merged_for_max), vec![mr4.id.clone()]);
        assert_eq!(merged_for_max.counts, counts(1, 1, 0));
        let both = list_as(&f, &ann, Ask { repository: r, author: &zed, reviewer: &rex, ..Ask::default() }).await.unwrap();
        assert_eq!(ids_of(&both), vec![mr3.id.clone()]);
        assert_eq!(both.counts, counts(1, 0, 0));
        let everything = list_as(&f, &ann, Ask { repository: r, ..Ask::default() }).await.unwrap();
        assert_eq!(everything.counts, counts(2, 1, 1));
        // Across the repositories the reviewer reads, the same filter.
        let mine = list_as(&f, &rex, Ask { reviewer: &rex, ..Ask::default() }).await.unwrap();
        assert_eq!(ids_of(&mine), vec![mr3.id.clone(), mr1.id.clone()]);
        assert_eq!(mine.counts, counts(2, 0, 0));
        let nobody = list_as(&f, &ann, Ask { repository: r, author: &player(), ..Ask::default() }).await.unwrap();
        assert_eq!(nobody, MergeRequestPage::default());

        let long = "a".repeat(MAX_ID_BYTES + 1);
        let over = list_as(&f, &ann, Ask { repository: r, author: &long, ..Ask::default() }).await;
        assert_err(over, Status::Invalid, &id_over_cap("author_id"), "author over cap");
        let over = list_as(&f, &ann, Ask { repository: r, reviewer: &long, ..Ask::default() }).await;
        assert_err(over, Status::Invalid, &id_over_cap("reviewer_id"), "reviewer over cap");
        let nul = list_as(&f, &ann, Ask { repository: r, reviewer: "a\0b", ..Ask::default() }).await;
        assert_err(nul, Status::Invalid, "NUL", "reviewer with a NUL");
        let at_cap = "a".repeat(MAX_ID_BYTES);
        let at_cap = list_as(&f, &ann, Ask { repository: r, author: &at_cap, ..Ask::default() }).await.unwrap();
        assert!(at_cap.items.is_empty());
    })
    .await;
}

#[tokio::test]
async fn the_cross_list_pages_by_keyset_across_repositories() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (a, b, target) = (lore_id(), lore_id(), lore_id());
    let author = player();
    with_cleanup(&pool, vec![a.clone(), b.clone()], async move {
        f.authz.grant_read(&author, &a);
        f.authz.grant_read(&author, &b);
        f.directory.insert(&author, "Ann#0001");
        let mut made = Vec::new();
        for repository in [&a, &b, &a, &b, &a] {
            made.push(create_with(&f, &author, repository, &target, 0, &[]).await.id);
        }
        let mut seen = Vec::new();
        let mut cursor = String::new();
        let mut pages = 0;
        loop {
            let page = list_as(&f, &author, Ask { cursor, limit: 2, ..Ask::default() }).await.unwrap();
            assert_eq!(page.counts, counts(5, 0, 0));
            seen.extend(ids_of(&page));
            pages += 1;
            if page.next_cursor.is_empty() {
                break;
            }
            cursor = page.next_cursor;
        }
        made.reverse();
        assert_eq!(seen, made);
        assert_eq!(pages, 3);
    })
    .await;
}

#[tokio::test]
async fn get_pages_comments_oldest_first() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let author = player();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &source, &target).await.unwrap();
        for body in ["one", "two", "three"] {
            f.svc
                .comment(Identity::player(&author), mr.id.clone(), body.into(), String::new(), 0, String::new(), String::new(), String::new())
                .await
                .unwrap();
        }
        let who = Identity::player(&author);
        let first = f.svc.get(who.clone(), mr.id.clone(), String::new(), 2).await.unwrap();
        assert_eq!(first.comments.iter().map(|c| c.body.as_str()).collect::<Vec<_>>(), vec!["one", "two"]);
        assert!(!first.next_cursor.is_empty());
        let second = f.svc.get(who.clone(), mr.id.clone(), first.next_cursor, 2).await.unwrap();
        assert_eq!(second.comments.iter().map(|c| c.body.as_str()).collect::<Vec<_>>(), vec!["three"]);
        assert!(second.next_cursor.is_empty());
        assert_eq!(second.merge_request, MergeRequest { comment_count: 3, ..mr.clone() }, "the count is the comments since");
        // An uppercase spelling of the id is the same request.
        f.svc.get(who.clone(), mr.id.to_uppercase(), String::new(), 0).await.unwrap();
        let long = "a".repeat(reviewapi::MAX_ID_BYTES + 1);
        assert_eq!(f.svc.get(who, long, String::new(), 0).await.unwrap_err().status, Status::Invalid);
    })
    .await;
}

// ---- comment, resolve, review, viewed, viewed_files ----

fn rev(c: char) -> String {
    c.to_string().repeat(REVISION_LEN)
}

async fn events_of(pool: &PgPool, topic: &str, merge_request_id: &str) -> Vec<serde_json::Value> {
    sqlx::query_scalar("SELECT payload FROM asyncevents.events WHERE topic = $1 AND payload->>'merge_request_id' = $2")
        .bind(topic)
        .bind(merge_request_id)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn set_state(pool: &PgPool, merge_request_id: &str, state: &str) {
    sqlx::query("UPDATE review.merge_requests SET state = $2 WHERE id = $1::uuid")
        .bind(merge_request_id)
        .bind(state)
        .execute(pool)
        .await
        .unwrap();
}

/// The stored closer id, closer handle and whether `closed_at` is set.
async fn closed_by(pool: &PgPool, merge_request_id: &str) -> (Option<String>, String, bool) {
    sqlx::query_as(
        "SELECT closed_by_id, closed_by_handle, closed_at IS NOT NULL FROM review.merge_requests WHERE id = $1::uuid",
    )
    .bind(merge_request_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn comment_count(pool: &PgPool, merge_request_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM review.comments WHERE merge_request_id = $1::uuid")
        .bind(merge_request_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A comment on the whole merge request.
async fn comment_on(f: &Fixture, caller: &str, merge_request_id: &str, body: &str, thread_root: &str) -> Result<ReviewComment, Error> {
    f.svc
        .comment(
            Identity::player(caller),
            merge_request_id.to_string(),
            body.to_string(),
            String::new(),
            0,
            String::new(),
            String::new(),
            thread_root.to_string(),
        )
        .await
}

async fn mark(f: &Fixture, caller: &str, merge_request_id: &str, file: &str, revision: &str, viewed: i64) -> Result<(), Error> {
    f.svc
        .viewed(Identity::player(caller), merge_request_id.to_string(), file.to_string(), revision.to_string(), viewed)
        .await
}

async fn viewed_page(f: &Fixture, caller: &str, merge_request_id: &str, cursor: &str, limit: i64) -> Result<ViewedFilePage, Error> {
    f.svc
        .viewed_files(Identity::player(caller), merge_request_id.to_string(), cursor.to_string(), limit)
        .await
}

fn files(page: &ViewedFilePage) -> Vec<String> {
    page.items.iter().map(|v| v.file.clone()).collect()
}

#[test]
fn file_cursor_round_trips_and_refuses_a_file_no_mark_can_hold() {
    let longest = "p".repeat(MAX_FILE_BYTES);
    let cursor = encode_file_cursor(&longest);
    assert!(cursor.len() <= MAX_VIEWED_CURSOR_BYTES, "a MAX_FILE_BYTES path's cursor fits its cap");
    assert_eq!(decode_file_cursor(&cursor).unwrap(), Some(longest));
    assert_eq!(decode_file_cursor("").unwrap(), None);

    let over = decode_file_cursor(&"a".repeat(MAX_VIEWED_CURSOR_BYTES + 1)).unwrap_err();
    assert_eq!((over.status, over.msg), (Status::Invalid, cursor_over_cap(MAX_VIEWED_CURSOR_BYTES)));
    let too_long = encode_file_cursor(&"p".repeat(MAX_FILE_BYTES + 1));
    for bad in [too_long, encode_file_cursor("a\0b"), "!!".to_string(), "/w".to_string()] {
        let e = decode_file_cursor(&bad).unwrap_err();
        assert_eq!((e.status, e.msg.as_str()), (Status::Invalid, MALFORMED_CURSOR), "{bad}");
    }
}

#[tokio::test]
async fn comment_stores_a_thread_and_emits_commented() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reader) = (player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.authz.grant_read(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reader, "Rex#0002");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
        let other = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();

        let root = f
            .svc
            .comment(Identity::player(&reader), mr.id.clone(), "Why?".into(), "src/a.rs".into(), 7, "new".into(), rev('c'), String::new())
            .await
            .unwrap();
        assert_eq!((root.author_id.as_str(), root.author_handle.as_str()), (reader.as_str(), "Rex#0002"));
        assert_eq!((root.file.as_str(), root.line, root.revision.clone(), root.resolved), ("src/a.rs", 7, rev('c'), 0));
        assert_eq!(root.thread_root, "");
        // An uppercase spelling of the root names the same comment.
        let reply = comment_on(&f, &author, &mr.id, "Because.", &root.id.to_uppercase()).await.unwrap();
        assert_eq!(reply.thread_root, root.id);
        let view = f.svc.get(Identity::player(&reader), mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(view.comments, vec![root.clone(), reply.clone()]);
        assert_eq!(view.merge_request.comment_count, 2, "the count holds the reply");
        assert_eq!(root.side, "new");
        assert_eq!(reply.side, "");

        let events = events_of(&p, "review.commented", &mr.id).await;
        assert_eq!(events.len(), 2);
        let first = events.iter().find(|e| e["comment_id"] == root.id.as_str()).expect("the root's event");
        assert_eq!(first["repository"], repository.as_str());
        assert_eq!(first["title"], "Add the thing");
        assert_eq!(first["author_id"], author.as_str());
        assert_eq!(first["actor_id"], reader.as_str());
        assert_eq!(first["actor_handle"], "Rex#0002");
        assert_eq!(first["body"], "Why?");
        assert_eq!(first["file"], "src/a.rs");
        assert_eq!(first["line"], 7);
        assert_eq!(first["revision"], rev('c').as_str());
        assert_eq!(first["thread_root"], "");
        assert_eq!(first["side"], "new");
        let second = events.iter().find(|e| e["comment_id"] == reply.id.as_str()).expect("the reply's event");
        assert_eq!(second["thread_root"], root.id.as_str());
        assert_eq!(second["actor_handle"], "Ann#0001");

        let foreign = comment_on(&f, &reader, &other.id, "Elsewhere", "").await.unwrap();
        let listed = f.svc.list(Identity::player(&reader), repository.clone(), String::new(), String::new(), String::new(), String::new(), 0).await.unwrap();
        let counts: Vec<(String, i64)> = listed.items.iter().map(|m| (m.id.clone(), m.comment_count)).collect();
        assert_eq!(counts, vec![(other.id.clone(), 1), (mr.id.clone(), 2)], "each row counts only its own comments");
        let refused = [
            (foreign.id.clone(), NO_THREAD, "another merge request's comment"),
            (reply.id.clone(), REPLY_IS_NOT_A_THREAD, "a reply"),
            (ID.to_string(), NO_THREAD, "no comment"),
            ("not-a-uuid".to_string(), NO_THREAD, "not an id"),
        ];
        for (thread_root, msg, what) in refused {
            assert_err(comment_on(&f, &reader, &mr.id, "re", &thread_root).await, Status::Invalid, msg, what);
        }
        let over = comment_on(&f, &reader, &mr.id, "re", &"a".repeat(reviewapi::MAX_ID_BYTES + 1)).await;
        assert_err(over, Status::Invalid, &id_over_cap("thread_root"), "an over-cap thread root");
        assert_eq!(comment_count(&p, &mr.id).await, 2, "a refused reply writes nothing");
        assert_eq!(events_of(&p, "review.commented", &mr.id).await.len(), 2, "a refused reply emits nothing");
    })
    .await;
}

#[tokio::test]
async fn comment_refuses_bad_input_a_stranger_and_a_closed_or_merged_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, stranger) = (player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&stranger, "Sam#0003");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
        let who = Identity::player(&author);
        let cases: Vec<(String, String, i64, &str, String, &str)> = vec![
            (String::new(), String::new(), 0, "", String::new(), "an empty body"),
            ("b".repeat(MAX_BODY_BYTES + 1), String::new(), 0, "", String::new(), "a body over the cap"),
            ("a\0b".into(), String::new(), 0, "", String::new(), "a NUL in the body"),
            ("x".into(), "f".repeat(MAX_FILE_BYTES + 1), 0, "", String::new(), "a file over the cap"),
            ("x".into(), "a\0b".into(), 0, "", String::new(), "a NUL in the file"),
            ("x".into(), "src/a.rs".into(), -1, "", String::new(), "a negative line"),
            ("x".into(), String::new(), 3, "new", String::new(), "a line without a file"),
            ("x".into(), "src/a.rs".into(), 3, "", String::new(), "a line without a side"),
            ("x".into(), "src/a.rs".into(), 3, "both", String::new(), "a line with an unknown side"),
            ("x".into(), "src/a.rs".into(), 3, "New", String::new(), "a side in another case"),
            ("x".into(), "src/a.rs".into(), 0, "old", String::new(), "a side without a line"),
            ("x".into(), String::new(), 0, "new", String::new(), "a side on a whole-request comment"),
            ("x".into(), String::new(), 0, "", "c".repeat(REVISION_LEN - 1), "a short revision"),
            ("x".into(), String::new(), 0, "", "C".repeat(REVISION_LEN), "an uppercase revision"),
        ];
        for (body, file, line, side, revision, what) in cases {
            let result = f.svc.comment(who.clone(), mr.id.clone(), body, file, line, side.into(), revision, String::new()).await;
            assert_eq!(result.unwrap_err().status, Status::Invalid, "{what}");
        }
        let at_cap = f
            .svc
            .comment(
                who.clone(),
                mr.id.clone(),
                "b".repeat(MAX_BODY_BYTES),
                "f".repeat(MAX_FILE_BYTES),
                1,
                "old".into(),
                rev('d'),
                String::new(),
            )
            .await
            .expect("every field at its cap");
        assert_eq!(at_cap.side, "old");
        let on_new = f
            .svc
            .comment(who.clone(), mr.id.clone(), "x".into(), "src/a.rs".into(), 2, "new".into(), String::new(), String::new())
            .await
            .expect("a line on the new side");
        assert_eq!(on_new.side, "new");
        let stored: Vec<String> =
            sqlx::query_scalar("SELECT side FROM review.comments WHERE merge_request_id = $1::uuid ORDER BY line")
                .bind(&mr.id)
                .fetch_all(&p)
                .await
                .unwrap();
        assert_eq!(stored, ["old", "new"]);
        let mut sides: Vec<String> = events_of(&p, "review.commented", &mr.id)
            .await
            .iter()
            .map(|e| e["side"].as_str().unwrap_or_default().to_string())
            .collect();
        sides.sort();
        assert_eq!(sides, ["new", "old"]);
        assert_eq!(comment_count(&p, &mr.id).await, 2);

        assert_err(comment_on(&f, &stranger, &mr.id, "x", "").await, Status::NotFound, NO_MERGE_REQUEST, "a stranger");
        f.authz.set_mode(AuthzMode::Down);
        assert_eq!(comment_on(&f, &author, &mr.id, "x", "").await.unwrap_err().status, Status::Unavailable);
        let bad_side = f
            .svc
            .comment(who.clone(), mr.id.clone(), "x".into(), "src/a.rs".into(), 3, "both".into(), String::new(), String::new())
            .await;
        assert_eq!(bad_side.unwrap_err().status, Status::Invalid, "the side is checked before the read");
        f.authz.set_mode(AuthzMode::Up);
        for state in ["closed", "merged"] {
            set_state(&p, &mr.id, state).await;
            assert_err(comment_on(&f, &author, &mr.id, "x", "").await, Status::Conflict, NOT_OPEN, state);
        }
        assert_eq!(comment_count(&p, &mr.id).await, 2);
        assert_eq!(events_of(&p, "review.commented", &mr.id).await.len(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_tombstoned_repository_refuses_every_write_on_its_merge_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reviewer) = (player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _purges = PURGES.lock().await;
        f.authz.grant_read(&author, &repository);
        f.authz.grant_read(&reviewer, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reviewer, "Rex#0002");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
        let root = comment_on(&f, &author, &mr.id, "root", "").await.unwrap();
        sqlx::query("INSERT INTO review.purged_repositories (repository) VALUES ($1)")
            .bind(&repository)
            .execute(&p)
            .await
            .unwrap();

        let commented = comment_on(&f, &reviewer, &mr.id, "x", "").await;
        assert_err(commented, Status::NotFound, NO_MERGE_REQUEST, "comment");
        let resolved = f.svc.resolve(Identity::player(&author), mr.id.clone(), root.id.clone()).await;
        assert_err(resolved, Status::NotFound, NO_MERGE_REQUEST, "resolve");
        let reviewed = f.svc.review(Identity::player(&reviewer), mr.id.clone(), "approve".into(), "Fine".into()).await;
        assert_err(reviewed, Status::NotFound, NO_MERGE_REQUEST, "review");
        assert_err(mark(&f, &reviewer, &mr.id, "src/a.rs", &rev('d'), 1).await, Status::NotFound, NO_MERGE_REQUEST, "viewed");
        let readied = f.svc.ready(Identity::player(&author), mr.id.clone()).await;
        assert_err(readied, Status::NotFound, NO_MERGE_REQUEST, "ready");
        let set = f.svc.set_reviewers(Identity::player(&author), mr.id.clone(), vec!["Rex#0002".into()]).await;
        assert_err(set, Status::NotFound, NO_MERGE_REQUEST, "set_reviewers");
        assert_err(f.svc.close(Identity::player(&reviewer), mr.id.clone()).await, Status::NotFound, NO_MERGE_REQUEST, "close");
        set_state(&p, &mr.id, "closed").await;
        assert_err(f.svc.reopen(Identity::player(&reviewer), mr.id.clone()).await, Status::NotFound, NO_MERGE_REQUEST, "reopen");
        set_state(&p, &mr.id, "open").await;
        for topic in ["review.updated", "review.closed", "review.reopened"] {
            assert!(events_of(&p, topic, &mr.id).await.is_empty(), "a refused write emits no {topic}");
        }
        assert_eq!(comment_count(&p, &mr.id).await, 1, "a refused write adds no comment");
        assert_eq!(events_of(&p, "review.commented", &mr.id).await.len(), 1, "a refused comment emits nothing");
        assert!(events_of(&p, "review.reviewed", &mr.id).await.is_empty(), "a refused review emits nothing");
        let view = f.svc.get(Identity::player(&author), mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(view.comments[0].resolved, 0, "a refused resolve leaves the thread open");
        assert!(view.reviewers.is_empty(), "a refused review records no verdict");
        let viewed = viewed_page(&f, &reviewer, &mr.id, "", 0).await.unwrap();
        assert!(viewed.items.is_empty(), "a refused mark records no file");
    })
    .await;
}

/// Waits until `task`'s backend blocks on a lock `blocker` holds; the bound only turns a hang into
/// a failure.
async fn wait_blocked_by<T>(pool: &PgPool, blocker: i32, task: &tokio::task::JoinHandle<T>, what: &str) {
    for _ in 0..3000 {
        assert!(!task.is_finished(), "{what} ended before it waited on the row lock");
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
               WHERE wait_event_type = 'Lock' AND $1 = ANY(pg_blocking_pids(pid)))",
        )
        .bind(blocker)
        .fetch_one(pool)
        .await
        .unwrap();
        if blocked {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("{what} never waited on the row lock");
}

/// The open check reads the state under the row lock: a close committed while the write waits on
/// that lock is seen, though the unlocked read before it saw the request open.
#[tokio::test]
async fn a_close_committed_while_a_comment_waits_on_the_row_lock_refuses_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = player();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();

        let mut closing = p.begin().await.unwrap();
        let closer: i32 = sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *closing).await.unwrap();
        sqlx::query("UPDATE review.merge_requests SET state = 'closed' WHERE id = $1::uuid")
            .bind(&mr.id)
            .execute(&mut *closing)
            .await
            .unwrap();

        let commenting = {
            let svc = f.svc.clone();
            let (id, who) = (mr.id.clone(), Identity::player(&author));
            tokio::spawn(async move {
                svc.comment(who, id, "x".into(), String::new(), 0, String::new(), String::new(), String::new()).await
            })
        };
        wait_blocked_by(&p, closer, &commenting, "the comment").await;
        closing.commit().await.unwrap();

        assert_err(commenting.await.unwrap(), Status::Conflict, NOT_OPEN, "closed under the lock");
        assert_eq!(comment_count(&p, &mr.id).await, 0);
        assert!(events_of(&p, "review.commented", &mr.id).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_failing_append_leaves_no_comment_or_review() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, good) = wired(&pool).await;
    let (_bad_ctx, bad) = wired_with_failing_bus(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reviewer) = (player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for f in [&good, &bad] {
            f.authz.grant_read(&author, &repository);
            f.authz.grant_read(&reviewer, &repository);
            f.directory.insert(&author, "Ann#0001");
            f.directory.insert(&reviewer, "Rex#0002");
        }
        let mr = create_plain(&good, &author, &repository, &lore_id(), &target).await.unwrap();
        let commented = comment_on(&bad, &reviewer, &mr.id, "x", "").await;
        assert_eq!(commented.expect_err("the comment's append fails").status, Status::Internal);
        let reviewed = bad.svc.review(Identity::player(&reviewer), mr.id.clone(), "approve".into(), "Fine".into()).await;
        assert_eq!(reviewed.expect_err("the review's append fails").status, Status::Internal);
        assert_eq!(comment_count(&p, &mr.id).await, 0, "the comment rolls back with its event");
        let view = good.svc.get(Identity::player(&author), mr.id.clone(), String::new(), 0).await.unwrap();
        assert!(view.reviewers.is_empty(), "the verdict rolls back with its event");
    })
    .await;
}

#[tokio::test]
async fn resolve_marks_a_thread_and_refuses_a_reply_or_a_foreign_comment() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, stranger) = (player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
        let other = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
        let root = comment_on(&f, &author, &mr.id, "root", "").await.unwrap();
        let reply = comment_on(&f, &author, &mr.id, "reply", &root.id).await.unwrap();
        let foreign = comment_on(&f, &author, &other.id, "foreign", "").await.unwrap();
        let who = Identity::player(&author);
        let resolve = |comment: String| f.svc.resolve(who.clone(), mr.id.clone(), comment);

        resolve(root.id.clone()).await.unwrap();
        resolve(root.id.clone()).await.expect("resolving a resolved thread is Ok");
        let view = f.svc.get(who.clone(), mr.id.clone(), String::new(), 0).await.unwrap();
        let resolved: Vec<i64> = view.comments.iter().map(|c| c.resolved).collect();
        assert_eq!(resolved, vec![1, 0], "only the thread's root carries the flag");

        assert_err(resolve(reply.id.clone()).await, Status::Invalid, REPLY_IS_NOT_A_THREAD, "a reply");
        assert_err(resolve(foreign.id.clone()).await, Status::Invalid, NO_THREAD, "another merge request's comment");
        assert_err(resolve(ID.to_string()).await, Status::Invalid, NO_THREAD, "no comment");
        let over = resolve("a".repeat(reviewapi::MAX_ID_BYTES + 1)).await;
        assert_err(over, Status::Invalid, &id_over_cap("comment_id"), "an over-cap id");
        let foreign_view = f.svc.get(who.clone(), other.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(foreign_view.comments[0].resolved, 0);
        let by_stranger = f.svc.resolve(Identity::player(&stranger), mr.id.clone(), root.id.clone()).await;
        assert_err(by_stranger, Status::NotFound, NO_MERGE_REQUEST, "a stranger");
        for state in ["closed", "merged"] {
            set_state(&p, &mr.id, state).await;
            assert_err(resolve(root.id.clone()).await, Status::Conflict, NOT_OPEN, state);
        }
    })
    .await;
}

#[tokio::test]
async fn review_records_the_verdict_and_emits_reviewed() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, named, walk_in, stranger) = (player(), player(), player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for who in [&author, &named, &walk_in] {
            f.authz.grant_read(who, &repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&named, "Rex#0002");
        f.directory.insert(&walk_in, "Max#0003");
        let mr = f
            .svc
            .create(
                Identity::player(&author),
                repository.clone(),
                lore_id(),
                target.clone(),
                "Add the thing".into(),
                String::new(),
                0,
                Vec::new(),
                vec!["Rex#0002".into()],
            )
            .await
            .unwrap();

        let approved = f.svc.review(Identity::player(&named), mr.id.clone(), "approve".into(), String::new()).await.unwrap();
        assert_eq!((approved.player_id.as_str(), approved.handle.as_str(), approved.state.as_str()), (named.as_str(), "Rex#0002", REVIEWER_APPROVED));
        let changes = f
            .svc
            .review(Identity::player(&walk_in), mr.id.clone(), "request_changes".into(), "Needs tests".into())
            .await
            .unwrap();
        assert_eq!((changes.handle.as_str(), changes.state.as_str()), ("Max#0003", REVIEWER_CHANGES_REQUESTED));

        let view = f.svc.get(Identity::player(&author), mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(view.reviewers, vec![approved.clone(), changes.clone()], "a walk-in joins after the named reviewers");
        assert_eq!(view.approvals, 1);
        assert_eq!(view.comments.len(), 1);
        let stored = &view.comments[0];
        assert_eq!((stored.author_id.as_str(), stored.body.as_str(), stored.thread_root.as_str()), (walk_in.as_str(), "Needs tests", ""));

        assert!(events_of(&p, "review.commented", &mr.id).await.is_empty(), "a review body is no comment event");
        let events = events_of(&p, "review.reviewed", &mr.id).await;
        assert_eq!(events.len(), 2);
        let plain = events.iter().find(|e| e["actor_id"] == named.as_str()).expect("the approval's event");
        assert_eq!((plain["verdict"].as_str(), plain["body"].as_str(), plain["comment_id"].as_str()), (Some("approve"), Some(""), Some("")));
        assert_eq!(plain["actor_handle"], "Rex#0002");
        assert_eq!(plain["author_id"], author.as_str());
        assert_eq!(plain["title"], "Add the thing");
        assert_eq!(plain["repository"], repository.as_str());
        let with_body = events.iter().find(|e| e["actor_id"] == walk_in.as_str()).expect("the request's event");
        assert_eq!(with_body["verdict"], "request_changes");
        assert_eq!(with_body["body"], "Needs tests");
        assert_eq!(with_body["comment_id"], stored.id.as_str());

        let flipped = f.svc.review(Identity::player(&named), mr.id.clone(), "request_changes".into(), String::new()).await.unwrap();
        assert_eq!(flipped.state, REVIEWER_CHANGES_REQUESTED);
        let view = f.svc.get(Identity::player(&author), mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(view.reviewers.iter().map(|r| r.player_id.clone()).collect::<Vec<_>>(), vec![named.clone(), walk_in.clone()]);
        assert_eq!(view.approvals, 0);

        let who = Identity::player(&named);
        let own = f.svc.review(Identity::player(&author), mr.id.clone(), "approve".into(), String::new()).await;
        assert_eq!(own.unwrap_err().status, Status::Invalid, "the author's own review");
        let bad_verdict = f.svc.review(who.clone(), mr.id.clone(), "lgtm".into(), String::new()).await;
        assert_eq!(bad_verdict.unwrap_err().status, Status::Invalid);
        let long = f.svc.review(who.clone(), mr.id.clone(), "approve".into(), "b".repeat(MAX_BODY_BYTES + 1)).await;
        assert_eq!(long.unwrap_err().status, Status::Invalid);
        let nul = f.svc.review(who.clone(), mr.id.clone(), "approve".into(), "a\0b".into()).await;
        assert_eq!(nul.unwrap_err().status, Status::Invalid);
        let by_stranger = f.svc.review(Identity::player(&stranger), mr.id.clone(), "approve".into(), String::new()).await;
        assert_err(by_stranger, Status::NotFound, NO_MERGE_REQUEST, "a stranger");
        for state in ["closed", "merged"] {
            set_state(&p, &mr.id, state).await;
            let late = f.svc.review(who.clone(), mr.id.clone(), "approve".into(), String::new()).await;
            assert_err(late, Status::Conflict, NOT_OPEN, state);
        }
        assert_eq!(events_of(&p, "review.reviewed", &mr.id).await.len(), 3);
    })
    .await;
}

#[tokio::test]
async fn viewed_marks_replaces_and_unmarks_a_file() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, stranger) = (player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
        mark(&f, &author, &mr.id, "src/a.rs", &rev('a'), 1).await.unwrap();
        mark(&f, &author, &mr.id, "src/a.rs", &rev('b'), 1).await.unwrap();
        let page = viewed_page(&f, &author, &mr.id, "", 0).await.unwrap();
        assert_eq!(page.items, vec![ViewedFile { file: "src/a.rs".into(), revision: rev('b') }], "a re-mark replaces the revision");
        mark(&f, &author, &mr.id, "src/a.rs", &rev('c'), 0).await.unwrap();
        assert!(viewed_page(&f, &author, &mr.id, "", 0).await.unwrap().items.is_empty());
        mark(&f, &author, &mr.id, "src/a.rs", &rev('c'), 0).await.expect("removing an absent mark is Ok");

        for viewed in [1, 0] {
            for revision in [String::new(), "a".repeat(REVISION_LEN - 1), "a".repeat(REVISION_LEN + 1), "A".repeat(REVISION_LEN)] {
                let result = mark(&f, &author, &mr.id, "src/a.rs", &revision, viewed).await;
                assert_eq!(result.unwrap_err().status, Status::Invalid, "revision {revision:?} with viewed {viewed}");
            }
        }
        let bad = [
            (String::new(), 1, "an empty file"),
            ("f".repeat(MAX_FILE_BYTES + 1), 1, "a file over the cap"),
            ("a\0b".to_string(), 1, "a NUL in the file"),
            ("src/a.rs".to_string(), 2, "viewed 2"),
            ("src/a.rs".to_string(), -1, "viewed -1"),
        ];
        for (file, viewed, what) in bad {
            assert_eq!(mark(&f, &author, &mr.id, &file, &rev('a'), viewed).await.unwrap_err().status, Status::Invalid, "{what}");
        }
        mark(&f, &author, &mr.id, &"f".repeat(MAX_FILE_BYTES), &rev('a'), 1).await.expect("a file at the cap");
        assert_err(mark(&f, &stranger, &mr.id, "src/a.rs", &rev('a'), 1).await, Status::NotFound, NO_MERGE_REQUEST, "a stranger");
        for state in ["closed", "merged"] {
            set_state(&p, &mr.id, state).await;
            for viewed in [1, 0] {
                let result = mark(&f, &author, &mr.id, "src/b.rs", &rev('a'), viewed).await;
                assert_err(result, Status::Conflict, NOT_OPEN, state);
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_new_mark_past_max_viewed_files_is_conflict() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reader) = (player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.authz.grant_read(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
        sqlx::query(
            "INSERT INTO review.viewed_files (merge_request_id, player_id, file, revision) \
             SELECT $1::uuid, $2, 'f' || lpad(g::text, 5, '0'), $3 FROM generate_series(1, $4) AS g",
        )
        .bind(&mr.id)
        .bind(&author)
        .bind(rev('a'))
        .bind(MAX_VIEWED_FILES as i32)
        .execute(&p)
        .await
        .unwrap();
        assert_err(mark(&f, &author, &mr.id, "zz", &rev('a'), 1).await, Status::Conflict, VIEWED_FULL, "a new mark at the cap");
        mark(&f, &author, &mr.id, "f00001", &rev('b'), 1).await.expect("a re-mark at the cap is not Conflict");
        mark(&f, &reader, &mr.id, "zz", &rev('a'), 1).await.expect("the cap is per player");
        mark(&f, &author, &mr.id, "f00002", &rev('a'), 0).await.unwrap();
        mark(&f, &author, &mr.id, "zz", &rev('a'), 1).await.expect("an unmark frees a place");
    })
    .await;
}

#[tokio::test]
async fn viewed_files_pages_only_the_callers_marks_in_byte_order() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reader, stranger) = (player(), player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.authz.grant_read(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
        let longest = "m".repeat(MAX_FILE_BYTES);
        for file in ["n", "b", longest.as_str(), "a", "B"] {
            mark(&f, &author, &mr.id, file, &rev('a'), 1).await.unwrap();
        }
        mark(&f, &reader, &mr.id, "c", &rev('a'), 1).await.unwrap();

        let first = viewed_page(&f, &author, &mr.id, "", 4).await.unwrap();
        assert_eq!(files(&first), vec!["B".to_string(), "a".into(), "b".into(), longest.clone()]);
        assert_eq!(decode_file_cursor(&first.next_cursor).unwrap(), Some(longest.clone()), "the cursor holds the longest path");
        let second = viewed_page(&f, &author, &mr.id, &first.next_cursor, 4).await.unwrap();
        assert_eq!(files(&second), vec!["n".to_string()]);
        assert!(second.next_cursor.is_empty());
        assert_eq!(files(&viewed_page(&f, &reader, &mr.id, "", 0).await.unwrap()), vec!["c".to_string()]);

        assert_err(viewed_page(&f, &stranger, &mr.id, "", 0).await, Status::NotFound, NO_MERGE_REQUEST, "a stranger");
        assert_err(viewed_page(&f, &author, ID, "", 0).await, Status::NotFound, NO_MERGE_REQUEST, "no merge request");
        let over = viewed_page(&f, &author, &mr.id, &"!".repeat(MAX_VIEWED_CURSOR_BYTES + 1), 0).await;
        assert_err(over, Status::Invalid, &cursor_over_cap(MAX_VIEWED_CURSOR_BYTES), "a cursor one byte over its cap");
        assert_err(viewed_page(&f, &author, &mr.id, "!!", 0).await, Status::Invalid, MALFORMED_CURSOR, "a malformed cursor");
        assert_eq!(viewed_page(&f, &author, &mr.id, "", -1).await.unwrap_err().status, Status::Invalid);
        for state in ["closed", "merged"] {
            set_state(&p, &mr.id, state).await;
            assert_eq!(viewed_page(&f, &author, &mr.id, "", 0).await.unwrap().items.len(), 5, "readable when {state}");
        }
    })
    .await;
}

#[tokio::test]
async fn viewed_files_limit_defaults_and_clamps() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = player();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
        sqlx::query(
            "INSERT INTO review.viewed_files (merge_request_id, player_id, file, revision) \
             SELECT $1::uuid, $2, 'f' || lpad(g::text, 5, '0'), $3 FROM generate_series(1, $4) AS g",
        )
        .bind(&mr.id)
        .bind(&author)
        .bind(rev('a'))
        .bind(MAX_PAGE_LIMIT as i32 + 1)
        .execute(&p)
        .await
        .unwrap();
        let default = viewed_page(&f, &author, &mr.id, "", 0).await.unwrap();
        assert_eq!(default.items.len() as i64, DEFAULT_PAGE_LIMIT);
        assert!(!default.next_cursor.is_empty());
        let clamped = viewed_page(&f, &author, &mr.id, "", MAX_PAGE_LIMIT * 10).await.unwrap();
        assert_eq!(clamped.items.len() as i64, MAX_PAGE_LIMIT);
        let rest = viewed_page(&f, &author, &mr.id, &clamped.next_cursor, 0).await.unwrap();
        assert_eq!(files(&rest), vec![format!("f{:05}", MAX_PAGE_LIMIT + 1)]);
    })
    .await;
}

#[tokio::test]
async fn a_nul_in_a_stored_create_string_is_invalid() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = player();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let cases: [(&str, &str, Vec<String>); 3] = [
            ("a\0b", "", Vec::new()),
            ("title", "a\0b", Vec::new()),
            ("title", "", vec!["a\0b".into()]),
        ];
        for (title, description, labels) in cases {
            let created = f
                .svc
                .create(
                    Identity::player(&author),
                    repository.clone(),
                    lore_id(),
                    target.clone(),
                    title.into(),
                    description.into(),
                    0,
                    labels,
                    Vec::new(),
                )
                .await;
            assert_err(created, Status::Invalid, "NUL", title);
        }
        assert_eq!(rows_in(&p, &repository).await, 0);
    })
    .await;
}

// ---- ready, set_reviewers, close, reopen ----

/// `create` by `author` naming `reviewers`, a draft when `draft` is `1`.
async fn create_with(f: &Fixture, author: &str, repository: &str, target: &str, draft: i64, reviewers: &[&str]) -> MergeRequest {
    f.svc
        .create(
            Identity::player(author),
            repository.to_string(),
            lore_id(),
            target.to_string(),
            "Add the thing".to_string(),
            String::new(),
            draft,
            Vec::new(),
            reviewers.iter().map(|h| h.to_string()).collect(),
        )
        .await
        .unwrap()
}

async fn set_list(f: &Fixture, caller: &str, merge_request_id: &str, handles: &[&str]) -> Result<Vec<Reviewer>, Error> {
    f.svc
        .set_reviewers(Identity::player(caller), merge_request_id.to_string(), handles.iter().map(|h| h.to_string()).collect())
        .await
}

fn ids(reviewers: &[Reviewer]) -> Vec<String> {
    reviewers.iter().map(|r| r.player_id.clone()).collect()
}

fn strings(value: &serde_json::Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn ready_clears_a_draft_and_refuses_a_stranger_a_non_draft_and_a_closed_or_merged_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reader, outsider, named) = (player(), player(), player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.authz.grant_read(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reader, "Rex#0002");
        f.directory.insert(&named, "Max#0003");
        f.authz.grant_read(&named, &repository);
        let mr = create_with(&f, &author, &repository, &target, 1, &["Max#0003"]).await;
        assert_eq!(mr.draft, 1);

        let stranger = f.svc.ready(Identity::player(&reader), mr.id.clone()).await;
        assert_err(stranger, Status::Forbidden, NOT_AUTHOR, "a reader who is not the author");
        let unreadable = f.svc.ready(Identity::player(&outsider), mr.id.clone()).await;
        assert_err(unreadable, Status::NotFound, NO_MERGE_REQUEST, "no read on the repository");
        assert!(events_of(&p, "review.updated", &mr.id).await.is_empty(), "a refused ready emits nothing");

        let ready = f.svc.ready(Identity::player(&author), mr.id.clone()).await.unwrap();
        assert_eq!((ready.draft, ready.state.as_str()), (0, STATE_OPEN));
        let events = events_of(&p, "review.updated", &mr.id).await;
        assert_eq!(events.len(), 1, "ready emits one review.updated");
        assert_eq!(events[0]["change"], "ready");
        assert_eq!(events[0]["draft"], 0);
        assert_eq!(events[0]["actor_handle"], "Ann#0001");
        assert_eq!(strings(&events[0]["reviewer_ids"]), vec![named.clone()]);
        assert!(strings(&events[0]["added_reviewer_ids"]).is_empty());

        let again = f.svc.ready(Identity::player(&author), mr.id.clone()).await;
        assert_err(again, Status::Invalid, NOT_A_DRAFT, "ready on a request that is not a draft");
        assert_eq!(events_of(&p, "review.updated", &mr.id).await.len(), 1, "a refused ready emits nothing");

        let draft = create_with(&f, &author, &repository, &target, 1, &[]).await;
        for state in ["closed", "merged"] {
            set_state(&p, &draft.id, state).await;
            let readied = f.svc.ready(Identity::player(&author), draft.id.clone()).await;
            assert_err(readied, Status::Conflict, NOT_OPEN, state);
            let set = set_list(&f, &author, &draft.id, &["Max#0003"]).await;
            assert_err(set, Status::Conflict, NOT_OPEN, state);
        }
        let view = f.svc.get(Identity::player(&author), draft.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(view.merge_request.draft, 1, "a refused ready keeps the draft");
        assert!(view.reviewers.is_empty(), "a refused set_reviewers names nobody");
        assert!(events_of(&p, "review.updated", &draft.id).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn set_reviewers_replaces_the_list_and_keeps_a_staying_reviewers_state() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex, max, zed) = (player(), player(), player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        for who in [&author, &rex, &max, &zed] {
            f.authz.grant_read(who, &repository);
        }
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&rex, "Rex#0002");
        f.directory.insert(&max, "Max#0003");
        f.directory.insert(&zed, "Zed#0004");
        f.directory.insert(&player(), "a\0b#0005");
        let mr = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;

        let stranger = set_list(&f, &rex, &mr.id, &["Max#0003"]).await;
        assert_err(stranger, Status::Forbidden, NOT_AUTHOR, "a reader who is not the author");
        f.svc.review(Identity::player(&rex), mr.id.clone(), "approve".into(), String::new()).await.unwrap();
        f.svc.review(Identity::player(&max), mr.id.clone(), "request_changes".into(), String::new()).await.unwrap();

        let own = set_list(&f, &author, &mr.id, &["Ann#0001"]).await;
        assert_err(own, Status::Invalid, "author", "the author's own handle");
        let twice = set_list(&f, &author, &mr.id, &["Zed#0004", "Zed#0004"]).await;
        assert_err(twice, Status::Invalid, "named twice", "a handle named twice");
        let unknown = set_list(&f, &author, &mr.id, &["Nobody#9999"]).await;
        assert_err(unknown, Status::Invalid, UNKNOWN_REVIEWER, "an unknown handle");
        let too_many: Vec<String> = (0..=MAX_REVIEWERS).map(|i| format!("Many#{i:04}")).collect();
        let too_many: Vec<&str> = too_many.iter().map(String::as_str).collect();
        let over = set_list(&f, &author, &mr.id, &too_many).await;
        assert_err(over, Status::Invalid, "at most", "more than MAX_REVIEWERS named");
        let nul = set_list(&f, &author, &mr.id, &["a\0b#0005"]).await;
        assert_err(nul, Status::Invalid, "a reviewer handle must not contain a NUL byte", "a NUL in a handle");
        assert!(events_of(&p, "review.updated", &mr.id).await.is_empty(), "a refused list emits nothing");

        // Max walked in by review and stays with their verdict; Rex is left out; Zed is new.
        let set = set_list(&f, &author, &mr.id, &["Max#0003", "Zed#0004"]).await.unwrap();
        let states: Vec<(&str, &str)> = set.iter().map(|r| (r.player_id.as_str(), r.state.as_str())).collect();
        assert_eq!(states, vec![(max.as_str(), REVIEWER_CHANGES_REQUESTED), (zed.as_str(), REVIEWER_REQUESTED)]);
        let view = f.svc.get(Identity::player(&author), mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(view.reviewers, set, "get answers the list set_reviewers answered");
        assert_eq!(view.approvals, 0, "a reviewer left out loses their approval");
        let events = events_of(&p, "review.updated", &mr.id).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["change"], "reviewers");
        assert_eq!(strings(&events[0]["reviewer_ids"]), vec![max.clone(), zed.clone()]);
        assert_eq!(strings(&events[0]["added_reviewer_ids"]), vec![zed.clone()]);

        let same = set_list(&f, &author, &mr.id, &["Zed#0004", "Max#0003"]).await.unwrap();
        assert_eq!(ids(&same), vec![max.clone(), zed.clone()], "the same reviewers change nothing");
        assert_eq!(events_of(&p, "review.updated", &mr.id).await.len(), 1, "an unchanged list emits nothing");

        let cleared = set_list(&f, &author, &mr.id, &[]).await.unwrap();
        assert!(cleared.is_empty(), "[] clears every reviewer");
        let view = f.svc.get(Identity::player(&author), mr.id.clone(), String::new(), 0).await.unwrap();
        assert!(view.reviewers.is_empty(), "the walk-in reviewer is cleared too");
        let events = events_of(&p, "review.updated", &mr.id).await;
        assert_eq!(events.len(), 2);
        assert!(strings(&events[1]["reviewer_ids"]).is_empty());
    })
    .await;
}

#[tokio::test]
async fn close_and_reopen_move_the_state_and_refuse_a_merged_or_duplicate_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let (author, reader, outsider) = (player(), player(), player());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.authz.grant_read(&reader, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reader, "Rex#0002");
        let mr = create_plain(&f, &author, &repository, &source, &target).await.unwrap();

        let unreadable = f.svc.close(Identity::player(&outsider), mr.id.clone()).await;
        assert_err(unreadable, Status::NotFound, NO_MERGE_REQUEST, "no read on the repository");
        let reopen_open = f.svc.reopen(Identity::player(&reader), mr.id.clone()).await;
        assert_err(reopen_open, Status::Conflict, NOT_CLOSED, "reopen of an open request");

        let closed = f.svc.close(Identity::player(&reader), mr.id.clone()).await.unwrap();
        assert_eq!(closed.state, "closed", "anyone with read closes");
        assert_eq!(closed.closed_by_handle, "Rex#0002");
        assert!(!closed.closed_at.is_empty());
        assert_eq!(closed_by(&p, &mr.id).await, (Some(reader.clone()), "Rex#0002".to_string(), true));
        let read = f.svc.get(Identity::player(&author), mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!((read.merge_request.closed_by_handle, read.merge_request.closed_at), ("Rex#0002".to_string(), closed.closed_at.clone()));
        let events = events_of(&p, "review.closed", &mr.id).await;
        assert_eq!(events.len(), 1);
        assert_eq!((events[0]["actor_id"].as_str(), events[0]["actor_handle"].as_str()), (Some(reader.as_str()), Some("Rex#0002")));
        let twice = f.svc.close(Identity::player(&author), mr.id.clone()).await;
        assert_err(twice, Status::Conflict, NOT_OPEN, "close of a closed request");

        let second = create_plain(&f, &author, &repository, &source, &target).await.unwrap();
        let duplicate = f.svc.reopen(Identity::player(&reader), mr.id.clone()).await;
        assert_err(duplicate, Status::Conflict, OPEN_EXISTS, "reopen beside an open request for the same branches");
        assert!(events_of(&p, "review.reopened", &mr.id).await.is_empty(), "a refused reopen emits nothing");
        f.svc.close(Identity::player(&author), second.id.clone()).await.unwrap();

        let reopened = f.svc.reopen(Identity::player(&reader), mr.id.clone()).await.unwrap();
        assert_eq!(reopened.state, STATE_OPEN);
        assert_eq!((reopened.closed_by_handle.as_str(), reopened.closed_at.as_str()), ("", ""), "a reopen clears closed-by");
        assert_eq!(closed_by(&p, &mr.id).await, (None, String::new(), false));
        assert_eq!(events_of(&p, "review.reopened", &mr.id).await.len(), 1);

        set_state(&p, &mr.id, "merged").await;
        *f.lore.unavailable.lock().unwrap() = true;
        let reopen_merged = f.svc.reopen(Identity::player(&author), mr.id.clone()).await;
        assert_err(reopen_merged, Status::Conflict, MERGED_IS_FINAL, "reopen of a merged request, lore down or not");
        let close_merged = f.svc.close(Identity::player(&author), mr.id.clone()).await;
        assert_err(close_merged, Status::Conflict, NOT_OPEN, "close of a merged request");
        assert_eq!(events_of(&p, "review.reopened", &mr.id).await.len(), 1, "a refused reopen emits nothing");
        assert_eq!(events_of(&p, "review.closed", &mr.id).await.len(), 1, "a refused close emits nothing");
    })
    .await;
}

/// `reopen` takes the same row lock as `close` and every other write: a merge committed while the
/// reopen waits on that lock is seen, though the unlocked read before it saw the request closed.
#[tokio::test]
async fn a_merge_committed_while_a_reopen_waits_on_the_row_lock_refuses_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = player();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
        f.svc.close(Identity::player(&author), mr.id.clone()).await.unwrap();

        let mut merging = p.begin().await.unwrap();
        let merger: i32 = sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *merging).await.unwrap();
        sqlx::query("UPDATE review.merge_requests SET state = 'merged' WHERE id = $1::uuid")
            .bind(&mr.id)
            .execute(&mut *merging)
            .await
            .unwrap();

        let reopening = {
            let svc = f.svc.clone();
            let (id, who) = (mr.id.clone(), Identity::player(&author));
            tokio::spawn(async move { svc.reopen(who, id).await })
        };
        wait_blocked_by(&p, merger, &reopening, "the reopen").await;
        merging.commit().await.unwrap();

        assert_err(reopening.await.unwrap(), Status::Conflict, MERGED_IS_FINAL, "merged under the lock");
        assert!(events_of(&p, "review.reopened", &mr.id).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_failing_append_leaves_the_state_the_draft_and_the_reviewers() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, good) = wired(&pool).await;
    let (_bad_ctx, bad) = wired_with_failing_bus(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, rex) = (player(), player());
    with_cleanup(&pool, vec![repository.clone()], async move {
        for f in [&good, &bad] {
            f.authz.grant_read(&author, &repository);
            f.authz.grant_read(&rex, &repository);
            f.directory.insert(&author, "Ann#0001");
            f.directory.insert(&rex, "Rex#0002");
        }
        let mr = create_with(&good, &author, &repository, &target, 1, &[]).await;
        let readied = bad.svc.ready(Identity::player(&author), mr.id.clone()).await;
        assert_eq!(readied.expect_err("the ready's append fails").status, Status::Internal);
        let set = set_list(&bad, &author, &mr.id, &["Rex#0002"]).await;
        assert_eq!(set.expect_err("the set_reviewers' append fails").status, Status::Internal);
        let closed = bad.svc.close(Identity::player(&author), mr.id.clone()).await;
        assert_eq!(closed.expect_err("the close's append fails").status, Status::Internal);
        let view = good.svc.get(Identity::player(&author), mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!((view.merge_request.state.as_str(), view.merge_request.draft), (STATE_OPEN, 1));
        assert!(view.reviewers.is_empty(), "the reviewer list rolls back with its event");

        good.svc.close(Identity::player(&author), mr.id.clone()).await.unwrap();
        let reopened = bad.svc.reopen(Identity::player(&author), mr.id.clone()).await;
        assert_eq!(reopened.expect_err("the reopen's append fails").status, Status::Internal);
        let view = good.svc.get(Identity::player(&author), mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(view.merge_request.state, "closed", "the reopen rolls back with its event");
    })
    .await;
}

#[tokio::test]
async fn stale_table_guard_names_every_added_column() {
    let Some(pool) = test_pool().await else { return };
    let schema: String = sqlx::query_scalar("SELECT 'review_stale_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let run = |sql: String| {
        let pool = pool.clone();
        async move { sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap() }
    };
    crate::refuse_stale_tables(&pool, &schema).await.expect("absent tables pass");
    run(format!("CREATE SCHEMA {schema}")).await;
    let remedy = format!("DROP SCHEMA {schema} CASCADE");
    let tables = [
        ("merge_requests", "merge_requests (id uuid PRIMARY KEY, state text NOT NULL)"),
        ("merge_checks", "merge_checks (id uuid PRIMARY KEY, head text NOT NULL)"),
        ("comments", "comments (id uuid PRIMARY KEY, line bigint NOT NULL)"),
    ];
    let mut checked = 0;
    for (table, ddl) in tables {
        run(format!("CREATE TABLE {schema}.{ddl}")).await;
        for (owner, column) in crate::ADDED_COLUMNS.iter().filter(|(owner, _)| *owner == table) {
            let refused = crate::refuse_stale_tables(&pool, &schema).await.unwrap_err().to_string();
            let missing = format!("{owner} has no {column} column");
            assert!(refused.contains(&missing) && refused.contains(&remedy), "{refused}");
            run(format!("ALTER TABLE {schema}.{owner} ADD COLUMN {column} text")).await;
            checked += 1;
        }
        crate::refuse_stale_tables(&pool, &schema).await.expect("current tables pass");
    }
    assert_eq!(checked, crate::ADDED_COLUMNS.len(), "every added column belongs to one of the three tables");
    run(format!("DROP SCHEMA {schema} CASCADE")).await;
}

/// `migrate` itself refuses an old table: a throwaway database holds a `review.comments` without
/// `side`, so a `migrate` that skipped the guard would reach the DDL and fail some other way.
#[tokio::test]
async fn migrate_refuses_an_old_review_schema() {
    let Some(pool) = test_pool().await else { return };
    let database: String = sqlx::query_scalar("SELECT 'review_stale_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let run = |pool: PgPool, sql: String| async move {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap();
    };
    run(pool.clone(), format!("CREATE DATABASE {database}")).await;
    let options = testdb::dsn().parse::<sqlx::postgres::PgConnectOptions>().unwrap().database(&database);
    let stale = sqlx::postgres::PgPoolOptions::new().max_connections(2).connect_with(options).await.unwrap();
    run(stale.clone(), "CREATE SCHEMA review".into()).await;
    run(stale.clone(), "CREATE TABLE review.comments (id uuid PRIMARY KEY, line bigint NOT NULL)".into()).await;
    let ctx = Context::with_db(stale.clone());
    let module = Review::new();
    module.register(&ctx).unwrap();
    let migrated = module.migrate(&ctx).await;
    stale.close().await;
    run(pool.clone(), format!("DROP DATABASE {database} WITH (FORCE)")).await;
    let refused = migrated.expect_err("an old table refuses to boot").to_string();
    assert!(
        refused.contains("review.comments has no side column") && refused.contains("DROP SCHEMA review CASCADE"),
        "{refused}"
    );
}
