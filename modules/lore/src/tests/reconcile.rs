//! The bridge's reconcile on live Postgres with a fake `LoreReads`. A race case parks the fake inside
//! a read and waits for the competing statement to block on the repository's row lock in
//! `pg_stat_activity` before it lets the read finish.

use super::*;
use crate::reconcile::{reconcile, reconcile_within, Branch, Hint, Lock, LoreReads, Reconciled};
use bus::Bus;
use loreevents::{BranchCreated, BranchDeleted, BranchPushed, LockChanged};

/// Serializes these tests, so a lock waiter one test looks for is its own.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const MAIN: [u8; 16] = [1; 16];
const DEV: [u8; 16] = [2; 16];
const HASH: [u8; 32] = [9; 32];

/// Lore's state of one repository. `branches` answers what was there when it was called; with a
/// gate set, it then notifies the first and waits for the second before it answers.
#[derive(Default)]
struct FakeReads {
    branches: Mutex<Vec<Branch>>,
    locks: Mutex<Vec<Lock>>,
    gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    hang: AtomicBool,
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
        let seen = self.branches.lock().unwrap().clone();
        let gate = self.gate.lock().unwrap().take();
        if let Some((entered, release)) = gate {
            entered.notify_one();
            release.notified().await;
        }
        if self.hang.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        Ok(seen)
    }

    async fn locks(&self, _: &RepositoryId) -> anyhow::Result<Vec<Lock>> {
        Ok(self.locks.lock().unwrap().clone())
    }
}

/// The registry over a migrated pool with a real durable plane, and the bus it emits on.
pub(super) async fn bridge() -> Option<(PgPool, Arc<Bus>, Arc<FakeAuthz>, Service)> {
    let pool = test_pool().await?;
    let dsn = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable".into());
    asyncevents::Plane::new(pool.clone(), dsn).unwrap().migrate().await.unwrap();
    Lore::with_env(login_env()).migrate(&Context::with_db(pool.clone())).await.unwrap();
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


pub(super) fn created(id: &RepositoryId, b: &Branch) -> (String, serde_json::Value) {
    let created = BranchCreated {
        repository: to_hex(id),
        branch: to_hex(&b.id),
        branch_name: b.name.clone(),
        head: to_hex(&b.head),
    };
    (loreevents::BRANCH_CREATED.topic().to_string(), serde_json::to_value(created).unwrap())
}

pub(super) fn pushed(id: &RepositoryId, from: &Branch, to: &Branch, hint: Option<&Hint>) -> (String, serde_json::Value) {
    let pushed = BranchPushed {
        repository: to_hex(id),
        branch: to_hex(&to.id),
        branch_name: to.name.clone(),
        previous_head: to_hex(&from.head),
        head: to_hex(&to.head),
        pushed_by: hint.map(|hint| hint.pushed_by.clone()),
        revision_number: hint.map(|hint| hint.revision_number),
    };
    (loreevents::BRANCH_PUSHED.topic().to_string(), serde_json::to_value(pushed).unwrap())
}

fn deleted(id: &RepositoryId, b: &Branch) -> (String, serde_json::Value) {
    let deleted = BranchDeleted {
        repository: to_hex(id),
        branch: to_hex(&b.id),
        branch_name: b.name.clone(),
        last_head: to_hex(&b.head),
    };
    (loreevents::BRANCH_DELETED.topic().to_string(), serde_json::to_value(deleted).unwrap())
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
    (loreevents::LOCK_CHANGED.topic().to_string(), serde_json::to_value(changed).unwrap())
}

/// Every `lore.*` event of `id` other than `repository_changed`, oldest first, after asserting
/// that `lore.events` holds the same events in the same order: each emit wrote its row.
pub(super) async fn events(pool: &PgPool, id: &RepositoryId) -> Vec<(String, serde_json::Value)> {
    let emitted: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT topic, payload FROM asyncevents.events
         WHERE topic LIKE 'lore.%' AND topic <> $1 AND payload->>'repository' = $2 ORDER BY tie_breaker",
    )
    .bind(loreevents::REPOSITORY_CHANGED.topic())
    .bind(to_hex(id))
    .fetch_all(pool)
    .await
    .unwrap();
    let rows: Vec<(String, serde_json::Value)> =
        sqlx::query_as("SELECT topic, summary FROM lore.events WHERE repository = $1 AND topic <> $2 ORDER BY id")
            .bind(&id[..])
            .bind(loreevents::REPOSITORY_CHANGED.topic())
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(rows, emitted, "lore.events holds exactly the emitted events");
    emitted
}

/// The `lore.events` rows of `id` as `(topic, branch, actor)`, oldest first.
async fn event_rows(pool: &PgPool, id: &RepositoryId) -> Vec<(String, Option<Vec<u8>>, Option<String>)> {
    sqlx::query_as("SELECT topic, branch, actor FROM lore.events WHERE repository = $1 ORDER BY id")
        .bind(&id[..])
        .fetch_all(pool)
        .await
        .unwrap()
}

/// The `locked_at` of each lock of `id`, in microseconds since the Unix epoch.
async fn locked_at(pool: &PgPool, id: &RepositoryId) -> Vec<Option<i64>> {
    sqlx::query_scalar(
        "SELECT (extract(epoch FROM locked_at) * 1000000)::bigint FROM lore.locks WHERE repository = $1 ORDER BY branch, hash",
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
           FROM lore.repositories WHERE id = $1",
    )
    .bind(&id[..])
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The `at` of each `lore.branch_pushed` row of `lore.events`, oldest first, in microseconds.
async fn push_ats(pool: &PgPool, id: &RepositoryId) -> Vec<i64> {
    topic_ats(pool, id, loreevents::BRANCH_PUSHED.topic()).await
}

/// The `at` of each `topic` row of `lore.events`, oldest first, in microseconds.
async fn topic_ats(pool: &PgPool, id: &RepositoryId, topic: &str) -> Vec<i64> {
    sqlx::query_scalar(
        "SELECT (extract(epoch FROM at) * 1000000)::bigint FROM lore.events \
         WHERE repository = $1 AND topic = $2 ORDER BY id",
    )
    .bind(&id[..])
    .bind(topic)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn heads(pool: &PgPool, id: &RepositoryId) -> Vec<(Vec<u8>, String, Vec<u8>)> {
    sqlx::query_as("SELECT branch, name, head FROM lore.branch_heads WHERE repository = $1 ORDER BY branch")
        .bind(&id[..])
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn held(pool: &PgPool, id: &RepositoryId) -> Vec<(Vec<u8>, Vec<u8>, String, String)> {
    sqlx::query_as("SELECT branch, hash, path, owner FROM lore.locks WHERE repository = $1 ORDER BY branch, hash")
        .bind(&id[..])
        .fetch_all(pool)
        .await
        .unwrap()
}

/// Deletes the rows of `ids` (their state cascades), their `lore.events` rows and every
/// `lore.*` event of them.
pub(super) async fn forget_all(pool: &PgPool, ids: &[RepositoryId]) {
    let hex: Vec<String> = ids.iter().map(|id| to_hex(id)).collect();
    let ids: Vec<Vec<u8>> = ids.iter().map(|id| id.to_vec()).collect();
    sqlx::query("DELETE FROM lore.repositories WHERE id = ANY($1)")
        .bind(&ids)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM lore.events WHERE repository = ANY($1)")
        .bind(&ids)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM asyncevents.events WHERE topic LIKE 'lore.%' AND payload->>'repository' = ANY($1)")
        .bind(hex)
        .execute(pool)
        .await
        .unwrap();
}

/// Waits until a backend of this database blocks on a lock running a statement that starts
/// with `statement`.
async fn blocked_on_lock(pool: &PgPool, statement: &str) {
    for _ in 0..1000 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock' AND query LIKE $1 || '%'",
        )
        .bind(statement)
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no backend blocked on a lock running {statement}");
}

const RECONCILE_LOCK: &str = "SELECT id FROM lore.repositories WHERE id = $1 AND granted FOR UPDATE";
const UNREGISTER_DELETE: &str = "DELETE FROM lore.repositories WHERE id = $1 AND granted";

/// A created branch is no `lore.branch_pushed` event, but it is the row's last push: its time
/// and the pusher a hint for its head names, `None` without one.
#[tokio::test]
async fn a_first_sighting_emits_branch_created_only_and_a_repeat_nothing() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else { return };
    let id = fresh_id(&pool).await;
    insert_row(&pool, &id).await;
    let reads = FakeReads::default();
    let (main, dev) = (branch(MAIN, "main", 0xaa), branch(DEV, "dev", 0xbb));
    reads.set_branches(vec![main.clone(), dev.clone()]);

    assert_eq!(reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap(), Reconciled::Applied(2));
    assert_eq!(events(&pool, &id).await, vec![created(&id, &main), created(&id, &dev)], "created only, no push");
    let stored = vec![(MAIN.to_vec(), "main".to_string(), vec![0xaa; 32]), (DEV.to_vec(), "dev".to_string(), vec![0xbb; 32])];
    assert_eq!(heads(&pool, &id).await, stored);

    let created_at = topic_ats(&pool, &id, loreevents::BRANCH_CREATED.topic()).await;
    assert_eq!(last_push(&pool, &id).await, (created_at.last().copied(), None), "a created branch is the last push");

    assert_eq!(reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap(), Reconciled::Applied(0));
    assert_eq!(events(&pool, &id).await.len(), 2, "an unchanged state emits nothing");
    assert_eq!(last_push(&pool, &id).await, (created_at.last().copied(), None), "nor moves the last push");

    let feature = branch([3; 16], "feature", 0xcc);
    let hint = Hint {
        branch: feature.id.clone(),
        revision: feature.head.clone(),
        pushed_by: "p2".into(),
        revision_number: 1,
        arrival: 0,
    };
    reads.set_branches(vec![main.clone(), dev.clone(), feature.clone()]);
    assert_eq!(reconcile(&pool, &bus, &reads, &id, std::slice::from_ref(&hint)).await.unwrap(), Reconciled::Applied(1));
    let want = vec![created(&id, &main), created(&id, &dev), created(&id, &feature)];
    assert_eq!(events(&pool, &id).await, want, "a branch pushed new is created only, its event naming no pusher");
    assert!(push_ats(&pool, &id).await.is_empty(), "no lore.branch_pushed for a new branch");
    let created_at = topic_ats(&pool, &id, loreevents::BRANCH_CREATED.topic()).await;
    assert_eq!(created_at.len(), 3);
    assert_eq!(last_push(&pool, &id).await, (created_at.last().copied(), Some("p2".into())), "its hint names the pusher");
    forget_all(&pool, &[id]).await;
}

#[tokio::test]
async fn a_head_change_emits_one_push_and_a_return_another() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else { return };
    let id = fresh_id(&pool).await;
    insert_row(&pool, &id).await;
    let reads = FakeReads::default();
    let (a, b) = (branch(MAIN, "main", 0xaa), branch(MAIN, "main", 0xbb));
    reads.set_branches(vec![a.clone()]);
    reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.set_branches(vec![b.clone()]);
    assert_eq!(reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap(), Reconciled::Applied(1));
    reads.set_branches(vec![a.clone()]);
    assert_eq!(reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap(), Reconciled::Applied(1));

    let want = vec![created(&id, &a), pushed(&id, &a, &b, None), pushed(&id, &b, &a, None)];
    assert_eq!(events(&pool, &id).await, want, "A to B to A: two pushes, each with its previous head");
    assert_eq!(heads(&pool, &id).await, vec![(MAIN.to_vec(), "main".to_string(), vec![0xaa; 32])]);
    forget_all(&pool, &[id]).await;
}

#[tokio::test]
async fn a_gone_branch_emits_branch_deleted_with_its_last_head() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else { return };
    let id = fresh_id(&pool).await;
    insert_row(&pool, &id).await;
    let reads = FakeReads::default();
    let (main, dev) = (branch(MAIN, "main", 0xaa), branch(DEV, "dev", 0xbb));
    reads.set_branches(vec![main.clone(), dev.clone()]);
    reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap();
    reads.set_branches(vec![main.clone()]);
    assert_eq!(reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap(), Reconciled::Applied(1));

    assert_eq!(events(&pool, &id).await, vec![created(&id, &main), created(&id, &dev), deleted(&id, &dev)]);
    assert_eq!(heads(&pool, &id).await, vec![(MAIN.to_vec(), "main".to_string(), vec![0xaa; 32])]);
    forget_all(&pool, &[id]).await;
}

#[tokio::test]
async fn a_hint_fills_pushed_by_only_when_its_revision_is_the_new_head() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else { return };
    let id = fresh_id(&pool).await;
    insert_row(&pool, &id).await;
    let reads = FakeReads::default();
    let (a, b, c) = (branch(MAIN, "main", 0xaa), branch(MAIN, "main", 0xbb), branch(MAIN, "main", 0xcc));
    reads.set_branches(vec![a.clone()]);
    reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap();

    let matching = Hint {
        branch: MAIN.to_vec(),
        revision: b.head.clone(),
        pushed_by: "p1".into(),
        revision_number: 7,
        arrival: 0,
    };
    reads.set_branches(vec![b.clone()]);
    reconcile(&pool, &bus, &reads, &id, std::slice::from_ref(&matching)).await.unwrap();
    let first = push_ats(&pool, &id).await;
    assert_eq!(last_push(&pool, &id).await, (first.last().copied(), Some("p1".into())), "its time and pusher");
    reads.set_branches(vec![c.clone()]);
    reconcile(&pool, &bus, &reads, &id, std::slice::from_ref(&matching)).await.unwrap();

    let want = vec![created(&id, &a), pushed(&id, &a, &b, Some(&matching)), pushed(&id, &b, &c, None)];
    assert_eq!(events(&pool, &id).await, want, "a hint for an older revision fills nothing");
    let pushes = push_ats(&pool, &id).await;
    assert_eq!(pushes.len(), 2);
    assert_eq!(last_push(&pool, &id).await, (pushes.last().copied(), None), "a push no hint names clears the pusher");
    forget_all(&pool, &[id]).await;
}

#[tokio::test]
async fn a_lock_emits_locked_its_release_unlocked_and_an_owner_change_both() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else { return };
    let id = fresh_id(&pool).await;
    insert_row(&pool, &id).await;
    let reads = FakeReads::default();
    let (mine, theirs) = (lock("p1"), lock("p2"));
    reads.set_locks(vec![mine.clone()]);
    assert_eq!(reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap(), Reconciled::Applied(1));
    reads.set_locks(vec![theirs.clone()]);
    assert_eq!(reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap(), Reconciled::Applied(2));
    assert_eq!(held(&pool, &id).await, vec![(MAIN.to_vec(), HASH.to_vec(), theirs.path.clone(), "p2".to_string())]);
    reads.set_locks(vec![]);
    assert_eq!(reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap(), Reconciled::Applied(1));

    let want = vec![
        lock_changed(&id, &mine, true),
        lock_changed(&id, &mine, false),
        lock_changed(&id, &theirs, true),
        lock_changed(&id, &theirs, false),
    ];
    assert_eq!(events(&pool, &id).await, want, "an owner change releases the old owner's lock first");
    assert!(held(&pool, &id).await.is_empty());
    forget_all(&pool, &[id]).await;
}

/// Two branches pushed in one snapshot: each event names its own hint's pusher, and the row
/// names the pusher of the matching hint with the greatest `arrival`, whatever the order of the
/// slice or of the branches' ids. The stream's own order is proven in `tests/streams.rs`.
#[tokio::test]
async fn the_latest_hint_names_the_last_pusher_of_a_snapshot() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else { return };
    let id = fresh_id(&pool).await;
    insert_row(&pool, &id).await;
    let reads = FakeReads::default();
    let (main, dev) = (branch(MAIN, "main", 0xaa), branch(DEV, "dev", 0xbb));
    reads.set_branches(vec![main.clone(), dev.clone()]);
    reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap();

    let (main2, dev2) = (branch(MAIN, "main", 0xcc), branch(DEV, "dev", 0xdd));
    let hint = |b: &Branch, by: &str, revision_number, arrival| Hint {
        branch: b.id.clone(),
        revision: b.head.clone(),
        pushed_by: by.into(),
        revision_number,
        arrival,
    };
    // MAIN sorts before DEV; each time the slice puts the later arrival first.
    let hints = [hint(&dev2, "p-dev", 5, 1), hint(&main2, "p-main", 4, 0)];
    reads.set_branches(vec![main2.clone(), dev2.clone()]);
    assert_eq!(reconcile(&pool, &bus, &reads, &id, &hints).await.unwrap(), Reconciled::Applied(2));
    let pushes = [pushed(&id, &main, &main2, Some(&hints[1])), pushed(&id, &dev, &dev2, Some(&hints[0]))];
    assert_eq!(events(&pool, &id).await[2..], pushes[..], "each push names its own hint's pusher");
    let at = push_ats(&pool, &id).await;
    assert_eq!(last_push(&pool, &id).await, (at.last().copied(), Some("p-dev".into())), "the later hint wins");

    let (main3, dev3) = (branch(MAIN, "main", 0xee), branch(DEV, "dev", 0xff));
    let hints = [hint(&main3, "p-main", 6, 3), hint(&dev3, "p-dev", 7, 2)];
    reads.set_branches(vec![main3.clone(), dev3.clone()]);
    assert_eq!(reconcile(&pool, &bus, &reads, &id, &hints).await.unwrap(), Reconciled::Applied(2));
    let at = push_ats(&pool, &id).await;
    assert_eq!(at.len(), 4);
    assert_eq!(last_push(&pool, &id).await, (at.last().copied(), Some("p-main".into())), "the later hint wins again");
    forget_all(&pool, &[id]).await;
}

/// The row's last push is written on the transaction that emits the push: a failure later in
/// that transaction leaves it as it was, and the retry writes it with the event's own `at`.
#[tokio::test]
async fn a_failed_reconcile_leaves_the_last_push_with_its_rolled_back_push() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else { return };
    let id = fresh_id(&pool).await;
    insert_row(&pool, &id).await;
    let reads = FakeReads::default();
    let (a, b) = (branch(MAIN, "main", 0xaa), branch(MAIN, "main", 0xbb));
    reads.set_branches(vec![a.clone()]);
    reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap();
    let created = last_push(&pool, &id).await;
    assert!(created.0.is_some(), "the created branch dated the row");
    let hint = Hint {
        branch: MAIN.to_vec(),
        revision: b.head.clone(),
        pushed_by: "p1".into(),
        revision_number: 3,
        arrival: 0,
    };
    reads.set_branches(vec![b.clone()]);
    reads.set_locks(vec![Lock { branch: vec![1; 3], ..lock("p1") }]);
    let hints = std::slice::from_ref(&hint);
    reconcile(&pool, &bus, &reads, &id, hints).await.expect_err("a lock on a 3-byte branch id breaks its CHECK");
    assert!(push_ats(&pool, &id).await.is_empty(), "the push rolled back");
    assert_eq!(last_push(&pool, &id).await, created, "and the last push with it");

    reads.set_locks(vec![]);
    reconcile(&pool, &bus, &reads, &id, hints).await.unwrap();
    let pushes = push_ats(&pool, &id).await;
    assert_eq!(pushes.len(), 1);
    assert_eq!(last_push(&pool, &id).await, (pushes.first().copied(), Some("p1".into())));
    forget_all(&pool, &[id]).await;
}

#[tokio::test]
async fn a_pending_or_absent_repository_reads_nothing_and_emits_nothing() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else { return };
    let (pending, absent) = (fresh_id(&pool).await, fresh_id(&pool).await);
    insert_pending(&pool, &pending, "p1").await;
    let reads = FakeReads::default();
    reads.set_branches(vec![branch(MAIN, "main", 0xaa)]);
    reads.hang.store(true, Ordering::SeqCst);

    for id in [pending, absent] {
        assert_eq!(reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap(), Reconciled::Absent, "no read: it would hang");
        assert!(events(&pool, &id).await.is_empty());
        assert!(heads(&pool, &id).await.is_empty());
    }
    forget_all(&pool, &[pending, absent]).await;
}

#[tokio::test]
async fn a_failure_after_an_emit_rolls_back_the_state_and_the_emits() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else { return };
    let id = fresh_id(&pool).await;
    insert_row(&pool, &id).await;
    let reads = FakeReads::default();
    reads.set_branches(vec![branch(MAIN, "main", 0xaa)]);
    let malformed = Lock {
        branch: vec![1; 3],
        ..lock("p1")
    };
    reads.set_locks(vec![malformed]);
    reconcile(&pool, &bus, &reads, &id, &[]).await.expect_err("a lock on a 3-byte branch id breaks its CHECK");
    assert!(events(&pool, &id).await.is_empty(), "the branch_created emitted before the failure rolled back");
    assert!(event_rows(&pool, &id).await.is_empty(), "its lore.events row rolled back with it");
    assert!(heads(&pool, &id).await.is_empty());

    reads.set_locks(vec![]);
    reads.hang.store(true, Ordering::SeqCst);
    let past = reconcile_within(&pool, &bus, &reads, &id, &[], Duration::ZERO).await;
    assert!(past.expect_err("a read past its deadline fails").to_string().contains("deadline"));
    reads.hang.store(false, Ordering::SeqCst);
    assert_eq!(reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap(), Reconciled::Applied(1), "the row lock was released");
    forget_all(&pool, &[id]).await;
}

#[tokio::test]
async fn two_reconciles_racing_on_one_change_emit_once() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else { return };
    let id = fresh_id(&pool).await;
    insert_row(&pool, &id).await;
    let reads = Arc::new(FakeReads::default());
    let (a, b) = (branch(MAIN, "main", 0xaa), branch(MAIN, "main", 0xbb));
    reads.set_branches(vec![a.clone()]);
    reconcile(&pool, &bus, &*reads, &id, &[]).await.unwrap();

    reads.set_branches(vec![b.clone()]);
    let (entered, release) = reads.park();
    let first = tokio::spawn({
        let (pool, bus, reads) = (pool.clone(), bus.clone(), reads.clone());
        async move { reconcile(&pool, &bus, &*reads, &id, &[]).await.unwrap() }
    });
    entered.notified().await;
    let second = tokio::spawn({
        let (pool, bus, reads) = (pool.clone(), bus.clone(), reads.clone());
        async move { reconcile(&pool, &bus, &*reads, &id, &[]).await.unwrap() }
    });
    blocked_on_lock(&pool, RECONCILE_LOCK).await;
    release.notify_one();

    assert_eq!(first.await.unwrap(), Reconciled::Applied(1));
    assert_eq!(second.await.unwrap(), Reconciled::Applied(0), "it read after the first committed");
    assert_eq!(events(&pool, &id).await, vec![created(&id, &a), pushed(&id, &a, &b, None)]);
    forget_all(&pool, &[id]).await;
}

#[tokio::test]
async fn a_newer_snapshot_waiting_on_the_row_lock_commits_after_the_older_one() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else { return };
    let id = fresh_id(&pool).await;
    insert_row(&pool, &id).await;
    let reads = Arc::new(FakeReads::default());
    let (a, b) = (branch(MAIN, "main", 0xaa), branch(MAIN, "main", 0xbb));

    reads.set_branches(vec![a.clone()]);
    let (entered, release) = reads.park();
    let older = tokio::spawn({
        let (pool, bus, reads) = (pool.clone(), bus.clone(), reads.clone());
        async move { reconcile(&pool, &bus, &*reads, &id, &[]).await.unwrap() }
    });
    entered.notified().await;
    reads.set_branches(vec![b.clone()]);
    let newer = tokio::spawn({
        let (pool, bus, reads) = (pool.clone(), bus.clone(), reads.clone());
        async move { reconcile(&pool, &bus, &*reads, &id, &[]).await.unwrap() }
    });
    blocked_on_lock(&pool, RECONCILE_LOCK).await;
    release.notify_one();

    assert_eq!(older.await.unwrap(), Reconciled::Applied(1));
    assert_eq!(newer.await.unwrap(), Reconciled::Applied(1));
    assert_eq!(events(&pool, &id).await, vec![created(&id, &a), pushed(&id, &a, &b, None)], "never rewound to A");
    assert_eq!(heads(&pool, &id).await, vec![(MAIN.to_vec(), "main".to_string(), vec![0xbb; 32])]);
    forget_all(&pool, &[id]).await;
}

#[tokio::test]
async fn an_unregister_during_a_reconcile_waits_and_leaves_no_state_or_later_events() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, fake, svc)) = bridge().await else { return };
    let id = fresh_id(&pool).await;
    insert_row(&pool, &id).await;
    fake.holds_globally("p3", &["owner"]);
    let reads = Arc::new(FakeReads::default());
    let main = branch(MAIN, "main", 0xaa);
    reads.set_branches(vec![main.clone()]);
    reads.set_locks(vec![lock("p1")]);

    let (entered, release) = reads.park();
    let running = tokio::spawn({
        let (pool, bus, reads) = (pool.clone(), bus.clone(), reads.clone());
        async move { reconcile(&pool, &bus, &*reads, &id, &[]).await.unwrap() }
    });
    entered.notified().await;
    let svc = Arc::new(svc);
    let unregister = tokio::spawn({
        let svc = svc.clone();
        async move { svc.unregister(player("p3"), id.to_vec()).await }
    });
    blocked_on_lock(&pool, UNREGISTER_DELETE).await;
    release.notify_one();

    assert_eq!(running.await.unwrap(), Reconciled::Applied(2));
    unregister.await.unwrap().unwrap();
    assert!(heads(&pool, &id).await.is_empty(), "the delete cascaded the state away");
    assert!(held(&pool, &id).await.is_empty());
    let all: Vec<String> = sqlx::query_scalar(
        "SELECT topic FROM asyncevents.events WHERE payload->>'repository' = $1 ORDER BY tie_breaker",
    )
    .bind(to_hex(&id))
    .fetch_all(&pool)
    .await
    .unwrap();
    let order = vec!["lore.branch_created", "lore.lock_changed", "lore.repository_changed"];
    assert_eq!(all, order, "the reconcile committed before the unregister");

    assert_eq!(reconcile(&pool, &bus, &*reads, &id, &[]).await.unwrap(), Reconciled::Absent);
    assert_eq!(events(&pool, &id).await.len(), 2, "nothing after the unregister");
    forget_all(&pool, &[id]).await;
}

#[tokio::test]
async fn each_event_row_names_its_branch_and_actor() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, fake, svc)) = bridge().await else { return };
    let id = fresh_id(&pool).await;
    insert_row(&pool, &id).await;
    let reads = FakeReads::default();
    let (a, b) = (branch(MAIN, "main", 0xaa), branch(MAIN, "main", 0xbb));
    reads.set_branches(vec![a.clone(), branch(DEV, "dev", 0xcc)]);
    reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap();
    let hint =
        Hint { branch: MAIN.to_vec(), revision: b.head.clone(), pushed_by: "p1".into(), revision_number: 2, arrival: 0 };
    reads.set_branches(vec![b.clone()]);
    reads.set_locks(vec![lock("p2")]);
    reconcile(&pool, &bus, &reads, &id, std::slice::from_ref(&hint)).await.unwrap();
    fake.holds_globally("p3", &["owner"]);
    svc.unregister(player("p3"), id.to_vec()).await.unwrap();

    let some = |s: &str| Some(s.to_string());
    let want = vec![
        ("lore.branch_created".to_string(), Some(MAIN.to_vec()), None),
        ("lore.branch_created".to_string(), Some(DEV.to_vec()), None),
        ("lore.branch_pushed".to_string(), Some(MAIN.to_vec()), some("p1")),
        ("lore.branch_deleted".to_string(), Some(DEV.to_vec()), None),
        ("lore.lock_changed".to_string(), Some(MAIN.to_vec()), some("p2")),
        ("lore.repository_changed".to_string(), None, some("p3")),
    ];
    assert_eq!(event_rows(&pool, &id).await, want, "the unregister's row outlives the repository's");
    forget_all(&pool, &[id]).await;
}

#[tokio::test]
async fn locked_at_follows_the_query_answer() {
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else { return };
    let id = fresh_id(&pool).await;
    insert_row(&pool, &id).await;
    let reads = FakeReads::default();
    let (first, later) = (1_700_000_000_123_456, 1_700_000_100_000_001);
    reads.set_locks(vec![Lock { locked_at: Some(first), ..lock("p1") }]);
    assert_eq!(reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap(), Reconciled::Applied(1));
    assert_eq!(locked_at(&pool, &id).await, vec![Some(first)]);
    assert_eq!(
        reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(0),
        "the stored time reads back exactly, so an unchanged lock is unchanged"
    );

    reads.set_locks(vec![Lock { locked_at: Some(later), ..lock("p1") }]);
    assert_eq!(reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap(), Reconciled::Applied(2), "a release and a new lock");
    assert_eq!(locked_at(&pool, &id).await, vec![Some(later)]);
    reads.set_locks(vec![lock("p1")]);
    reconcile(&pool, &bus, &reads, &id, &[]).await.unwrap();
    assert_eq!(locked_at(&pool, &id).await, vec![None], "Lore sent no time");
    forget_all(&pool, &[id]).await;
}
