//! The bridge's streams and sweep against the fake loreserver on loopback, over live Postgres:
//! a stream reconciles once its headers arrived, hints coalesce and carry the pusher, pushes on two
//! branches each keep their pusher, a push heard writes the repository's last push (the later one
//! wins, a failed write leaves the stream open), a stream reconcile that succeeds drops the pushes it
//! committed, a push listed only after its event (an existing branch, a new one, or one first listed
//! at its creation head) names its pusher through a later reconcile, rechecks stop after their cap
//! and a push older than the hold is dropped and hidden from the sweep, the sweep catches a dropped event, names the pusher of a push whose hinted reconcile is backed
//! off or still reading, opens a new repository's stream and closes an unregistered one's, a complete sweep is
//! recorded in the readiness, and a refused setup costs one mint and ends the sweep at its first
//! repository; the board shows each stream's opens and last error, drops a closed stream and
//! empties when the streams drop. Each test's sweep is scoped to its own repositories. Waits poll for a state with a
//! ceiling; none races a clock.

use super::bridge_config::{bridge_vars, config_of};
use super::fake_lore::{wire_branch, FakeLore};
use super::reconcile::{bridge, created, created_new, events as all_events, first_pushed, last_push, pushed};
use super::token_cache::{token, Mint};
use super::*;
use crate::bridge::BridgeConfig;
use crate::client::LoreClient;
use crate::leader::Health;
use crate::reconcile::{Branch, Hint};
use crate::streams::{StreamBoard, Streams};
use crate::token::{is_setup_error, TokenCache};
use bus::Bus;
use lore_wire::lore::notification::{event, BranchPushed as WirePushed, Event, ResourceLocked};

const MAIN: [u8; 16] = [1; 16];
const SIDE: [u8; 16] = [2; 16];

struct Rig {
    pool: PgPool,
    bus: Arc<Bus>,
    fake: FakeLore,
    config: BridgeConfig,
}

async fn rig() -> Option<Rig> {
    let (pool, bus, _, _) = bridge().await?;
    let fake = FakeLore::default();
    let addr = fake.serve(None).await;
    let config = config_of(&bridge_vars(&format!("http://{addr}"))).unwrap().unwrap();
    Some(Rig {
        pool,
        bus,
        fake,
        config,
    })
}

impl Rig {
    /// Streams scoped to `ids`, over a client whose token cache asks `mint`.
    fn streams(&self, mint: Arc<Mint>, ids: &[RepositoryId]) -> Streams {
        self.streams_on(mint, ids, Arc::default())
    }

    /// `streams` showing on `board`.
    fn streams_on(&self, mint: Arc<Mint>, ids: &[RepositoryId], board: Arc<StreamBoard>) -> Streams {
        let tokens = Arc::new(TokenCache::new(mint, &self.config));
        let lore = LoreClient::new(&self.config, tokens).unwrap();
        // A recheck for an unmatched push waits an hour unless a test sets it, so no reconcile count
        // races it.
        Streams::new(self.pool.clone(), self.bus.clone(), lore, board)
            .scoped(ids.iter().copied())
            .first_recheck(Duration::from_secs(3600))
    }

    fn set_head(&self, head: u8) {
        self.fake.state.lock().unwrap().branches = vec![wire_branch(&MAIN, "main", &[head; 32])];
    }

    fn set_heads(&self, main: u8, side: u8) {
        self.fake.state.lock().unwrap().branches = vec![
            wire_branch(&MAIN, "main", &[main; 32]),
            wire_branch(&SIDE, "side", &[side; 32]),
        ];
    }

    /// The next `BranchList` parks: the first is notified once it entered, the second releases it.
    fn hold_branch_list(&self) -> (Arc<Notify>, Arc<Notify>) {
        let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        self.fake.state.lock().unwrap().hold_branch_list = Some((entered.clone(), release.clone()));
        (entered, release)
    }

    /// The `BranchList` calls of `id` the fake saw.
    fn branch_lists(&self, id: &RepositoryId) -> usize {
        self.fake
            .seen()
            .iter()
            .filter(|s| s.method == "BranchList" && s.partition.as_deref() == Some(&id[..]))
            .count()
    }
}

/// [`all_events`] after asserting that every head change carries no revisions and is truncated: the
/// fake loreserver's `RevisionList` knows none of these heads, so each walk fails. The flag is then
/// cleared, so the events compare with the reconcile tests' helpers.
async fn events(pool: &PgPool, id: &RepositoryId) -> Vec<(String, serde_json::Value)> {
    let mut all = all_events(pool, id).await;
    for (topic, payload) in &mut all {
        let walked = topic == lorehubevents::BRANCH_PUSHED.topic()
            || (topic == lorehubevents::BRANCH_CREATED.topic() && payload["seeded"] == false);
        if walked {
            assert_eq!(
                payload["revisions"],
                serde_json::json!([]),
                "{topic}: the fake knows no revision"
            );
            assert_eq!(
                payload["revisions_truncated"], true,
                "{topic}: a failed walk is truncated"
            );
            payload["revisions_truncated"] = false.into();
        }
    }
    all
}

fn main_at(head: u8) -> Branch {
    Branch {
        id: MAIN.to_vec(),
        name: "main".into(),
        head: vec![head; 32],
        fork_point: None,
    }
}

fn side_at(head: u8) -> Branch {
    Branch {
        id: SIDE.to_vec(),
        name: "side".into(),
        head: vec![head; 32],
        fork_point: None,
    }
}

/// The stream's report that `by` pushed revision `number` of `head` to `branch`.
fn push_event(id: &RepositoryId, branch: &[u8; 16], head: u8, by: &str, number: u64) -> Event {
    Event {
        repository: id.to_vec().into(),
        event: Some(event::Event::BranchPushed(WirePushed {
            revision: vec![head; 32].into(),
            revision_number: number,
            branch: branch.to_vec().into(),
            user_id: by.into(),
        })),
        ..Default::default()
    }
}

fn push_hint(branch: &[u8; 16], head: u8, by: &str, number: u64) -> Hint {
    Hint {
        branch: branch.to_vec(),
        revision: vec![head; 32],
        pushed_by: by.into(),
        revision_number: number,
    }
}

fn lock_event(id: &RepositoryId) -> Event {
    Event {
        repository: id.to_vec().into(),
        event: Some(event::Event::ResourceLocked(ResourceLocked {
            user_id: "ana".into(),
            ..Default::default()
        })),
        ..Default::default()
    }
}

/// Polls `ready` every 10 ms; a state not reached in 10 s fails the test.
async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never reached: {what}");
}

#[tokio::test]
async fn a_stream_reconciles_only_once_its_headers_arrived() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    let hold = Arc::new(Notify::new());
    rig.fake.state.lock().unwrap().hold_subscribe = Some(hold.clone());
    let mut streams = rig.streams(Mint::answering(vec![token("t1")]), &[id]);
    streams.open(id);
    let activity = streams.activity(&id).unwrap();

    until("the Subscribe reached the fake", || {
        rig.fake.seen().iter().any(|s| s.method == "Subscribe")
    })
    .await;
    // Room for a reconcile that does not wait for the headers to show itself; the pass below does
    // not depend on it.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(rig.branch_lists(&id), 0, "no reconcile while the headers are held");
    hold.notify_one();
    until("the reconcile of the open", || activity.reconciles() == 1).await;
    let lists: Vec<usize> = rig
        .fake
        .seen()
        .iter()
        .filter(|s| s.method == "BranchList")
        .map(|s| s.answered)
        .collect();
    assert_eq!(
        lists,
        vec![1],
        "one reconcile, after the Subscribe answered its headers"
    );
    assert_eq!(events(&rig.pool, &id).await, vec![created(&id, &main_at(0xaa))]);
    drop(streams);
}

#[tokio::test]
async fn hints_coalesce_into_one_reconcile_and_a_push_names_its_pusher() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    let mut streams = rig.streams(Mint::answering(vec![token("t1")]), &[id]);
    streams.open(id);
    let activity = streams.activity(&id).unwrap();
    until("the reconcile of the open", || activity.reconciles() == 1).await;

    // The first hint's reconcile parks inside BranchList; three more hints arrive meanwhile.
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    rig.fake.state.lock().unwrap().hold_branch_list = Some((entered.clone(), release.clone()));
    rig.fake.publish(lock_event(&id));
    entered.notified().await;
    for _ in 0..3 {
        rig.fake.publish(lock_event(&id));
    }
    until("four hints heard", || activity.hints() == 4).await;
    release.notify_one();
    until("the parked reconcile and one for the three after it", || {
        activity.reconciles() == 3 && !activity.pending()
    })
    .await;

    // A push hint whose revision is the new head names the pusher; it runs after any reconcile
    // still queued, so an uncoalesced queue would show here as more BranchList calls.
    rig.set_head(0xbb);
    let push = Event {
        repository: id.to_vec().into(),
        event: Some(event::Event::BranchPushed(WirePushed {
            revision: vec![0xbb; 32].into(),
            revision_number: 7,
            branch: MAIN.to_vec().into(),
            user_id: "ana".into(),
        })),
        ..Default::default()
    };
    rig.fake.publish(push);
    until("the push hint's reconcile", || activity.reconciles() == 4).await;
    assert_eq!(activity.held_pushes(), 0, "the push's reconcile dropped it");
    let hint = push_hint(&MAIN, 0xbb, "ana", 7);
    let want = vec![
        created(&id, &main_at(0xaa)),
        pushed(&id, &main_at(0xaa), &main_at(0xbb), Some(&hint)),
    ];
    assert_eq!(events(&rig.pool, &id).await, want);
    assert_eq!(
        rig.branch_lists(&id),
        4,
        "the open, the parked hint, the three coalesced, the push"
    );
    drop(streams);
}

#[tokio::test]
async fn pushes_on_two_branches_before_one_reconcile_each_name_their_pusher() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_heads(0xaa, 0xaa);
    let mut streams = rig.streams(Mint::answering(vec![token("t1")]), &[id]);
    streams.open(id);
    let activity = streams.activity(&id).unwrap();
    until("the reconcile of the open", || activity.reconciles() == 1).await;

    // A lock event's reconcile parks inside BranchList while a push on each branch arrives.
    let (entered, release) = rig.hold_branch_list();
    rig.fake.publish(lock_event(&id));
    entered.notified().await;
    rig.fake.publish(push_event(&id, &MAIN, 0xbb, "ana", 7));
    rig.fake.publish(push_event(&id, &SIDE, 0xcc, "bob", 9));
    until("three hints heard", || activity.hints() == 3).await;
    // The parked one reads the old heads; the next one, which holds both pushes, parks until the
    // heads moved, so it alone commits both.
    let (entered, next) = rig.hold_branch_list();
    release.notify_one();
    entered.notified().await;
    rig.set_heads(0xbb, 0xcc);
    next.notify_one();
    until("the reconcile of both pushes", || {
        activity.reconciles() == 3 && !activity.pending()
    })
    .await;

    let want = vec![
        created(&id, &main_at(0xaa)),
        created(&id, &side_at(0xaa)),
        pushed(
            &id,
            &main_at(0xaa),
            &main_at(0xbb),
            Some(&push_hint(&MAIN, 0xbb, "ana", 7)),
        ),
        pushed(
            &id,
            &side_at(0xaa),
            &side_at(0xcc),
            Some(&push_hint(&SIDE, 0xcc, "bob", 9)),
        ),
    ];
    assert_eq!(events(&rig.pool, &id).await, want);
    assert_eq!(
        last_push(&rig.pool, &id).await.1.as_deref(),
        Some("bob"),
        "the push heard last is the last push"
    );
    drop(streams);
}

/// A push event's last push is written before the reconcile it asks for, so the row is written once
/// that reconcile counted; the reconcile of the open leaves it `NULL`, and the later of two pushes
/// wins.
#[tokio::test]
async fn a_heard_push_writes_the_last_push_and_the_later_one_wins() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    let mut streams = rig.streams(Mint::answering(vec![token("t1")]), &[id]);
    streams.open(id);
    let activity = streams.activity(&id).unwrap();
    until("the reconcile of the open", || activity.reconciles() == 1).await;
    assert_eq!(
        last_push(&rig.pool, &id).await,
        (None, None),
        "a first sighting is no last push"
    );

    rig.fake.publish(push_event(&id, &MAIN, 0xbb, "ana", 2));
    until("the first push's reconcile", || activity.reconciles() == 2).await;
    let (first, by) = last_push(&rig.pool, &id).await;
    assert_eq!(
        (first.is_some(), by.as_deref()),
        (true, Some("ana")),
        "the push heard is the last push"
    );

    rig.fake.publish(push_event(&id, &SIDE, 0xcc, "bob", 3));
    until("the second push's reconcile", || activity.reconciles() == 3).await;
    let (second, by) = last_push(&rig.pool, &id).await;
    assert_eq!(by.as_deref(), Some("bob"), "the later push wins");
    assert!(second >= first, "and dates the row");
    drop(streams);
}

/// A last push Postgres refuses (a NUL in the user id) is logged and dropped; its reconcile still
/// runs, the stream stays open and the next push is written.
#[tokio::test]
async fn a_failed_last_push_write_leaves_the_stream_open() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    let mut streams = rig.streams(Mint::answering(vec![token("t1")]), &[id]);
    streams.open(id);
    let activity = streams.activity(&id).unwrap();
    until("the reconcile of the open", || activity.reconciles() == 1).await;

    rig.fake.publish(push_event(&id, &MAIN, 0xbb, "a\0b", 2));
    until("the refused push's reconcile", || activity.reconciles() == 2).await;
    assert_eq!(
        last_push(&rig.pool, &id).await,
        (None, None),
        "the refused write left the row"
    );
    rig.fake.publish(push_event(&id, &MAIN, 0xcc, "ana", 3));
    until("the next push's reconcile", || activity.reconciles() == 3).await;
    assert_eq!(
        last_push(&rig.pool, &id).await.1.as_deref(),
        Some("ana"),
        "the loops went on"
    );
    assert_eq!((activity.is_open(), activity.opens()), (true, 1), "never reopened");
    drop(streams);
}

#[tokio::test]
async fn a_sweep_while_the_hinted_reconcile_backs_off_names_the_pusher() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    // The hinted retry waits an hour, so the sweep below runs before it without racing a clock.
    let mut streams = rig
        .streams(Mint::answering(vec![token("t1")]), &[id])
        .first_retry(Duration::from_secs(3600));
    streams.open(id);
    let activity = streams.activity(&id).unwrap();
    until("the reconcile of the open", || activity.reconciles() == 1).await;

    // The push's reconcile fails and backs off, keeping the push for its retry.
    rig.fake.state.lock().unwrap().fail_branch_list = 1;
    rig.set_head(0xbb);
    rig.fake.publish(push_event(&id, &MAIN, 0xbb, "ana", 7));
    until("the hinted reconcile failed", || {
        rig.fake.state.lock().unwrap().fail_branch_list == 0
    })
    .await;
    until("the push kept for the retry", || activity.held_pushes() == 1).await;

    streams.sweep().await.unwrap();
    assert_eq!(
        rig.branch_lists(&id),
        3,
        "the open, the failed hinted reconcile, the sweep"
    );
    let want = vec![
        created(&id, &main_at(0xaa)),
        pushed(
            &id,
            &main_at(0xaa),
            &main_at(0xbb),
            Some(&push_hint(&MAIN, 0xbb, "ana", 7)),
        ),
    ];
    assert_eq!(
        events(&rig.pool, &id).await,
        want,
        "the sweep committed the push with its pusher"
    );
    assert_eq!(
        activity.held_pushes(),
        0,
        "the sweep's listing matched the push, so it drops it"
    );
    drop(streams);
}

#[tokio::test]
async fn a_retried_reconcile_that_succeeds_drops_the_push() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    // A zero backoff retries at once, so nothing below waits on a clock.
    let mut streams = rig
        .streams(Mint::answering(vec![token("t1")]), &[id])
        .first_retry(Duration::ZERO);
    streams.open(id);
    let activity = streams.activity(&id).unwrap();
    until("the reconcile of the open", || activity.reconciles() == 1).await;

    // The push's reconcile fails once; its retry commits the push and drops it.
    rig.fake.state.lock().unwrap().fail_branch_list = 1;
    rig.set_head(0xbb);
    rig.fake.publish(push_event(&id, &MAIN, 0xbb, "ana", 7));
    until("the retried reconcile of the push", || {
        activity.reconciles() == 2 && !activity.pending()
    })
    .await;
    assert_eq!(
        rig.fake.state.lock().unwrap().fail_branch_list,
        0,
        "the first reconcile of the push failed"
    );

    assert_eq!(activity.held_pushes(), 0, "the successful retry dropped the push");
    let want = vec![
        created(&id, &main_at(0xaa)),
        pushed(
            &id,
            &main_at(0xaa),
            &main_at(0xbb),
            Some(&push_hint(&MAIN, 0xbb, "ana", 7)),
        ),
    ];
    assert_eq!(events(&rig.pool, &id).await, want, "one push event, naming its pusher");
    drop(streams);
}

/// Loreserver lists a push only after its event: the push's reconcile still lists the old head and
/// holds the push, and a recheck that lists the new head names the pusher.
#[tokio::test]
async fn a_push_listed_after_its_event_names_its_pusher() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    let mut streams = rig
        .streams(Mint::answering(vec![token("t1")]), &[id])
        .first_recheck(Duration::from_millis(200));
    streams.open(id);
    let activity = streams.activity(&id).unwrap();
    until("the reconcile of the open", || activity.reconciles() == 1).await;

    rig.fake.publish(push_event(&id, &MAIN, 0xbb, "ana", 7));
    until("the push's reconcile on the old head", || activity.reconciles() >= 2).await;
    assert_eq!(activity.held_pushes(), 1, "the unmatched push stays held");
    rig.set_head(0xbb);
    until("a recheck on the new head", || activity.held_pushes() == 0).await;

    let want = vec![
        created(&id, &main_at(0xaa)),
        pushed(
            &id,
            &main_at(0xaa),
            &main_at(0xbb),
            Some(&push_hint(&MAIN, 0xbb, "ana", 7)),
        ),
    ];
    assert_eq!(events(&rig.pool, &id).await, want, "the push names its pusher");
    drop(streams);
}

/// A new branch whose push event comes before any listing shows the branch is created naming the
/// pusher once the listing shows it at the pushed head.
#[tokio::test]
async fn a_branch_listed_after_its_push_event_is_created_naming_its_pusher() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    let mut streams = rig
        .streams(Mint::answering(vec![token("t1")]), &[id])
        .first_recheck(Duration::from_millis(200));
    streams.open(id);
    let activity = streams.activity(&id).unwrap();
    until("the reconcile of the open", || activity.reconciles() == 1).await;

    rig.fake.publish(push_event(&id, &SIDE, 0xcc, "bob", 3));
    until("the push's reconcile without the branch", || activity.reconciles() >= 2).await;
    assert_eq!(activity.held_pushes(), 1, "the unmatched push stays held");
    rig.set_heads(0xaa, 0xcc);
    until("a recheck listing the branch", || activity.held_pushes() == 0).await;

    let want = vec![
        created(&id, &main_at(0xaa)),
        created_new(&id, &side_at(0xcc), Some("bob")),
    ];
    assert_eq!(
        events(&rig.pool, &id).await,
        want,
        "the branch is created naming its pusher"
    );
    drop(streams);
}

/// A push heard before loreserver lists its new branch stays held while the listing shows the branch
/// at its creation head, and names its pusher, as the branch's first push, once the listing shows it.
#[tokio::test]
async fn a_push_heard_before_its_branch_is_listed_names_its_pusher_after_the_creation_head() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    let mut streams = rig.streams(Mint::answering(vec![token("t1")]), &[id]);
    streams.open(id);
    let activity = streams.activity(&id).unwrap();
    until("the reconcile of the open", || activity.reconciles() == 1).await;

    rig.fake.publish(push_event(&id, &SIDE, 0xcc, "bob", 3));
    until("the push's reconcile without the branch", || activity.reconciles() >= 2).await;
    rig.set_heads(0xaa, 0xbb);
    rig.fake.publish(lock_event(&id));
    until("a reconcile listing the creation head", || activity.reconciles() == 3).await;
    assert_eq!(
        activity.held_pushes(),
        1,
        "the push stays held past a listing of another head"
    );
    rig.set_heads(0xaa, 0xcc);
    rig.fake.publish(lock_event(&id));
    until("a reconcile listing the pushed head", || activity.reconciles() == 4).await;
    assert_eq!(activity.held_pushes(), 0, "the reconcile that used the push drops it");

    let want = vec![
        created(&id, &main_at(0xaa)),
        created_new(&id, &side_at(0xbb), None),
        first_pushed(
            &id,
            &side_at(0xbb),
            &side_at(0xcc),
            Some(&push_hint(&SIDE, 0xcc, "bob", 3)),
        ),
    ];
    assert_eq!(events(&rig.pool, &id).await, want, "the first push names its pusher");
    drop(streams);
}

/// A held push older than the hold is not offered to the sweep and the next stream reconcile drops it.
#[tokio::test]
async fn a_push_older_than_the_hold_is_hidden_from_the_sweep_and_dropped() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    let mut streams = rig
        .streams(Mint::answering(vec![token("t1")]), &[id])
        .hold(Duration::from_millis(200));
    streams.open(id);
    let activity = streams.activity(&id).unwrap();
    until("the reconcile of the open", || activity.reconciles() == 1).await;

    rig.fake.publish(push_event(&id, &MAIN, 0xbb, "ana", 7));
    until("the push's reconcile on the old head", || activity.reconciles() >= 2).await;
    assert_eq!(activity.held_pushes(), 1, "the unmatched push stays held");
    tokio::time::sleep(Duration::from_millis(300)).await;
    rig.set_head(0xbb);
    streams.sweep().await.unwrap();
    let want = vec![
        created(&id, &main_at(0xaa)),
        pushed(&id, &main_at(0xaa), &main_at(0xbb), None),
    ];
    assert_eq!(
        events(&rig.pool, &id).await,
        want,
        "the sweep is not offered the stale push"
    );
    assert_eq!(
        activity.held_pushes(),
        0,
        "the sweep's committed reconcile drops the stale push"
    );
    drop(streams);
}

/// A sweep that commits a pushed head while the stream's reconcile of that push is parked in its
/// read names the pusher, as the branch's first push: the stream's reconcile reads a copy of the held
/// push and leaves it for the sweep, and its own commit after the sweep's emits nothing more.
#[tokio::test]
async fn a_sweep_committing_a_push_before_the_stream_reconcile_names_its_pusher() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    let mut streams = rig.streams(Mint::answering(vec![token("t1")]), &[id]);
    streams.open(id);
    let activity = streams.activity(&id).unwrap();
    until("the reconcile of the open", || activity.reconciles() == 1).await;
    rig.set_heads(0xaa, 0xbb);
    rig.fake.publish(lock_event(&id));
    until("a reconcile creating the branch with no pusher", || {
        activity.reconciles() == 2
    })
    .await;

    let (entered, release) = rig.hold_branch_list();
    rig.set_heads(0xaa, 0xcc);
    rig.fake.publish(push_event(&id, &SIDE, 0xcc, "bob", 3));
    entered.notified().await;
    streams.sweep().await.unwrap();
    let want = vec![
        created(&id, &main_at(0xaa)),
        created_new(&id, &side_at(0xbb), None),
        first_pushed(
            &id,
            &side_at(0xbb),
            &side_at(0xcc),
            Some(&push_hint(&SIDE, 0xcc, "bob", 3)),
        ),
    ];
    assert_eq!(
        events(&rig.pool, &id).await,
        want,
        "the sweep's first push names its pusher"
    );
    assert_eq!(activity.held_pushes(), 0, "the sweep's listing matched the push");

    release.notify_one();
    until("the parked stream reconcile", || activity.reconciles() == 3).await;
    assert_eq!(
        events(&rig.pool, &id).await,
        want,
        "the stream's reconcile adds nothing"
    );
    drop(streams);
}

/// A push the listing never shows gets at most `RECHECKS` rechecks, and stays held after them, so a
/// later reconcile that lists it still names its pusher.
#[tokio::test]
async fn rechecks_stop_at_their_cap_and_the_push_stays_held() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    let first = Duration::from_millis(20);
    let mut streams = rig
        .streams(Mint::answering(vec![token("t1")]), &[id])
        .first_recheck(first);
    streams.open(id);
    let activity = streams.activity(&id).unwrap();
    until("the reconcile of the open", || activity.reconciles() == 1).await;

    let capped = 2 + crate::streams::RECHECKS as usize;
    rig.fake.publish(push_event(&id, &MAIN, 0xbb, "ana", 7));
    until("the push's reconcile and its rechecks", || {
        activity.reconciles() == capped
    })
    .await;
    tokio::time::sleep(first * 2u32.pow(crate::streams::RECHECKS + 1)).await;
    assert_eq!(activity.reconciles(), capped, "no recheck past the cap");
    assert_eq!(activity.held_pushes(), 1, "the push stays held");

    rig.set_head(0xbb);
    rig.fake.publish(lock_event(&id));
    until("a reconcile on the pushed head", || activity.reconciles() == capped + 1).await;
    let want = vec![
        created(&id, &main_at(0xaa)),
        pushed(
            &id,
            &main_at(0xaa),
            &main_at(0xbb),
            Some(&push_hint(&MAIN, 0xbb, "ana", 7)),
        ),
    ];
    assert_eq!(events(&rig.pool, &id).await, want, "the push names its pusher");
    drop(streams);
}

#[tokio::test]
async fn the_sweep_catches_a_dropped_event() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    let mut streams = rig.streams(Mint::answering(vec![token("t1")]), &[id]);
    streams.sweep().await.unwrap();
    let activity = streams.activity(&id).unwrap();
    until("the reconcile of the open", || activity.reconciles() == 1).await;

    // The head moves and loreserver drops the event: only the sweep sees it.
    rig.set_head(0xbb);
    assert_eq!(events(&rig.pool, &id).await, vec![created(&id, &main_at(0xaa))]);
    streams.sweep().await.unwrap();
    let want = vec![
        created(&id, &main_at(0xaa)),
        pushed(&id, &main_at(0xaa), &main_at(0xbb), None),
    ];
    assert_eq!(events(&rig.pool, &id).await, want);
    assert_eq!(activity.hints(), 0, "no stream event told of the push");
    drop(streams);
}

#[tokio::test]
async fn the_sweep_picks_up_a_new_repository() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let (old, new) = (inserted.fresh().await, inserted.fresh().await);
    insert_row(&inserted, &old).await;
    rig.set_head(0xaa);
    let mut streams = rig.streams(Mint::answering(vec![token("t1")]), &[old, new]);
    streams.sweep().await.unwrap();
    assert!(
        streams.activity(&new).is_none(),
        "an unregistered repository has no stream"
    );
    assert!(events(&rig.pool, &new).await.is_empty());

    insert_row(&inserted, &new).await;
    streams.sweep().await.unwrap();
    assert_eq!(
        events(&rig.pool, &new).await[0],
        created(&new, &main_at(0xaa)),
        "the sweep reconciled it"
    );
    until("the new repository's stream", || rig.fake.open_streams(&new) == 1).await;
    assert_eq!(rig.fake.open_streams(&old), 1);
    drop(streams);
}

#[tokio::test]
async fn the_sweep_closes_an_unregistered_repository_s_stream() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let (kept, gone) = (inserted.fresh().await, inserted.fresh().await);
    insert_row(&inserted, &kept).await;
    insert_row(&inserted, &gone).await;
    let board = Arc::new(StreamBoard::default());
    let mut streams = rig.streams_on(Mint::answering(vec![token("t1")]), &[kept, gone], board.clone());
    streams.sweep().await.unwrap();
    until("both streams", || {
        rig.fake.open_streams(&kept) == 1 && rig.fake.open_streams(&gone) == 1
    })
    .await;
    let shown = |board: &StreamBoard| board.snapshot().into_iter().map(|(id, _)| id).collect::<Vec<_>>();
    let mut both = vec![kept, gone];
    both.sort();
    assert_eq!(shown(&board), both);

    sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1")
        .bind(&gone[..])
        .execute(&rig.pool)
        .await
        .unwrap();
    streams.sweep().await.unwrap();
    assert!(streams.activity(&gone).is_none());
    assert_eq!(shown(&board), vec![kept], "the closed stream leaves the board");
    until("the unregistered repository's stream closed", || {
        rig.fake.open_streams(&gone) == 0
    })
    .await;
    assert_eq!(rig.fake.open_streams(&kept), 1, "the other stream stays open");
    drop(streams);
}

#[tokio::test]
async fn the_board_shows_opens_and_the_last_error_and_empties_when_the_streams_drop() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    rig.set_head(0xaa);
    let board = Arc::new(StreamBoard::default());
    let mut streams = rig.streams_on(Mint::answering(vec![token("t1")]), &[id], board.clone());
    streams.open(id);
    let activity = streams.activity(&id).unwrap();
    until("the stream open", || activity.is_open()).await;
    let shown = board.snapshot();
    assert_eq!(shown.len(), 1);
    assert!(
        shown[0].0 == id && Arc::ptr_eq(&shown[0].1, &activity),
        "the board holds the stream's activity"
    );
    assert_eq!((activity.opens(), activity.last_error()), (1, None));

    rig.fake.fail_streams();
    until("the stream reopened", || activity.opens() == 2 && activity.is_open()).await;
    assert_eq!(
        activity.last_error().as_deref(),
        Some("lorehub: Subscribe: Unavailable: the fake ends this stream")
    );
    drop(streams);
    assert!(board.snapshot().is_empty(), "a dropped lead leaves no rows");
}

#[tokio::test]
async fn a_complete_sweep_restarts_the_stall_clock() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    let mut streams = rig.streams(Mint::answering(vec![token("t1")]), &[id]);
    let health = Health::new(Duration::from_secs(60));
    health.lead();
    let seeded = health.stall_since().unwrap();
    tokio::select! {
        never = streams.run(Duration::from_secs(60), &health) => match never {},
        () = until("a recorded sweep", || health.stall_since().unwrap() > seeded) => {}
    }
    assert_eq!(health.check(), Ok(()));
    assert_eq!(
        events(&rig.pool, &id).await,
        Vec::new(),
        "an empty repository emits nothing"
    );
    drop(streams);
}

#[tokio::test]
async fn a_refused_mint_costs_one_mint_per_sweep_period_and_ends_each_sweep() {
    let Some(rig) = rig().await else { return };
    let inserted = Inserted::new(&rig.pool);
    let (first, second) = (inserted.fresh().await, inserted.fresh().await);
    insert_row(&inserted, &first).await;
    insert_row(&inserted, &second).await;
    let mint = Mint::answering(vec![Err(Error::new(Status::Forbidden, "no lore role"))]);
    let mut streams = rig.streams(mint.clone(), &[first, second]);
    let e = streams.sweep().await.expect_err("a refused setup fails the sweep");
    assert!(is_setup_error(&e), "{e:#}");
    assert_eq!(streams.swept(), 1, "the sweep ended at its first repository");
    let e = streams.sweep().await.expect_err("and the next one");
    assert!(is_setup_error(&e), "{e:#}");
    assert_eq!(streams.swept(), 2, "one reconcile per sweep");
    assert_eq!(mint.calls(), 1, "the sweeps and the streams share one refused mint");
    assert!(rig.fake.seen().is_empty(), "nothing reached loreserver");
    drop(streams);
    // The refused sweep's transaction is rolled back on this runtime, which the drop of `inserted`
    // blocks; closing the pool waits for it.
    rig.pool.close().await;
}
