//! review tests. The cursor and limit codecs are pure; the op tests drive the real `Service` against
//! the local Postgres through a real durable plane, over in-memory authz, lorehub and directory fakes
//! (never another module's impl crate). An unreachable local DB fails them (`testdb::test_pool`
//! panics) unless `TESTDB_ALLOW_SKIP` is on, when they skip.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use accountsapi::{AgentParent, Agents, Directory, ReportTokens, UserSummary, MAX_HANDLE_BYTES, REPORT_TOKEN_REFUSED};
use async_trait::async_trait;
use authzapi::{Actions, AuthzQuery, HoldersPage, Principal, PrincipalKind, ResourceAccess, Resources, RoleInfo};
use lifecycle::{Context, Module};
use lorehubapi::{BranchHead, MergedHeads, Revisions, NO_HEAD, UNKNOWN_BRANCH};
use opsapi::{Error, Identity, Status};
use reviewapi::{
    MergeRequest, MergeRequestPage, RepositoryCount, ReviewComment, Reviewer, StateCounts, User as _, ViewedFile,
    ViewedFilePage, DEFAULT_PAGE_LIMIT, MAX_BODY_BYTES, MAX_COUNTED_REPOSITORIES, MAX_CURSOR_BYTES,
    MAX_DESCRIPTION_BYTES, MAX_FILE_BYTES, MAX_ID_BYTES, MAX_LABELS, MAX_LABEL_BYTES, MAX_PAGE_LIMIT, MAX_REVIEWERS,
    MAX_TITLE_BYTES, MAX_VIEWED_CURSOR_BYTES, MAX_VIEWED_FILES, REVIEWER_APPROVED, REVIEWER_CHANGES_REQUESTED,
    REVIEWER_REQUESTED, REVISION_LEN, STATE_OPEN,
};
use sqlx::PgPool;
use testdb::test_pool;

use crate::checks::{
    cursor_over_cap, decode_cursor, decode_file_cursor, encode_cursor, encode_file_cursor, id_over_cap, resolve_limit,
    HEAD_MOVED, MALFORMED_CURSOR, MAX_CURSOR_MICROS, MERGED_IS_FINAL, NOT_AUTHOR, NOT_A_DRAFT, NOT_CLOSED, NOT_OPEN,
    NOT_REVIEWER, NOT_WRITER, NO_MERGE_REQUEST, NO_REPOSITORY, NO_THREAD, OPEN_EXISTS, REPLY_IS_NOT_A_THREAD,
    REPOSITORY_PURGING, UNKNOWN_REVIEWER, VIEWED_FULL,
};
use crate::{Review, Service};

#[path = "activity_tests.rs"]
mod activity;
#[path = "auto_open_tests.rs"]
mod auto_open;
#[path = "comment_tests.rs"]
mod comment;
#[path = "create_tests.rs"]
mod create;
#[path = "edit_tests.rs"]
mod edit;
#[path = "list_tests.rs"]
mod list;
#[path = "list_review_state_tests.rs"]
mod list_review_state;
#[path = "mentions_tests.rs"]
mod mentions;
#[path = "merge_checks_tests.rs"]
mod merge_checks;
#[path = "merge_revisions_tests.rs"]
mod merge_revisions;
#[path = "open_counts_tests.rs"]
mod open_counts;
#[path = "override_tests.rs"]
mod override_review;
#[path = "provenance_tests.rs"]
mod provenance;
#[path = "public_reads_tests.rs"]
mod public_reads;
#[path = "purge_tests.rs"]
mod purge;
#[path = "revision_comments_tests.rs"]
mod revision_comments;
#[path = "rules_tests.rs"]
mod rules;
#[path = "schema_tests.rs"]
mod schema;
#[path = "state_tests.rs"]
mod state;
#[path = "status_limits_tests.rs"]
mod status_limits;
#[path = "statuses_tests.rs"]
mod statuses;
#[path = "timeline_tests.rs"]
mod timeline;
#[path = "viewed_tests.rs"]
mod viewed;
#[path = "webhook_tests.rs"]
mod webhook;
#[path = "write_access_tests.rs"]
mod write_access;

/// Held by every test that plants a repository or user tombstone, since a sweep drains every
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
        assert!(
            decode_cursor(&encode_cursor(&(micros, ID.to_string())))
                .unwrap()
                .is_some(),
            "{micros}"
        );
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
    /// lorehub has not declared its kind yet: authz answers NotFound.
    Undeclared,
    /// `resources_for` answers every page with `next` "0", the cursor of its second page.
    RepeatsCursor,
}

/// Holds `read` per (user, repository) or globally per user.
struct FakeAuthz {
    mode: Mutex<AuthzMode>,
    readers: Mutex<Vec<(String, String)>>,
    global_readers: Mutex<Vec<String>>,
    unreachable_for: Mutex<Vec<String>>,
    resource_pages: Mutex<u32>,
    /// `(user, repository, action)`, `None` for a global grant, beside the read grants.
    actions: Mutex<Vec<(String, Option<String>, String)>>,
    in_flight: AtomicUsize,
    peak_in_flight: AtomicUsize,
    /// The principal of every `actions` call, in call order.
    asked: Mutex<Vec<String>>,
}

impl FakeAuthz {
    fn new() -> Self {
        FakeAuthz {
            mode: Mutex::new(AuthzMode::Up),
            readers: Mutex::new(Vec::new()),
            global_readers: Mutex::new(Vec::new()),
            unreachable_for: Mutex::new(Vec::new()),
            resource_pages: Mutex::new(0),
            actions: Mutex::new(Vec::new()),
            in_flight: AtomicUsize::new(0),
            peak_in_flight: AtomicUsize::new(0),
            asked: Mutex::new(Vec::new()),
        }
    }

    /// The principals `actions` was asked about since the last call, which resets it.
    fn take_asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }

    /// The most `actions` calls in flight at once since the last call, which resets it.
    fn take_peak_in_flight(&self) -> usize {
        self.peak_in_flight.swap(0, Ordering::SeqCst)
    }

    /// `user` holds `action` on `repository`, or globally with `None`.
    fn grant_action(&self, user: &str, repository: Option<&str>, action: &str) {
        self.actions
            .lock()
            .unwrap()
            .push((user.to_string(), repository.map(str::to_string), action.to_string()));
    }

    fn grant_read(&self, user: &str, repository: &str) {
        self.readers
            .lock()
            .unwrap()
            .push((user.to_string(), repository.to_string()));
    }

    /// `user` holds `read` and `write` on `repository`, as lorehub's `developer` does.
    fn grant_write(&self, user: &str, repository: &str) {
        self.grant_read(user, repository);
        self.grant_action(user, Some(repository), lorehubapi::WRITE_ACTION);
    }

    /// `user` holds `read` and `review` on `repository`, as lorehub's `reviewer` does.
    fn grant_review(&self, user: &str, repository: &str) {
        self.grant_read(user, repository);
        self.grant_action(user, Some(repository), lorehubapi::REVIEW_ACTION);
    }

    /// `user` no longer holds `write` on `repository`; its `read` stays.
    fn revoke_write(&self, user: &str, repository: &str) {
        self.revoke_action(user, repository, lorehubapi::WRITE_ACTION);
    }

    /// `user` no longer holds `action` on `repository`.
    fn revoke_action(&self, user: &str, repository: &str, action: &str) {
        self.actions
            .lock()
            .unwrap()
            .retain(|(holder, on, held)| !(holder == user && on.as_deref() == Some(repository) && held == action));
    }

    fn grant_global_read(&self, user: &str) {
        self.global_readers.lock().unwrap().push(user.to_string());
    }

    /// Every question about `user` fails Unavailable while others are answered.
    fn unreachable_for(&self, user: &str) {
        self.unreachable_for.lock().unwrap().push(user.to_string());
    }

    fn set_mode(&self, mode: AuthzMode) {
        *self.mode.lock().unwrap() = mode;
    }

    /// The failure the current mode answers `principal` with, if any.
    fn answers(&self, principal: &Principal) -> Result<(), Error> {
        match *self.mode.lock().unwrap() {
            AuthzMode::Up | AuthzMode::RepeatsCursor => {}
            AuthzMode::Down => return Err(Error::unavailable("fake authz unreachable")),
            AuthzMode::Undeclared => return Err(Error::not_found("fake authz: unknown kind lorehub")),
        }
        if self.unreachable_for.lock().unwrap().contains(&principal.id) {
            return Err(Error::unavailable("fake authz unreachable for this user"));
        }
        Ok(())
    }
}

#[async_trait]
impl AuthzQuery for FakeAuthz {
    async fn actions(&self, principal: Principal, kind: String, resource: Option<String>) -> Result<Actions, Error> {
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak_in_flight.fetch_max(now, Ordering::SeqCst);
        tokio::task::yield_now().await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.asked.lock().unwrap().push(principal.id.clone());
        self.answers(&principal)?;
        assert_eq!(kind, "lorehub");
        assert_eq!(principal.kind, PrincipalKind::User);
        // A held action other than read must not let the caller in.
        let other = vec!["comment".to_string()];
        let mut global = if self.global_readers.lock().unwrap().contains(&principal.id) {
            vec!["read".to_string()]
        } else {
            other.clone()
        };
        let resource = resource.expect("review always asks on the repository");
        let held = self
            .readers
            .lock()
            .unwrap()
            .iter()
            .any(|(p, r)| *p == principal.id && *r == resource);
        let mut on_resource = if held { vec!["read".to_string()] } else { other };
        for (_, on, action) in self
            .actions
            .lock()
            .unwrap()
            .iter()
            .filter(|(user, _, _)| *user == principal.id)
        {
            match on {
                None => global.push(action.clone()),
                Some(r) if *r == resource => on_resource.push(action.clone()),
                Some(_) => {}
            }
        }
        Ok(Actions {
            global,
            resource: on_resource,
        })
    }

    /// One resource per page, so a caller that stops before `next` runs out misses some.
    async fn resources_for(
        &self,
        principal: Principal,
        kind: String,
        action: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<Resources, Error> {
        self.answers(&principal)?;
        assert_eq!((kind.as_str(), action.as_str()), ("lorehub", "read"));
        assert!(limit > 0);
        if *self.mode.lock().unwrap() == AuthzMode::RepeatsCursor {
            let mut pages = self.resource_pages.lock().unwrap();
            *pages += 1;
            assert!(*pages <= 2, "review asked again with a cursor authz already answered");
            return Ok(Resources::Only {
                resources: vec![lore_id()],
                next: Some("0".into()),
            });
        }
        if self.global_readers.lock().unwrap().contains(&principal.id) {
            return Ok(Resources::All);
        }
        let mut held: Vec<String> = self
            .readers
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| *p == principal.id)
            .map(|(_, r)| r.clone())
            .collect();
        held.sort();
        let at: usize = cursor.map(|c| c.parse().expect("the fake's own cursor")).unwrap_or(0);
        let next = (at + 1 < held.len()).then(|| (at + 1).to_string());
        Ok(Resources::Only {
            resources: held.into_iter().skip(at).take(1).collect(),
            next,
        })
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
    /// Exact `(source_head -> merge_revision)` entries returned in `MergedHeads.matches`.
    matches: Mutex<HashMap<String, String>>,
    /// Every call answers Unavailable.
    unavailable: Mutex<bool>,
    /// What `merged_heads` answers instead of its walk.
    failure: Mutex<Option<fn() -> Error>>,
    /// What `branch_head` answers instead of a head.
    head_failure: Mutex<Option<fn() -> Error>>,
    truncated: Mutex<bool>,
    /// Branch names that differ from `branch-{id}`.
    names: Mutex<HashMap<String, String>>,
    /// Each repository's default branch id; a repository not named has none.
    defaults: Mutex<HashMap<String, String>>,
    /// `default_branch` alone answers Unavailable.
    default_down: Mutex<bool>,
    /// The repositories `public_read` answers true for.
    public: Mutex<Vec<String>>,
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
            return Err(Error::unavailable("fake lorehub down"));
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
        let head = self
            .heads
            .lock()
            .unwrap()
            .get(&branch)
            .cloned()
            .unwrap_or_else(|| head_of(&branch));
        let name = self
            .names
            .lock()
            .unwrap()
            .get(&branch)
            .cloned()
            .unwrap_or_else(|| format!("branch-{branch}"));
        Ok(BranchHead { name, head })
    }

    async fn default_branch(&self, repository: String) -> Result<Option<lorehubapi::DefaultBranch>, Error> {
        let repositories = self.repositories.lock().unwrap().clone();
        if *self.unavailable.lock().unwrap() || !(repositories.is_empty() || repositories.contains(&repository)) {
            return Err(Error::unavailable("fake lorehub down"));
        }
        if *self.default_down.lock().unwrap() {
            return Err(Error::unavailable("fake lorehub: default_branch down"));
        }
        let branch = self.defaults.lock().unwrap().get(&repository).cloned();
        Ok(branch.map(|branch| lorehubapi::DefaultBranch {
            name: format!("branch-{branch}"),
            branch,
        }))
    }

    async fn public_read(&self, repository: String) -> Result<bool, Error> {
        if *self.unavailable.lock().unwrap() {
            return Err(Error::unavailable("fake lorehub down"));
        }
        Ok(self.public.lock().unwrap().contains(&repository))
    }

    async fn archive_branch(&self, _: String, _: String, _: String) -> Result<lorehubapi::ArchiveOutcome, Error> {
        Err(Error::unavailable("fake lorehub archives nothing"))
    }

    async fn merged_heads(
        &self,
        repository: String,
        head: String,
        stop_at: String,
        candidates: Vec<String>,
    ) -> Result<MergedHeads, Error> {
        if !self.repositories.lock().unwrap().contains(&repository) {
            return Err(Error::unavailable("fake lorehub: another test's repository"));
        }
        self.calls.lock().unwrap().push((head, stop_at, candidates.len()));
        let gate = self.gates.lock().unwrap().pop_front();
        if let Some((entered, release)) = gate {
            entered.notify_one();
            release.notified().await;
        }
        if *self.unavailable.lock().unwrap() {
            return Err(Error::unavailable("fake lorehub down"));
        }
        if let Some(failure) = *self.failure.lock().unwrap() {
            return Err(failure());
        }
        let merged = self.merged.lock().unwrap();
        let merged_list: Vec<String> = candidates.into_iter().filter(|c| merged.contains(c)).collect();
        let match_map = self.matches.lock().unwrap();
        let matches = merged_list
            .iter()
            .filter_map(|h| {
                match_map.get(h).map(|mr| lorehubapi::MergedMatch {
                    source_head: h.clone(),
                    merge_revision: mr.clone(),
                })
            })
            .collect();
        Ok(MergedHeads {
            merged: merged_list,
            matches,
            truncated: *self.truncated.lock().unwrap(),
        })
    }
}

struct FakeDirectory {
    users: Mutex<HashMap<String, String>>,
    down: Mutex<bool>,
    handle_lookups_down: Mutex<bool>,
}

impl FakeDirectory {
    fn insert(&self, id: &str, handle: &str) {
        self.users.lock().unwrap().insert(id.to_string(), handle.to_string());
    }

    fn summary(id: &str, handle: &str) -> UserSummary {
        UserSummary {
            user_id: id.to_string(),
            display_name: handle.to_string(),
            handle: handle.to_string(),
            ..UserSummary::default()
        }
    }
}

#[async_trait]
impl Directory for FakeDirectory {
    // Internal, not Unavailable: only the service's own mapping may produce Unavailable.
    async fn users_by_id(&self, ids: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        if *self.down.lock().unwrap() {
            return Err(Error::internal("fake directory down"));
        }
        let users = self.users.lock().unwrap();
        Ok(ids
            .iter()
            .filter_map(|id| users.get(id).map(|h| Self::summary(id, h)))
            .collect())
    }

    async fn find_by_handle(&self, handle: String) -> Result<Option<UserSummary>, Error> {
        if *self.down.lock().unwrap() || *self.handle_lookups_down.lock().unwrap() {
            return Err(Error::internal("fake directory down"));
        }
        // Folds case one character at a time, as Postgres `lower` does under a libc collation, so a
        // final sigma folds to σ where `str::to_lowercase` gives ς: two handles review keeps apart
        // can name one user.
        let fold = |s: &str| s.chars().flat_map(char::to_lowercase).collect::<String>();
        let users = self.users.lock().unwrap();
        Ok(users
            .iter()
            .find(|(_, h)| fold(h) == fold(&handle))
            .map(|(id, h)| Self::summary(id, h)))
    }
}

/// accounts' agent relation: agent id to parent id, or unreachable while `down`.
#[derive(Default)]
struct FakeAgents {
    parents: Mutex<HashMap<String, String>>,
    down: Mutex<bool>,
}

impl FakeAgents {
    fn insert(&self, agent: &str, parent: &str) {
        self.parents
            .lock()
            .unwrap()
            .insert(agent.to_string(), parent.to_string());
    }
}

#[async_trait]
impl Agents for FakeAgents {
    async fn parents_of(&self, ids: Vec<String>) -> Result<Vec<AgentParent>, Error> {
        if *self.down.lock().unwrap() {
            return Err(Error::unavailable("fake accounts down"));
        }
        let parents = self.parents.lock().unwrap();
        Ok(ids
            .iter()
            .filter_map(|id| {
                parents.get(id).map(|p| AgentParent {
                    agent_id: id.clone(),
                    parent_id: p.clone(),
                })
            })
            .collect())
    }
}

/// accounts' check of a report token: `(token, resource id)` to its owner.
#[derive(Default)]
struct FakeReportTokens {
    owners: Mutex<HashMap<(String, String), String>>,
    /// What every check answers instead.
    failure: Mutex<Option<fn() -> Error>>,
}

#[async_trait]
impl ReportTokens for FakeReportTokens {
    async fn check_report_token(&self, token: String, resource_id: String) -> Result<String, Error> {
        if let Some(failure) = *self.failure.lock().unwrap() {
            return Err(failure());
        }
        let owner = self.owners.lock().unwrap().get(&(token, resource_id)).cloned();
        owner.ok_or_else(|| Error::unauthorized(REPORT_TOKEN_REFUSED))
    }
}

// ---- harness ----

async fn ensure_schema(pool: &PgPool) {
    asyncevents::Plane::new(pool.clone(), testdb::dsn())
        .unwrap()
        .migrate()
        .await
        .unwrap();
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
    agents: Arc<FakeAgents>,
    report_tokens: Arc<FakeReportTokens>,
}

fn fixture_over(pool: &PgPool, ctx: &Context) -> Fixture {
    let authz = Arc::new(FakeAuthz::new());
    let lore = Arc::new(FakeLore::default());
    let directory = Arc::new(FakeDirectory {
        users: Mutex::new(HashMap::new()),
        down: Mutex::new(false),
        handle_lookups_down: Mutex::new(false),
    });
    let svc = Arc::new(Service::new(pool.clone(), ctx.bus().clone()));
    svc.query.set(authz.clone()).ok().expect("authz set once");
    svc.revisions.set(lore.clone()).ok().expect("lore set once");
    svc.directory.set(directory.clone()).ok().expect("directory set once");
    let agents = Arc::new(FakeAgents::default());
    svc.agents.set(agents.clone()).ok().expect("agents set once");
    let report_tokens = Arc::new(FakeReportTokens::default());
    svc.report_tokens
        .set(report_tokens.clone())
        .ok()
        .expect("report tokens set once");
    Fixture {
        svc,
        authz,
        lore,
        directory,
        agents,
        report_tokens,
    }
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
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    nanos.wrapping_add(SUFFIX.fetch_add(1, Ordering::SeqCst))
}

/// A canonical uuid user id.
fn user() -> String {
    format!("7e000000-0000-4000-8000-{:012x}", unique() & 0xFFFF_FFFF_FFFF)
}

/// A Lore repository or branch id: 32 lowercase hex.
fn lore_id() -> String {
    format!("{:016x}{:016x}", unique(), unique())
}

/// Deletes every row and event the tests wrote for `repositories`: merge requests (reviewers and
/// comments cascade), merge checks, auto-opens, tombstones, merge rules, required checks, build statuses, and the events named by those merge requests' ids.
async fn cleanup(pool: &PgPool, repositories: &[String]) {
    let _ = sqlx::query(
        "DELETE FROM asyncevents.events WHERE topic = 'webhooks.dispatch_requested' \
           AND payload->>'source' = 'review' AND payload->>'resource' = ANY($1)",
    )
    .bind(repositories)
    .execute(pool)
    .await;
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
    for sql in [
        "DELETE FROM review.merge_checks WHERE repository = ANY($1)",
        "DELETE FROM review.auto_opens WHERE repository = ANY($1)",
        "DELETE FROM review.purged_repositories WHERE repository = ANY($1)",
        "DELETE FROM review.repository_generations WHERE repository = ANY($1)",
        "DELETE FROM review.repository_rules WHERE repository = ANY($1)",
        "DELETE FROM review.required_checks WHERE repository = ANY($1)",
        "DELETE FROM review.revision_statuses WHERE repository = ANY($1)",
        "DELETE FROM review.revision_comments WHERE repository = ANY($1)",
    ] {
        let _ = sqlx::query(sql).bind(repositories).execute(pool).await;
    }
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
    sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = 'review.opened' AND payload->>'repository' = $1",
    )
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
            Identity::user(caller),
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

// ---- shared helpers ----

fn rev(c: char) -> String {
    c.to_string().repeat(REVISION_LEN)
}

async fn events_of(pool: &PgPool, topic: &str, merge_request_id: &str) -> Vec<serde_json::Value> {
    sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = $1 AND payload->>'merge_request_id' = $2 \
         ORDER BY created_at, tie_breaker",
    )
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

async fn comment_count(pool: &PgPool, merge_request_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM review.comments WHERE merge_request_id = $1::uuid")
        .bind(merge_request_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A comment on the whole merge request.
async fn comment_on(
    f: &Fixture,
    caller: &str,
    merge_request_id: &str,
    body: &str,
    thread_root: &str,
) -> Result<ReviewComment, Error> {
    f.svc
        .comment(
            Identity::user(caller),
            merge_request_id.to_string(),
            body.to_string(),
            String::new(),
            0,
            String::new(),
            String::new(),
            thread_root.to_string(),
            String::new(),
            String::new(),
        )
        .await
}

async fn mark(
    f: &Fixture,
    caller: &str,
    merge_request_id: &str,
    file: &str,
    revision: &str,
    viewed: i64,
) -> Result<(), Error> {
    f.svc
        .viewed(
            Identity::user(caller),
            merge_request_id.to_string(),
            file.to_string(),
            revision.to_string(),
            viewed,
        )
        .await
}

async fn viewed_page(
    f: &Fixture,
    caller: &str,
    merge_request_id: &str,
    cursor: &str,
    limit: i64,
) -> Result<ViewedFilePage, Error> {
    f.svc
        .viewed_files(
            Identity::user(caller),
            merge_request_id.to_string(),
            cursor.to_string(),
            limit,
        )
        .await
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

/// `create` by `author` naming `reviewers`, a draft when `draft` is `1`.
async fn create_with(
    f: &Fixture,
    author: &str,
    repository: &str,
    target: &str,
    draft: i64,
    reviewers: &[&str],
) -> MergeRequest {
    f.svc
        .create(
            Identity::user(author),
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

fn strings(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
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

async fn set_list(f: &Fixture, caller: &str, merge_request_id: &str, handles: &[&str]) -> Result<Vec<Reviewer>, Error> {
    f.svc
        .set_reviewers(
            Identity::user(caller),
            merge_request_id.to_string(),
            handles.iter().map(|h| h.to_string()).collect(),
        )
        .await
}

fn ids(reviewers: &[Reviewer]) -> Vec<String> {
    reviewers.iter().map(|r| r.user_id.clone()).collect()
}

fn files(page: &ViewedFilePage) -> Vec<String> {
    page.items.iter().map(|v| v.file.clone()).collect()
}
