//! The bridge's reconcile on live Postgres with a fake `LoreReads`. A race case parks the fake inside
//! a read, runs the competing reconcile or unregister to its end, then lets the read finish; no case
//! waits on a clock.

use super::*;
use crate::ancestry::{Budget, Signature, NONE};
use crate::client::Revision;
use crate::metadata::Meta;
use crate::reconcile::{
    reconcile, reconcile_within, Branch, Hint, Lock, LoreReads, Reconciled, CONCURRENT_RECONCILES, TRIES,
};
use bus::Bus;
use lorehubevents::{BranchCreated, BranchDeleted, BranchPushed, LockChanged};
use std::sync::atomic::AtomicUsize;
use tokio::sync::Semaphore;

/// Serializes these tests, so one test's reconciles never take another's permits.
pub(super) static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The bound the tests' reconciles share, as the streams and the sweep share theirs.
static BOUND: Semaphore = Semaphore::const_new(CONCURRENT_RECONCILES);

const MAIN: [u8; 16] = [1; 16];
const DEV: [u8; 16] = [2; 16];
const HASH: [u8; 32] = [9; 32];

/// The pool, repository, branch id and head of a tampered write.
type Tamper = (PgPool, RepositoryId, Vec<u8>, Vec<u8>);

/// Lore's state of one repository. `branches` answers what was there when it was called; with a
/// gate set, it then notifies the first and waits for the second before it answers; with a hold
/// set, every call counts itself in `inside` and waits for a permit of the hold.
#[derive(Default)]
struct FakeReads {
    branches: Mutex<Vec<Branch>>,
    locks: Mutex<Vec<Lock>>,
    gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    hang: AtomicBool,
    hold: Mutex<Option<Arc<Semaphore>>>,
    inside: AtomicUsize,
    entered: Notify,
    /// `branches` calls made.
    reads: AtomicUsize,
    /// Each revision's first parent; one missing here is a root.
    parents: Mutex<HashMap<Signature, Signature>>,
    /// The message of each revision, by its metadata hash, which the fake takes as its signature.
    messages: Mutex<HashMap<Vec<u8>, String>>,
    /// The whole metadata of a revision, by its metadata hash; it takes precedence over `messages`.
    /// A hash in neither is metadata that could not be read.
    metadata: Mutex<HashMap<Vec<u8>, Meta>>,
    /// Revisions stored with the zero metadata hash, as Lore stores empty metadata.
    empty_metadata: Mutex<std::collections::HashSet<Signature>>,
    /// Every message read answers `None`, as a failed fetch does.
    fail_messages: AtomicBool,
    /// The id `default_branch_id` answers.
    default_branch: Mutex<Option<Vec<u8>>>,
    /// Each walk's head, stop and the revisions left in its budget, in call order.
    walks: Mutex<Vec<(Signature, Signature, usize)>>,
    /// A head the first walk writes into `lorehub.branch_heads` for a branch, as no reconcile can.
    tamper: Mutex<Option<Tamper>>,
}

impl FakeReads {
    fn set_branches(&self, branches: Vec<Branch>) {
        *self.branches.lock().unwrap() = branches;
    }

    fn set_locks(&self, locks: Vec<Lock>) {
        *self.locks.lock().unwrap() = locks;
    }

    /// Arms the gate for the next `branches` call: `entered` fires inside it, `release` lets it answer.
    fn park(&self) -> (Arc<Notify>, Arc<Notify>) {
        let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        *self.gate.lock().unwrap() = Some((entered.clone(), release.clone()));
        (entered, release)
    }
}

#[async_trait]
impl LoreReads for FakeReads {
    async fn branches(&self, _: &RepositoryId) -> anyhow::Result<Vec<Branch>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let seen = self.branches.lock().unwrap().clone();
        let gate = self.gate.lock().unwrap().take();
        if let Some((entered, release)) = gate {
            entered.notify_one();
            release.notified().await;
        }
        let hold = self.hold.lock().unwrap().clone();
        if let Some(hold) = hold {
            self.inside.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_one();
            hold.acquire().await.unwrap().forget();
        }
        if self.hang.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        Ok(seen)
    }

    async fn locks(&self, _: &RepositoryId) -> anyhow::Result<Vec<Lock>> {
        Ok(self.locks.lock().unwrap().clone())
    }

    /// The line as [`crate::ancestry::first_parent_line`] reads it from `parents`, spending one
    /// revision of `budget` per revision read; with no `parents` set, the fake knows no revisions and
    /// every line is empty and whole.
    async fn first_parent_line(
        &self,
        _: &RepositoryId,
        head: Signature,
        stop_at: Signature,
        max: usize,
        budget: &mut Budget,
    ) -> (Vec<Revision>, bool) {
        self.walks.lock().unwrap().push((head, stop_at, budget.revisions));
        let tamper = self.tamper.lock().unwrap().take();
        if let Some((pool, repository, branch, head)) = tamper {
            sqlx::query("UPDATE lorehub.branch_heads SET head = $3 WHERE repository = $1 AND branch = $2")
                .bind(&repository[..])
                .bind(branch)
                .bind(head)
                .execute(&pool)
                .await
                .unwrap();
        }
        let parents = self.parents.lock().unwrap().clone();
        let empty = self.empty_metadata.lock().unwrap().clone();
        if parents.is_empty() {
            return (Vec::new(), false);
        }
        let mut line = Vec::new();
        let mut next = head;
        let truncated = loop {
            if next == stop_at {
                break false;
            }
            if next == NONE {
                break stop_at != NONE;
            }
            if line.len() == max || line.len() == budget.revisions {
                break true;
            }
            let metadata = if empty.contains(&next) {
                vec![0; 32]
            } else {
                next.to_vec()
            };
            line.push(Revision {
                signature: next.to_vec(),
                metadata,
                state: Vec::new(),
            });
            next = parents.get(&next).copied().unwrap_or(NONE);
        };
        budget.revisions -= line.len();
        (line, truncated)
    }

    async fn revision_metadata(&self, _: &RepositoryId, hashes: &[Vec<u8>]) -> Vec<Option<Meta>> {
        if self.fail_messages.load(Ordering::SeqCst) {
            return vec![None; hashes.len()];
        }
        let (metadata, messages) = (self.metadata.lock().unwrap(), self.messages.lock().unwrap());
        hashes
            .iter()
            .map(|hash| {
                metadata.get(hash).cloned().or_else(|| {
                    messages.get(hash).map(|m| Meta {
                        message: Some(m.clone()),
                        ..Meta::default()
                    })
                })
            })
            .collect()
    }

    async fn default_branch_id(&self, _: &RepositoryId) -> anyhow::Result<Option<Vec<u8>>> {
        Ok(self.default_branch.lock().unwrap().clone())
    }
}

/// The registry over a migrated pool with a real durable plane, and the bus it emits on.
pub(super) async fn bridge() -> Option<(PgPool, Arc<Bus>, Arc<FakeAuthz>, Service)> {
    let pool = test_pool().await?;
    let dsn = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable".into());
    asyncevents::Plane::new(pool.clone(), dsn)
        .unwrap()
        .migrate()
        .await
        .unwrap();
    Lorehub::with_env(login_env())
        .migrate(&Context::with_db(pool.clone()))
        .await
        .unwrap();
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let fake = Arc::new(FakeAuthz::new(&pool));
    let svc = Service::new(pool.clone(), ctx.bus().clone(), fake.clone(), fake.clone());
    Some((pool, ctx.bus().clone(), fake, svc))
}

fn branch(id: [u8; 16], name: &str, head: u8) -> Branch {
    Branch {
        id: id.to_vec(),
        name: name.into(),
        head: vec![head; 32],
        fork_point: None,
    }
}

fn lock(owner: &str) -> Lock {
    Lock {
        branch: MAIN.to_vec(),
        hash: HASH.to_vec(),
        path: "Content/Maps/Level1.umap".into(),
        owner: owner.into(),
        locked_at: None,
    }
}

/// A branch seen by the repository's first reconcile.
pub(super) fn created(id: &RepositoryId, b: &Branch) -> (String, serde_json::Value) {
    created_event(id, b, None, true)
}

/// A branch seen after the repository's first reconcile.
pub(super) fn created_new(id: &RepositoryId, b: &Branch, pushed_by: Option<&str>) -> (String, serde_json::Value) {
    created_event(id, b, pushed_by, false)
}

fn created_event(id: &RepositoryId, b: &Branch, pushed_by: Option<&str>, seeded: bool) -> (String, serde_json::Value) {
    let created = BranchCreated {
        repository: to_hex(id),
        branch: to_hex(&b.id),
        branch_name: b.name.clone(),
        head: to_hex(&b.head),
        pushed_by: pushed_by.map(str::to_string),
        seeded,
        revisions: Vec::new(),
        revisions_truncated: false,
        on_default_branch: false,
    };
    (
        lorehubevents::BRANCH_CREATED.topic().to_string(),
        serde_json::to_value(created).unwrap(),
    )
}

pub(super) fn pushed(
    id: &RepositoryId,
    from: &Branch,
    to: &Branch,
    hint: Option<&Hint>,
) -> (String, serde_json::Value) {
    pushed_event(id, from, to, hint, false)
}

pub(super) fn first_pushed(
    id: &RepositoryId,
    from: &Branch,
    to: &Branch,
    hint: Option<&Hint>,
) -> (String, serde_json::Value) {
    pushed_event(id, from, to, hint, true)
}

fn pushed_event(
    id: &RepositoryId,
    from: &Branch,
    to: &Branch,
    hint: Option<&Hint>,
    first_push: bool,
) -> (String, serde_json::Value) {
    let pushed = BranchPushed {
        repository: to_hex(id),
        branch: to_hex(&to.id),
        branch_name: to.name.clone(),
        previous_head: to_hex(&from.head),
        head: to_hex(&to.head),
        pushed_by: hint.map(|hint| hint.pushed_by.clone()),
        revision_number: hint.map(|hint| hint.revision_number),
        first_push,
        revisions: Vec::new(),
        revisions_truncated: false,
        on_default_branch: false,
    };
    (
        lorehubevents::BRANCH_PUSHED.topic().to_string(),
        serde_json::to_value(pushed).unwrap(),
    )
}

pub(super) fn deleted(id: &RepositoryId, b: &Branch) -> (String, serde_json::Value) {
    let deleted = BranchDeleted {
        repository: to_hex(id),
        branch: to_hex(&b.id),
        branch_name: b.name.clone(),
        last_head: to_hex(&b.head),
    };
    (
        lorehubevents::BRANCH_DELETED.topic().to_string(),
        serde_json::to_value(deleted).unwrap(),
    )
}

fn lock_changed(id: &RepositoryId, l: &Lock, locked: bool) -> (String, serde_json::Value) {
    let changed = LockChanged {
        repository: to_hex(id),
        branch: to_hex(&l.branch),
        path: l.path.clone(),
        hash: to_hex(&l.hash),
        owner: l.owner.clone(),
        locked,
    };
    (
        lorehubevents::LOCK_CHANGED.topic().to_string(),
        serde_json::to_value(changed).unwrap(),
    )
}

/// Every `lorehub.*` event of `id` other than `repository_changed`, oldest first, after asserting
/// that `lorehub.events` holds the same events in the same order: each emit wrote its row.
pub(super) async fn events(pool: &PgPool, id: &RepositoryId) -> Vec<(String, serde_json::Value)> {
    let emitted: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT topic, payload FROM asyncevents.events
         WHERE topic LIKE 'lorehub.%' AND topic <> $1 AND payload->>'repository' = $2 ORDER BY tie_breaker",
    )
    .bind(lorehubevents::REPOSITORY_CHANGED.topic())
    .bind(to_hex(id))
    .fetch_all(pool)
    .await
    .unwrap();
    let rows: Vec<(String, serde_json::Value)> =
        sqlx::query_as("SELECT topic, summary FROM lorehub.events WHERE repository = $1 AND topic <> $2 ORDER BY id")
            .bind(&id[..])
            .bind(lorehubevents::REPOSITORY_CHANGED.topic())
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(rows, emitted, "lorehub.events holds exactly the emitted events");
    emitted
}

/// The `lorehub.events` rows of `id` as `(topic, branch, actor)`, oldest first.
async fn event_rows(pool: &PgPool, id: &RepositoryId) -> Vec<(String, Option<Vec<u8>>, Option<String>)> {
    sqlx::query_as("SELECT topic, branch, actor FROM lorehub.events WHERE repository = $1 ORDER BY id")
        .bind(&id[..])
        .fetch_all(pool)
        .await
        .unwrap()
}

/// The `locked_at` of each lock of `id`, in microseconds since the Unix epoch.
async fn locked_at(pool: &PgPool, id: &RepositoryId) -> Vec<Option<i64>> {
    sqlx::query_scalar(
        "SELECT (extract(epoch FROM locked_at) * 1000000)::bigint FROM lorehub.locks WHERE repository = $1 ORDER BY branch, hash",
    )
    .bind(&id[..])
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The row's `last_push_at` in microseconds and `last_push_by`.
pub(super) async fn last_push(pool: &PgPool, id: &RepositoryId) -> (Option<i64>, Option<String>) {
    sqlx::query_as(
        "SELECT (extract(epoch FROM last_push_at) * 1000000)::bigint, last_push_by \
           FROM lorehub.repositories WHERE id = $1",
    )
    .bind(&id[..])
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The `at` of each `lorehub.branch_pushed` row of `lorehub.events`, oldest first, in microseconds.
async fn push_ats(pool: &PgPool, id: &RepositoryId) -> Vec<i64> {
    topic_ats(pool, id, lorehubevents::BRANCH_PUSHED.topic()).await
}

/// The `at` of each `topic` row of `lorehub.events`, oldest first, in microseconds.
async fn topic_ats(pool: &PgPool, id: &RepositoryId, topic: &str) -> Vec<i64> {
    sqlx::query_scalar(
        "SELECT (extract(epoch FROM at) * 1000000)::bigint FROM lorehub.events \
         WHERE repository = $1 AND topic = $2 ORDER BY id",
    )
    .bind(&id[..])
    .bind(topic)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn heads(pool: &PgPool, id: &RepositoryId) -> Vec<(Vec<u8>, String, Vec<u8>)> {
    sqlx::query_as("SELECT branch, name, head FROM lorehub.branch_heads WHERE repository = $1 ORDER BY branch")
        .bind(&id[..])
        .fetch_all(pool)
        .await
        .unwrap()
}

/// The branches of `id` in `lorehub.first_pushes`.
pub(super) async fn first_pushes(pool: &PgPool, id: &RepositoryId) -> Vec<Vec<u8>> {
    sqlx::query_scalar("SELECT branch FROM lorehub.first_pushes WHERE repository = $1 ORDER BY branch")
        .bind(&id[..])
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn held(pool: &PgPool, id: &RepositoryId) -> Vec<(Vec<u8>, Vec<u8>, String, String)> {
    sqlx::query_as("SELECT branch, hash, path, owner FROM lorehub.locks WHERE repository = $1 ORDER BY branch, hash")
        .bind(&id[..])
        .fetch_all(pool)
        .await
        .unwrap()
}

mod pushed_revisions;
mod watched;
mod webhooks;

/// A created branch is no `lorehub.branch_pushed` event, and no reconcile writes the row's last push:
/// a first sighting leaves it `NULL`.
#[tokio::test]
async fn a_first_sighting_emits_branch_created_only_and_a_repeat_nothing() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    let (main, dev) = (branch(MAIN, "main", 0xaa), branch(DEV, "dev", 0xbb));
    reads.set_branches(vec![main.clone(), dev.clone()]);

    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(2)
    );
    assert_eq!(
        events(&pool, &id).await,
        vec![created(&id, &main), created(&id, &dev)],
        "created only, no push"
    );
    assert!(
        first_pushes(&pool, &id).await.is_empty(),
        "a seeded creation awaits no first push"
    );
    let stored = vec![
        (MAIN.to_vec(), "main".to_string(), vec![0xaa; 32]),
        (DEV.to_vec(), "dev".to_string(), vec![0xbb; 32]),
    ];
    assert_eq!(heads(&pool, &id).await, stored);

    assert_eq!(
        last_push(&pool, &id).await,
        (None, None),
        "a first sighting is no last push"
    );

    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(0)
    );
    assert_eq!(events(&pool, &id).await.len(), 2, "an unchanged state emits nothing");

    let feature = branch([3; 16], "feature", 0xcc);
    let hint = Hint {
        branch: feature.id.clone(),
        revision: feature.head.clone(),
        pushed_by: "p2".into(),
        revision_number: 1,
    };
    reads.set_branches(vec![main.clone(), dev.clone(), feature.clone()]);
    let applied = reconcile(&BOUND, &pool, &bus, &reads, &id, std::slice::from_ref(&hint))
        .await
        .unwrap();
    assert_eq!(applied, Reconciled::Applied(1));
    let want = vec![
        created(&id, &main),
        created(&id, &dev),
        created_new(&id, &feature, Some("p2")),
    ];
    assert_eq!(
        events(&pool, &id).await,
        want,
        "a branch pushed new is created only, its event naming the hint's pusher"
    );
    assert_eq!(
        event_rows(&pool, &id).await[2],
        (
            "lorehub.branch_created".to_string(),
            Some(feature.id.clone()),
            Some("p2".to_string())
        )
    );
    assert!(
        push_ats(&pool, &id).await.is_empty(),
        "no lorehub.branch_pushed for a new branch"
    );
    assert_eq!(
        last_push(&pool, &id).await,
        (None, None),
        "nor a last push, its hint notwithstanding"
    );

    let (old, other) = (branch([4; 16], "old", 0xdd), branch([5; 16], "other", 0xee));
    let stale = Hint {
        branch: old.id.clone(),
        revision: vec![0x11; 32],
        pushed_by: "p3".into(),
        revision_number: 1,
    };
    reads.set_branches(vec![
        main.clone(),
        dev.clone(),
        feature.clone(),
        old.clone(),
        other.clone(),
    ]);
    let applied = reconcile(&BOUND, &pool, &bus, &reads, &id, std::slice::from_ref(&stale))
        .await
        .unwrap();
    assert_eq!(applied, Reconciled::Applied(2));
    let created_now = events(&pool, &id).await.split_off(3);
    assert_eq!(
        created_now,
        vec![created_new(&id, &old, None), created_new(&id, &other, None)],
        "a hint for another revision, or none, names no pusher"
    );
}

/// A branch created after the repository's first reconcile with no pusher awaits its first push:
/// its first head change is emitted with `first_push` once, a later one without, and a branch
/// created naming its pusher awaits none.
#[tokio::test]
async fn an_unseeded_branch_without_a_pusher_emits_its_first_push_once() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    let main = branch(MAIN, "main", 0xaa);
    reads.set_branches(vec![main.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    let (f1, f2, f3) = (
        branch(DEV, "feature", 0xcc),
        branch(DEV, "feature", 0xdd),
        branch(DEV, "feature", 0xee),
    );
    let by_p3 = branch([3; 16], "by-p3", 0x11);
    let p3 = Hint {
        branch: by_p3.id.clone(),
        revision: by_p3.head.clone(),
        pushed_by: "p3".into(),
        revision_number: 1,
    };
    reads.set_branches(vec![main.clone(), f1.clone(), by_p3.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, std::slice::from_ref(&p3))
        .await
        .unwrap();
    assert_eq!(
        first_pushes(&pool, &id).await,
        vec![DEV.to_vec()],
        "only the creation naming no pusher awaits"
    );

    let p2 = Hint {
        branch: DEV.to_vec(),
        revision: f2.head.clone(),
        pushed_by: "p2".into(),
        revision_number: 2,
    };
    reads.set_branches(vec![main.clone(), f2.clone(), by_p3.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, std::slice::from_ref(&p2))
        .await
        .unwrap();
    assert!(
        first_pushes(&pool, &id).await.is_empty(),
        "the first push ends the wait"
    );
    reads.set_branches(vec![main.clone(), f3.clone(), by_p3.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    let want = vec![
        created(&id, &main),
        created_new(&id, &f1, None),
        created_new(&id, &by_p3, Some("p3")),
        first_pushed(&id, &f1, &f2, Some(&p2)),
        pushed(&id, &f2, &f3, None),
    ];
    assert_eq!(events(&pool, &id).await, want, "one first push, then plain pushes");
}

/// `seeded` marks only the branches the repository's first committed reconcile lists: one that
/// listed no branch still counts as the first, a branch after every branch was deleted is unseeded,
/// and a rebuilt state (the reconcile record gone with the heads) seeds again.
#[tokio::test]
async fn seeded_follows_the_first_committed_reconcile_not_an_empty_state() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(0)
    );

    let (main, dev) = (branch(MAIN, "main", 0xaa), branch(DEV, "dev", 0xbb));
    reads.set_branches(vec![main.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    assert_eq!(
        events(&pool, &id).await,
        vec![created_new(&id, &main, None)],
        "the first reconcile listed no branch"
    );
    assert_eq!(first_pushes(&pool, &id).await, vec![MAIN.to_vec()]);

    reads.set_branches(vec![]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.set_branches(vec![dev.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    assert_eq!(
        events(&pool, &id).await.last(),
        Some(&created_new(&id, &dev, None)),
        "after every branch was deleted"
    );
    assert_eq!(first_pushes(&pool, &id).await, vec![DEV.to_vec()]);

    for rebuild in [
        "DELETE FROM lorehub.branch_heads WHERE repository = $1",
        "DELETE FROM lorehub.reconciled_repositories WHERE repository = $1",
    ] {
        sqlx::query(rebuild).bind(&id[..]).execute(&pool).await.unwrap();
    }
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    assert_eq!(
        events(&pool, &id).await.last(),
        Some(&created(&id, &dev)),
        "a rebuilt state seeds again"
    );
    assert!(
        first_pushes(&pool, &id).await.is_empty(),
        "a seeded creation awaits no first push"
    );
}

/// A deleted branch's first-push record goes with it, and an unregistered repository's too.
#[tokio::test]
async fn a_deleted_branch_or_repository_drops_its_first_push_record() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    let (main, dev) = (branch(MAIN, "main", 0xaa), branch(DEV, "dev", 0xbb));
    reads.set_branches(vec![main.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.set_branches(vec![main.clone(), dev.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    assert_eq!(first_pushes(&pool, &id).await, vec![DEV.to_vec()]);

    reads.set_branches(vec![main.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    assert!(
        first_pushes(&pool, &id).await.is_empty(),
        "the deletion drops the record"
    );

    reads.set_branches(vec![main.clone(), dev.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    assert_eq!(first_pushes(&pool, &id).await, vec![DEV.to_vec()]);
    sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1")
        .bind(&id[..])
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        first_pushes(&pool, &id).await.is_empty(),
        "the repository's deletion drops the record"
    );
}

#[tokio::test]
async fn a_head_change_emits_one_push_and_a_return_another() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    let (a, b) = (branch(MAIN, "main", 0xaa), branch(MAIN, "main", 0xbb));
    reads.set_branches(vec![a.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.set_branches(vec![b.clone()]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(1)
    );
    reads.set_branches(vec![a.clone()]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(1)
    );

    let want = vec![created(&id, &a), pushed(&id, &a, &b, None), pushed(&id, &b, &a, None)];
    assert_eq!(
        events(&pool, &id).await,
        want,
        "A to B to A: two pushes, each with its previous head"
    );
    assert_eq!(
        heads(&pool, &id).await,
        vec![(MAIN.to_vec(), "main".to_string(), vec![0xaa; 32])]
    );
}

#[tokio::test]
async fn a_gone_branch_emits_branch_deleted_with_its_last_head() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    let (main, dev) = (branch(MAIN, "main", 0xaa), branch(DEV, "dev", 0xbb));
    reads.set_branches(vec![main.clone(), dev.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.set_branches(vec![main.clone()]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(1)
    );

    assert_eq!(
        events(&pool, &id).await,
        vec![created(&id, &main), created(&id, &dev), deleted(&id, &dev)]
    );
    assert_eq!(
        heads(&pool, &id).await,
        vec![(MAIN.to_vec(), "main".to_string(), vec![0xaa; 32])]
    );
}

#[tokio::test]
async fn a_hint_fills_pushed_by_only_when_its_revision_is_the_new_head() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    let (a, b, c) = (
        branch(MAIN, "main", 0xaa),
        branch(MAIN, "main", 0xbb),
        branch(MAIN, "main", 0xcc),
    );
    reads.set_branches(vec![a.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    let matching = Hint {
        branch: MAIN.to_vec(),
        revision: b.head.clone(),
        pushed_by: "p1".into(),
        revision_number: 7,
    };
    reads.set_branches(vec![b.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, std::slice::from_ref(&matching))
        .await
        .unwrap();
    reads.set_branches(vec![c.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, std::slice::from_ref(&matching))
        .await
        .unwrap();

    let want = vec![
        created(&id, &a),
        pushed(&id, &a, &b, Some(&matching)),
        pushed(&id, &b, &c, None),
    ];
    assert_eq!(
        events(&pool, &id).await,
        want,
        "a hint for an older revision fills nothing"
    );
    assert_eq!(
        last_push(&pool, &id).await,
        (None, None),
        "a reconciled push is no last push: the stream writes it"
    );
}

#[tokio::test]
async fn a_lock_emits_locked_its_release_unlocked_and_an_owner_change_both() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    let (mine, theirs) = (lock("p1"), lock("p2"));
    reads.set_locks(vec![mine.clone()]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(1)
    );
    reads.set_locks(vec![theirs.clone()]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(2)
    );
    assert_eq!(
        held(&pool, &id).await,
        vec![(MAIN.to_vec(), HASH.to_vec(), theirs.path.clone(), "p2".to_string())]
    );
    reads.set_locks(vec![]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(1)
    );

    let want = vec![
        lock_changed(&id, &mine, true),
        lock_changed(&id, &mine, false),
        lock_changed(&id, &theirs, true),
        lock_changed(&id, &theirs, false),
    ];
    assert_eq!(
        events(&pool, &id).await,
        want,
        "an owner change releases the old owner's lock first"
    );
    assert!(held(&pool, &id).await.is_empty());
}

/// Two branches pushed in one snapshot: each event names its own hint's pusher, whatever the order
/// of the slice.
#[tokio::test]
async fn two_pushes_in_one_snapshot_each_name_their_own_pusher() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    let (main, dev) = (branch(MAIN, "main", 0xaa), branch(DEV, "dev", 0xbb));
    reads.set_branches(vec![main.clone(), dev.clone()]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();

    let (main2, dev2) = (branch(MAIN, "main", 0xcc), branch(DEV, "dev", 0xdd));
    let hint = |b: &Branch, by: &str, revision_number| Hint {
        branch: b.id.clone(),
        revision: b.head.clone(),
        pushed_by: by.into(),
        revision_number,
    };
    // MAIN sorts before DEV; the slice puts DEV first.
    let hints = [hint(&dev2, "p-dev", 5), hint(&main2, "p-main", 4)];
    reads.set_branches(vec![main2.clone(), dev2.clone()]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &hints).await.unwrap(),
        Reconciled::Applied(2)
    );
    let pushes = [
        pushed(&id, &main, &main2, Some(&hints[1])),
        pushed(&id, &dev, &dev2, Some(&hints[0])),
    ];
    assert_eq!(
        events(&pool, &id).await[2..],
        pushes[..],
        "each push names its own hint's pusher"
    );
    assert_eq!(
        last_push(&pool, &id).await,
        (None, None),
        "the reconcile writes no last push"
    );
}

#[tokio::test]
async fn a_pending_or_absent_repository_reads_nothing_and_emits_nothing() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let (pending, absent) = (inserted.fresh().await, inserted.fresh().await);
    insert_pending(&inserted, &pending, "p1").await;
    let reads = FakeReads::default();
    reads.set_branches(vec![branch(MAIN, "main", 0xaa)]);
    reads.hang.store(true, Ordering::SeqCst);

    for id in [pending, absent] {
        let reconciled = reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
        assert_eq!(reconciled, Reconciled::Absent, "no read: it would hang");
        assert!(events(&pool, &id).await.is_empty());
        assert!(heads(&pool, &id).await.is_empty());
    }
}

#[tokio::test]
async fn a_failure_after_an_emit_rolls_back_the_state_and_the_emits() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    reads.set_branches(vec![branch(MAIN, "main", 0xaa)]);
    let malformed = Lock {
        branch: vec![1; 3],
        ..lock("p1")
    };
    reads.set_locks(vec![malformed]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[])
        .await
        .expect_err("a lock on a 3-byte branch id breaks its CHECK");
    assert!(
        events(&pool, &id).await.is_empty(),
        "the branch_created emitted before the failure rolled back"
    );
    assert!(
        event_rows(&pool, &id).await.is_empty(),
        "its lorehub.events row rolled back with it"
    );
    assert!(heads(&pool, &id).await.is_empty());

    reads.set_locks(vec![]);
    reads.hang.store(true, Ordering::SeqCst);
    let past = reconcile_within(&BOUND, &pool, &bus, &reads, &id, &[], Duration::ZERO).await;
    assert!(past
        .expect_err("a read past its deadline fails")
        .to_string()
        .contains("deadline"));
    reads.hang.store(false, Ordering::SeqCst);
    let reconciled = reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    assert_eq!(reconciled, Reconciled::Applied(1), "the failed read left nothing held");
}

#[tokio::test]
async fn a_reconcile_whose_generation_moved_during_its_read_reads_again_and_emits_once() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = Arc::new(FakeReads::default());
    let (a, b) = (branch(MAIN, "main", 0xaa), branch(MAIN, "main", 0xbb));
    reads.set_branches(vec![a.clone()]);
    reconcile(&BOUND, &pool, &bus, &*reads, &id, &[]).await.unwrap();

    reads.set_branches(vec![b.clone()]);
    let (entered, release) = reads.park();
    let first = tokio::spawn({
        let (pool, bus, reads) = (pool.clone(), bus.clone(), reads.clone());
        async move { reconcile(&BOUND, &pool, &bus, &*reads, &id, &[]).await.unwrap() }
    });
    entered.notified().await;
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &*reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(1)
    );
    release.notify_one();

    assert_eq!(
        first.await.unwrap(),
        Reconciled::Applied(0),
        "it read again after the second committed"
    );
    assert_eq!(
        reads.reads.load(Ordering::SeqCst),
        4,
        "the first reconcile read Lore twice"
    );
    assert_eq!(
        events(&pool, &id).await,
        vec![created(&id, &a), pushed(&id, &a, &b, None)]
    );
}

#[tokio::test]
async fn an_older_snapshot_never_commits_after_a_newer_one() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = Arc::new(FakeReads::default());
    let (a, b) = (branch(MAIN, "main", 0xaa), branch(MAIN, "main", 0xbb));

    reads.set_branches(vec![a.clone()]);
    let (entered, release) = reads.park();
    let older = tokio::spawn({
        let (pool, bus, reads) = (pool.clone(), bus.clone(), reads.clone());
        async move { reconcile(&BOUND, &pool, &bus, &*reads, &id, &[]).await.unwrap() }
    });
    entered.notified().await;
    reads.set_branches(vec![b.clone()]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &*reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(1)
    );
    release.notify_one();

    assert_eq!(
        older.await.unwrap(),
        Reconciled::Applied(0),
        "it read B again instead of committing A"
    );
    assert_eq!(events(&pool, &id).await, vec![created(&id, &b)], "never rewound to A");
    assert_eq!(
        heads(&pool, &id).await,
        vec![(MAIN.to_vec(), "main".to_string(), vec![0xbb; 32])]
    );
}

#[tokio::test]
async fn a_generation_moved_under_every_try_fails_and_writes_nothing() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = Arc::new(FakeReads::default());
    reads.set_branches(vec![branch(MAIN, "main", 0xaa)]);

    let (mut entered, mut release) = reads.park();
    let mut running = tokio::spawn({
        let (pool, bus, reads) = (pool.clone(), bus.clone(), reads.clone());
        async move { reconcile(&BOUND, &pool, &bus, &*reads, &id, &[]).await }
    });
    for _ in 0..TRIES {
        tokio::select! {
            _ = entered.notified() => {}
            ended = &mut running => panic!("it ended before it read Lore again: {ended:?}"),
        }
        sqlx::query(
            "UPDATE lorehub.repositories SET generation = nextval('lorehub.repository_generation') WHERE id = $1",
        )
        .bind(&id[..])
        .execute(&pool)
        .await
        .unwrap();
        let next = reads.park();
        release.notify_one();
        (entered, release) = next;
    }

    let failed = running.await.unwrap().expect_err("every try met a moved generation");
    assert!(failed.to_string().contains("generation"), "{failed:#}");
    assert_eq!(reads.reads.load(Ordering::SeqCst), TRIES, "no read past the cap");
    assert!(events(&pool, &id).await.is_empty());
    assert!(heads(&pool, &id).await.is_empty());
}

#[tokio::test]
async fn an_unregister_during_the_last_try_is_absent_not_a_moved_generation() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = Arc::new(FakeReads::default());
    reads.set_branches(vec![branch(MAIN, "main", 0xaa)]);

    let (mut entered, mut release) = reads.park();
    let mut running = tokio::spawn({
        let (pool, bus, reads) = (pool.clone(), bus.clone(), reads.clone());
        async move { reconcile(&BOUND, &pool, &bus, &*reads, &id, &[]).await }
    });
    for _ in 0..TRIES - 1 {
        tokio::select! {
            _ = entered.notified() => {}
            ended = &mut running => panic!("it ended before it read Lore again: {ended:?}"),
        }
        sqlx::query(
            "UPDATE lorehub.repositories SET generation = nextval('lorehub.repository_generation') WHERE id = $1",
        )
        .bind(&id[..])
        .execute(&pool)
        .await
        .unwrap();
        let next = reads.park();
        release.notify_one();
        (entered, release) = next;
    }
    tokio::select! {
        _ = entered.notified() => {}
        ended = &mut running => panic!("it ended before its last read of Lore: {ended:?}"),
    }
    sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1")
        .bind(&id[..])
        .execute(&pool)
        .await
        .unwrap();
    release.notify_one();

    let reconciled = running
        .await
        .unwrap()
        .expect("a row gone on the last try is no failure");
    assert_eq!(reconciled, Reconciled::Absent);
    assert_eq!(reads.reads.load(Ordering::SeqCst), TRIES);
    assert!(events(&pool, &id).await.is_empty());
    assert!(heads(&pool, &id).await.is_empty());
}

#[tokio::test]
async fn an_unregister_during_a_read_does_not_wait_and_the_reconcile_writes_nothing() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, fake, svc)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    fake.holds_globally("p3", &["owner"]);
    let reads = Arc::new(FakeReads::default());
    reads.set_branches(vec![branch(MAIN, "main", 0xaa)]);
    reads.set_locks(vec![lock("p1")]);

    let (entered, release) = reads.park();
    let running = tokio::spawn({
        let (pool, bus, reads) = (pool.clone(), bus.clone(), reads.clone());
        async move { reconcile(&BOUND, &pool, &bus, &*reads, &id, &[]).await.unwrap() }
    });
    entered.notified().await;
    let unregistered = tokio::time::timeout(Duration::from_secs(30), svc.unregister(user("p3"), id.to_vec()));
    unregistered
        .await
        .expect("the unregister waits on no read of Lore")
        .unwrap();
    release.notify_one();

    assert_eq!(
        running.await.unwrap(),
        Reconciled::Absent,
        "its row was gone when it would commit"
    );
    assert!(heads(&pool, &id).await.is_empty());
    assert!(held(&pool, &id).await.is_empty());
    let all: Vec<String> = sqlx::query_scalar(
        "SELECT topic FROM asyncevents.events WHERE payload->>'repository' = $1 ORDER BY tie_breaker",
    )
    .bind(to_hex(&id))
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(all, vec!["lorehub.repository_changed"], "the reconcile emitted nothing");
}

#[tokio::test]
async fn a_fifth_reconcile_waits_for_a_permit_before_it_reads() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let mut ids = Vec::new();
    for _ in 0..=CONCURRENT_RECONCILES {
        let id = inserted.fresh().await;
        insert_row(&inserted, &id).await;
        ids.push(id);
    }
    let reads = Arc::new(FakeReads::default());
    let hold = Arc::new(Semaphore::new(0));
    *reads.hold.lock().unwrap() = Some(hold.clone());
    let bound = Arc::new(Semaphore::new(CONCURRENT_RECONCILES));
    let run = |id: RepositoryId| {
        let (bound, pool, bus, reads) = (bound.clone(), pool.clone(), bus.clone(), reads.clone());
        tokio::spawn(async move { reconcile(&bound, &pool, &bus, &*reads, &id, &[]).await })
    };

    let parked: Vec<_> = ids[..CONCURRENT_RECONCILES].iter().map(|id| run(*id)).collect();
    while reads.inside.load(Ordering::SeqCst) < CONCURRENT_RECONCILES {
        reads.entered.notified().await;
    }
    assert_eq!(bound.available_permits(), 0, "each parked read holds a permit");
    let fifth = run(ids[CONCURRENT_RECONCILES]);
    // A closed bound fails the fifth's wait for a permit; a fifth that never waited reads Lore.
    bound.close();
    hold.add_permits(CONCURRENT_RECONCILES + 1);

    for reconciled in parked {
        assert_eq!(reconciled.await.unwrap().unwrap(), Reconciled::Applied(0));
    }
    let refused = fifth.await.unwrap().expect_err("the fifth waited for a permit");
    assert!(refused.to_string().contains("bound"), "{refused:#}");
    assert_eq!(
        reads.inside.load(Ordering::SeqCst),
        CONCURRENT_RECONCILES,
        "the fifth never read Lore"
    );
}

#[tokio::test]
async fn a_parked_read_holds_no_pool_connection() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let one = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(5))
        .connect(&testdb::dsn())
        .await
        .unwrap();
    let reads = Arc::new(FakeReads::default());
    reads.set_branches(vec![branch(MAIN, "main", 0xaa)]);

    let (entered, release) = reads.park();
    let running = tokio::spawn({
        let (one, bus, reads) = (one.clone(), bus.clone(), reads.clone());
        async move { reconcile(&BOUND, &one, &bus, &*reads, &id, &[]).await.unwrap() }
    });
    entered.notified().await;
    let answered: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&one)
        .await
        .expect("the pool's one connection is free");
    assert_eq!(answered, 1);
    release.notify_one();

    assert_eq!(running.await.unwrap(), Reconciled::Applied(1));
}

#[tokio::test]
async fn each_event_row_names_its_branch_and_actor() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, fake, svc)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    let (a, b) = (branch(MAIN, "main", 0xaa), branch(MAIN, "main", 0xbb));
    reads.set_branches(vec![a.clone(), branch(DEV, "dev", 0xcc)]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    let hint = Hint {
        branch: MAIN.to_vec(),
        revision: b.head.clone(),
        pushed_by: "p1".into(),
        revision_number: 2,
    };
    reads.set_branches(vec![b.clone()]);
    reads.set_locks(vec![lock("p2")]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, std::slice::from_ref(&hint))
        .await
        .unwrap();
    fake.holds_globally("p3", &["owner"]);
    svc.unregister(user("p3"), id.to_vec()).await.unwrap();

    let some = |s: &str| Some(s.to_string());
    let want = vec![
        ("lorehub.branch_created".to_string(), Some(MAIN.to_vec()), None),
        ("lorehub.branch_created".to_string(), Some(DEV.to_vec()), None),
        ("lorehub.branch_pushed".to_string(), Some(MAIN.to_vec()), some("p1")),
        ("lorehub.branch_deleted".to_string(), Some(DEV.to_vec()), None),
        ("lorehub.lock_changed".to_string(), Some(MAIN.to_vec()), some("p2")),
        ("lorehub.repository_changed".to_string(), None, some("p3")),
    ];
    assert_eq!(
        event_rows(&pool, &id).await,
        want,
        "the unregister's row outlives the repository's"
    );
}

#[tokio::test]
async fn locked_at_follows_the_query_answer() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let reads = FakeReads::default();
    let (first, later) = (1_700_000_000_123_456, 1_700_000_100_000_001);
    reads.set_locks(vec![Lock {
        locked_at: Some(first),
        ..lock("p1")
    }]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(1)
    );
    assert_eq!(locked_at(&pool, &id).await, vec![Some(first)]);
    assert_eq!(
        reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(0),
        "the stored time reads back exactly, so an unchanged lock is unchanged"
    );

    reads.set_locks(vec![Lock {
        locked_at: Some(later),
        ..lock("p1")
    }]);
    let reconciled = reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    assert_eq!(reconciled, Reconciled::Applied(2), "a release and a new lock");
    assert_eq!(locked_at(&pool, &id).await, vec![Some(later)]);
    reads.set_locks(vec![lock("p1")]);
    reconcile(&BOUND, &pool, &bus, &reads, &id, &[]).await.unwrap();
    assert_eq!(locked_at(&pool, &id).await, vec![None], "Lore sent no time");
}
