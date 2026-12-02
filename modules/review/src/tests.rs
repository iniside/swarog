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
use authzapi::{Actions, AuthzQuery, HoldersPage, Principal, PrincipalKind, ResourceAccess, Resources};
use lifecycle::{Context, Module};
use loreapi::{BranchHead, MergedHeads, Revisions, UNKNOWN_BRANCH};
use opsapi::{Error, Identity, Status};
use reviewapi::{
    MergeRequest, Player as _, DEFAULT_PAGE_LIMIT, MAX_CURSOR_BYTES, MAX_DESCRIPTION_BYTES, MAX_LABELS,
    MAX_LABEL_BYTES, MAX_PAGE_LIMIT, MAX_REVIEWERS, MAX_TITLE_BYTES, REVIEWER_REQUESTED, STATE_OPEN,
};
use sqlx::PgPool;
use testdb::test_pool;

use crate::service::{
    cursor_over_cap, decode_cursor, encode_cursor, resolve_limit, MALFORMED_CURSOR, MAX_CURSOR_MICROS, NO_MERGE_REQUEST,
    NO_REPOSITORY, OPEN_EXISTS, UNKNOWN_REVIEWER,
};
use crate::{Review, Service};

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
    assert_eq!(e.msg, cursor_over_cap());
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
}

impl FakeAuthz {
    fn new() -> Self {
        FakeAuthz { mode: Mutex::new(AuthzMode::Up), readers: Mutex::new(Vec::new()), global_readers: Mutex::new(Vec::new()) }
    }

    fn grant_read(&self, player: &str, repository: &str) {
        self.readers.lock().unwrap().push((player.to_string(), repository.to_string()));
    }

    fn grant_global_read(&self, player: &str) {
        self.global_readers.lock().unwrap().push(player.to_string());
    }

    fn set_mode(&self, mode: AuthzMode) {
        *self.mode.lock().unwrap() = mode;
    }
}

#[async_trait]
impl AuthzQuery for FakeAuthz {
    async fn actions(&self, principal: Principal, kind: String, resource: Option<String>) -> Result<Actions, Error> {
        match *self.mode.lock().unwrap() {
            AuthzMode::Up => {}
            AuthzMode::Down => return Err(Error::unavailable("fake authz unreachable")),
            AuthzMode::Undeclared => return Err(Error::not_found("fake authz: unknown kind lore")),
        }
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

    async fn resources_for(&self, _: Principal, _: String, _: String, _: Option<String>, _: u32) -> Result<Resources, Error> {
        unreachable!("review asks for no resource list")
    }

    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("review asks for no holders")
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("review asks for no holders")
    }

    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("review asks for no resource access")
    }

    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("review asks for no audience access")
    }
}

/// Every branch exists with head = its id twice (64 hex) unless named unknown.
struct FakeLore {
    unknown: Mutex<Vec<String>>,
}

fn head_of(branch: &str) -> String {
    branch.repeat(2)
}

#[async_trait]
impl Revisions for FakeLore {
    async fn branch_head(&self, _repository: String, branch: String) -> Result<BranchHead, Error> {
        if self.unknown.lock().unwrap().contains(&branch) {
            return Err(Error::not_found(UNKNOWN_BRANCH));
        }
        Ok(BranchHead { name: format!("branch-{branch}"), head: head_of(&branch) })
    }

    async fn merged_heads(&self, _: String, _: String, _: String, _: Vec<String>) -> Result<MergedHeads, Error> {
        unreachable!("create, list and get never ask for merged heads")
    }
}

struct FakeDirectory {
    players: Mutex<HashMap<String, String>>,
    down: Mutex<bool>,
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
        if *self.down.lock().unwrap() {
            return Err(Error::internal("fake directory down"));
        }
        let players = self.players.lock().unwrap();
        Ok(players.iter().find(|(_, h)| h.eq_ignore_ascii_case(&handle)).map(|(id, h)| Self::summary(id, h)))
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
    let lore = Arc::new(FakeLore { unknown: Mutex::new(Vec::new()) });
    let directory = Arc::new(FakeDirectory { players: Mutex::new(HashMap::new()), down: Mutex::new(false) });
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
/// comments cascade), tombstones, and the events named by those merge requests' ids.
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
    let _ = sqlx::query("DELETE FROM review.purged_repositories WHERE repository = ANY($1)")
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

        let list = f.svc.list(Identity::player(&stranger), repository.clone(), String::new(), String::new(), 0).await;
        assert_err(list, Status::NotFound, NO_REPOSITORY, "list");
        // The same answer as a merge request that does not exist: no oracle.
        let get = f.svc.get(Identity::player(&stranger), mr.id.clone(), String::new(), 0).await;
        assert_err(get, Status::NotFound, NO_MERGE_REQUEST, "get");
        let missing = f.svc.get(Identity::player(&author), ID.to_string(), String::new(), 0).await;
        assert_err(missing, Status::NotFound, NO_MERGE_REQUEST, "get unknown");

        // A global read is enough.
        let page = f.svc.list(Identity::player(&admin), repository.clone(), String::new(), String::new(), 0).await.unwrap();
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
            let listed = f.svc.list(who.clone(), repository.clone(), String::new(), String::new(), 0).await;
            assert_eq!(listed.unwrap_err().status, Status::Unavailable);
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

        // Every reviewer handle is a known player, so only a bound can refuse them.
        let handles: Vec<String> = (0..=MAX_REVIEWERS).map(|i| format!("Rev{i}#{i:04}")).collect();
        let long_handle = "h".repeat(MAX_HANDLE_BYTES + 1);
        for handle in handles.iter().chain([&long_handle]) {
            f.directory.insert(&player(), handle);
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
        assert_err(refused, Status::NotFound, NO_REPOSITORY, "tombstoned");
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
        let first = f.svc.list(who.clone(), repository.clone(), String::new(), String::new(), 2).await.unwrap();
        assert_eq!(first.items, vec![made[2].clone(), made[1].clone()]);
        assert!(!first.next_cursor.is_empty());
        let second = f.svc.list(who.clone(), repository.clone(), String::new(), first.next_cursor, 2).await.unwrap();
        assert_eq!(second.items, vec![made[0].clone()]);
        assert!(second.next_cursor.is_empty());

        sqlx::query("UPDATE review.merge_requests SET state = 'closed' WHERE id = $1::uuid")
            .bind(&made[1].id)
            .execute(&p)
            .await
            .unwrap();
        let open = f.svc.list(who.clone(), repository.clone(), "open".into(), String::new(), 0).await.unwrap();
        assert_eq!(open.items.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), vec![made[2].id.clone(), made[0].id.clone()]);
        let closed = f.svc.list(who.clone(), repository.clone(), "closed".into(), String::new(), 0).await.unwrap();
        assert_eq!(closed.items.len(), 1);
        assert_eq!(closed.items[0].id, made[1].id);
        let merged = f.svc.list(who.clone(), repository.clone(), "merged".into(), String::new(), 0).await.unwrap();
        assert!(merged.items.is_empty());
        let bad = f.svc.list(who.clone(), repository.clone(), "draft".into(), String::new(), 0).await;
        assert_eq!(bad.unwrap_err().status, Status::Invalid);
        let bad = f.svc.list(who, repository.clone(), String::new(), "!!".into(), 0).await;
        assert_eq!(bad.unwrap_err().status, Status::Invalid);
    })
    .await;
}

#[tokio::test]
async fn get_pages_comments_oldest_first() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let author = player();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_read(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &source, &target).await.unwrap();
        // `comment` is a later step; write the rows directly.
        for body in ["one", "two", "three"] {
            sqlx::query(
                "INSERT INTO review.comments (id, merge_request_id, author_id, author_handle, body, file, line, revision) \
                 VALUES (gen_random_uuid(), $1::uuid, $2, 'Ann#0001', $3, '', 0, '')",
            )
            .bind(&mr.id)
            .bind(&author)
            .bind(body)
            .execute(&p)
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
        assert_eq!(second.merge_request, mr);
        // An uppercase spelling of the id is the same request.
        f.svc.get(who.clone(), mr.id.to_uppercase(), String::new(), 0).await.unwrap();
        let long = "a".repeat(reviewapi::MAX_ID_BYTES + 1);
        assert_eq!(f.svc.get(who, long, String::new(), 0).await.unwrap_err().status, Status::Invalid);
    })
    .await;
}
