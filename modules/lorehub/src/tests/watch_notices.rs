//! The watch notices: what the review events queue, whom the worker sends to and that a crash, a
//! lost lease, a second worker or a redelivery sends nothing twice. The pushes a reconcile queues
//! are in `reconcile/watched.rs`.

use super::user::{insert_named, ops, Handles, Loreserver, NoAccounts, Ops, ANONYMOUS};
use super::*;
use crate::service::READ;
use crate::watch_notices::*;
use bus::{AnyTx, Delivery};
use lorehubevents::{WatchNotified, MAX_WATCH_RECIPIENTS, WATCH_MERGE_REQUEST_OPENED, WATCH_PUSHED};
use reviewevents::Change;

/// Held by every test that queues or claims a notice: a pass claims whatever is due.
pub(super) static NOTICES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(sqlx::FromRow)]
pub(super) struct Queued {
    id: String,
    pub(super) kind: String,
    pub(super) actor: Option<String>,
    pub(super) subject: String,
    number: i64,
    title: String,
    pub(super) branch_name: String,
    pub(super) excluded: Vec<String>,
}

/// The queued notices of `id`, oldest first.
pub(super) async fn queued(pool: &PgPool, id: &RepositoryId) -> Vec<Queued> {
    sqlx::query_as(
        "SELECT id, kind, actor, subject, number, title, branch_name, excluded \
           FROM lorehub.watch_notices WHERE repository = $1 ORDER BY queued_at",
    )
    .bind(&id[..])
    .fetch_all(pool)
    .await
    .unwrap()
}

pub(super) async fn watch(pool: &PgPool, id: &RepositoryId, user: &str) {
    sqlx::query("INSERT INTO lorehub.repository_watches (repository, user_id) VALUES ($1, $2)")
        .bind(&id[..])
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
}

/// A migrated pool, a granted repository, a worker whose anonymous client is `public` and who knows
/// `ann`'s handle.
struct Fixture {
    t: Ops,
    id: RepositoryId,
    notices: Arc<Notices>,
}

async fn fixture(public: Option<&str>) -> Option<Fixture> {
    let t = ops(Loreserver::Absent, public).await?;
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/watched").await;
    let transport = asyncevents::testing::transport(t.pool.clone());
    let ctx = Context::with_db_and_transport(t.pool.clone(), transport.handle());
    let notices = Arc::new(Notices {
        pool: t.pool.clone(),
        bus: ctx.bus().clone(),
        query: t.authz.clone(),
        users: Arc::new(Handles(vec![("ann".into(), "ann#0001".into())])),
        public_client: public.map(str::to_string),
        renew_after: RENEW_AFTER,
    });
    Some(Fixture { t, id, notices })
}

impl Fixture {
    /// `users` watch and read the repository.
    async fn watchers(&self, users: &[&str]) {
        for user in users {
            watch(&self.t.pool, &self.id, user).await;
            self.t.authz.holds_on(user, &self.id, &[READ]);
        }
    }

    async fn queue_push(&self, by: Option<&str>) {
        let pushed = lorehubevents::BranchPushed {
            repository: to_hex(&self.id),
            branch: "01".repeat(16),
            branch_name: "main".into(),
            previous_head: "aa".repeat(32),
            head: "bb".repeat(32),
            pushed_by: by.map(str::to_string),
            revision_number: None,
            first_push: false,
            revisions: Vec::new(),
            revisions_truncated: false,
            on_default_branch: true,
        };
        let mut conn = self.t.pool.acquire().await.unwrap();
        queue_push_tx(&mut conn, &self.id, &pushed).await.unwrap();
    }

    fn opened(&self, draft: i64, reviewers: &[&str]) -> reviewevents::Opened {
        reviewevents::Opened {
            merge_request_id: self.request(),
            repository: to_hex(&self.id),
            number: 12,
            source_branch: "feature".into(),
            target_branch: "main".into(),
            title: "Fix the door".into(),
            description: String::new(),
            author_id: "ann".into(),
            author_handle: "ann#0001".into(),
            draft,
            reviewer_ids: reviewers.iter().map(|r| r.to_string()).collect(),
        }
    }

    fn updated(&self, change: Change, reviewers: &[&str]) -> reviewevents::Updated {
        reviewevents::Updated {
            merge_request_id: self.request(),
            change,
            repository: to_hex(&self.id),
            number: 12,
            title: "Fix the door".into(),
            description: String::new(),
            author_id: "ann".into(),
            actor_id: "ann".into(),
            actor_handle: "ann#0001".into(),
            draft: 0,
            reviewer_ids: reviewers.iter().map(|r| r.to_string()).collect(),
            added_reviewer_ids: Vec::new(),
        }
    }

    /// The one merge request of this fixture's repository.
    fn request(&self) -> String {
        format!("mr-{}", to_hex(&self.id))
    }

    async fn deliver_opened(&self, e: reviewevents::Opened) {
        let mut tx = self.t.pool.begin().await.unwrap();
        let delivery = Delivery {
            event_id: "e",
            tx: AnyTx::new(&mut *tx),
        };
        on_review_opened(delivery, e).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn deliver_updated(&self, e: reviewevents::Updated) {
        let mut tx = self.t.pool.begin().await.unwrap();
        let delivery = Delivery {
            event_id: "e",
            tx: AnyTx::new(&mut *tx),
        };
        on_review_updated(delivery, e).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// One pass, its outcomes for this repository's notices.
    async fn pass(&self) -> Vec<Outcome> {
        let ours: Vec<String> = queued(&self.t.pool, &self.id).await.into_iter().map(|n| n.id).collect();
        let ran = self.notices.run_pass().await.unwrap();
        ran.into_iter()
            .filter(|(id, _)| ours.contains(id))
            .map(|(_, o)| o)
            .collect()
    }

    /// Lets a leased or backed-off notice be claimed now.
    async fn make_due(&self) {
        sqlx::query("UPDATE lorehub.watch_notices SET not_before = now() WHERE repository = $1")
            .bind(&self.id[..])
            .execute(&self.t.pool)
            .await
            .unwrap();
    }

    /// The events emitted for the repository, oldest first.
    async fn sent(&self) -> Vec<WatchNotified> {
        let sent: Vec<serde_json::Value> = sqlx::query_scalar(
            "SELECT payload FROM asyncevents.events WHERE topic = 'lorehub.watch_notified' \
              AND payload->>'repository' = $1 ORDER BY tie_breaker",
        )
        .bind(to_hex(&self.id))
        .fetch_all(&self.t.pool)
        .await
        .unwrap();
        sent.into_iter().map(|e| serde_json::from_value(e).unwrap()).collect()
    }

    async fn recipients(&self) -> Vec<Vec<String>> {
        self.sent().await.into_iter().map(|e| e.recipient_ids).collect()
    }
}

#[tokio::test]
async fn a_push_reaches_the_readers_who_watch_but_not_its_pusher() {
    let _notices = NOTICES.lock().await;
    let Some(f) = fixture(None).await else { return };
    f.watchers(&["ann", "bob", "cid", "lost"]).await;
    f.t.authz.holds_on("lost", &f.id, &[]);
    f.t.authz.holds_on("reader", &f.id, &[READ]);
    f.queue_push(Some("ann")).await;
    assert!(f.sent().await.is_empty(), "queueing sends nothing");
    assert_eq!(f.pass().await, [Outcome::Done]);
    let sent = f.sent().await;
    assert_eq!(sent.len(), 1);
    let want = WatchNotified {
        notice_id: sent[0].notice_id.clone(),
        kind: WATCH_PUSHED.into(),
        repository: to_hex(&f.id),
        repository_name: "games/watched".into(),
        actor_handle: "ann#0001".into(),
        subject: "bb".repeat(32),
        number: 0,
        title: String::new(),
        branch_name: "main".into(),
        recipient_ids: vec!["bob".into(), "cid".into()],
    };
    assert_eq!(sent[0], want);
    assert!(queued(&f.t.pool, &f.id).await.is_empty());
    assert!(f.pass().await.is_empty());
    let logged: i64 = sqlx::query_scalar("SELECT count(*) FROM lorehub.events WHERE repository = $1")
        .bind(&f.id[..])
        .fetch_one(&f.t.pool)
        .await
        .unwrap();
    assert_eq!(logged, 0, "a notice is in no activity feed");
}

#[tokio::test]
async fn a_push_with_no_known_pusher_names_nobody_and_reaches_everyone() {
    let _notices = NOTICES.lock().await;
    let Some(mut f) = fixture(None).await else { return };
    f.watchers(&["ann", "bob"]).await;
    f.queue_push(None).await;
    f.pass().await;
    let sent = f.sent().await;
    assert_eq!((sent[0].actor_handle.as_str(), sent[0].recipient_ids.len()), ("", 2));

    Arc::get_mut(&mut f.notices).unwrap().users = Arc::new(NoAccounts);
    f.queue_push(Some("ann")).await;
    assert_eq!(
        f.pass().await,
        [Outcome::Done],
        "an unreachable accounts holds nothing up"
    );
    let sent = f.sent().await;
    assert_eq!(
        (sent[1].actor_handle.as_str(), sent[1].recipient_ids.clone()),
        ("", vec!["bob".into()])
    );
}

#[tokio::test]
async fn a_merge_request_is_news_once_when_it_is_ready() {
    let _notices = NOTICES.lock().await;
    let Some(f) = fixture(None).await else { return };
    f.watchers(&["ann", "bob", "rev"]).await;
    f.deliver_opened(f.opened(1, &["rev"])).await;
    f.deliver_updated(f.updated(Change::Edited, &["rev"])).await;
    f.deliver_updated(f.updated(Change::Reviewers, &["rev"])).await;
    assert!(
        queued(&f.t.pool, &f.id).await.is_empty(),
        "a draft and an edit are no news"
    );

    for _ in 0..2 {
        f.deliver_updated(f.updated(Change::Ready, &["Rev"])).await;
    }
    let notices = queued(&f.t.pool, &f.id).await;
    assert_eq!(notices.len(), 1, "a redelivery finds the queued notice");
    assert_eq!((notices[0].number, notices[0].title.as_str()), (12, "Fix the door"));
    f.pass().await;
    let sent = f.sent().await;
    assert_eq!(
        f.recipients().await,
        [["bob"]],
        "neither the author nor the named reviewer"
    );
    assert_eq!(
        (
            sent[0].kind.as_str(),
            sent[0].subject.clone(),
            sent[0].actor_handle.as_str()
        ),
        (WATCH_MERGE_REQUEST_OPENED, f.request(), "ann#0001")
    );

    f.deliver_updated(f.updated(Change::Ready, &["rev"])).await;
    f.pass().await;
    let ids: Vec<String> = f.sent().await.into_iter().map(|e| e.notice_id).collect();
    assert_eq!(
        ids,
        [f.request(), f.request()],
        "a late redelivery repeats the id the inbox dedups on"
    );
}

#[tokio::test]
async fn an_opened_request_queues_a_notice_only_where_someone_watches() {
    let _notices = NOTICES.lock().await;
    let Some(f) = fixture(None).await else { return };
    f.deliver_opened(f.opened(0, &[])).await;
    let mut foreign = f.opened(0, &[]);
    foreign.repository = "not hex".into();
    f.deliver_opened(foreign).await;
    assert!(queued(&f.t.pool, &f.id).await.is_empty());
    f.watchers(&["bob"]).await;
    f.deliver_opened(f.opened(0, &[])).await;
    f.pass().await;
    assert_eq!(f.recipients().await, [["bob"]]);
}

#[tokio::test]
async fn an_unreachable_authz_sends_nothing_and_the_retry_sends_once() {
    let _notices = NOTICES.lock().await;
    let Some(f) = fixture(Some(ANONYMOUS)).await else {
        return;
    };
    f.watchers(&["bob"]).await;
    f.queue_push(None).await;
    *f.t.authz.actions_fail.lock().unwrap() = Some(Error::unavailable("authz unreachable"));
    assert_eq!(f.pass().await, [Outcome::Retry]);
    assert!(f.pass().await.is_empty(), "backed off");
    assert!(f.sent().await.is_empty());
    *f.t.authz.actions_fail.lock().unwrap() = None;
    f.make_due().await;
    assert_eq!(f.pass().await, [Outcome::Done]);
    assert_eq!(f.recipients().await, [["bob"]]);
}

#[tokio::test]
async fn a_public_repository_costs_one_question_for_all_its_watchers() {
    let _notices = NOTICES.lock().await;
    let Some(f) = fixture(Some(ANONYMOUS)).await else {
        return;
    };
    f.t.authz.holds_on(&format!("client {ANONYMOUS}"), &f.id, &[READ]);
    for user in ["bob", "cid", "dan"] {
        watch(&f.t.pool, &f.id, user).await;
    }
    f.queue_push(None).await;
    let before = f.t.authz.actions_asked();
    f.pass().await;
    assert_eq!(f.recipients().await, [["bob", "cid", "dan"]]);
    assert_eq!(f.t.authz.actions_asked() - before, 1);
}

/// A page is one event, and a failure on the second page repeats nothing of the first.
#[tokio::test]
async fn one_hundred_and_one_watchers_get_two_events_a_page_each() {
    let _notices = NOTICES.lock().await;
    let Some(f) = fixture(None).await else { return };
    let users: Vec<String> = (0..=MAX_WATCH_RECIPIENTS).map(|n| format!("u{n:03}")).collect();
    let names: Vec<&str> = users.iter().map(String::as_str).collect();
    f.watchers(&names).await;
    f.queue_push(None).await;
    let first = f.notices.claim().await.unwrap().unwrap();
    assert_eq!(f.notices.send_page(&first).await.unwrap(), Outcome::More);
    *f.t.authz.actions_fail.lock().unwrap() = Some(Error::unavailable("authz unreachable"));
    assert_eq!(f.pass().await, [Outcome::Retry]);
    *f.t.authz.actions_fail.lock().unwrap() = None;
    f.make_due().await;
    assert_eq!(f.pass().await, [Outcome::Done]);
    let sent = f.sent().await;
    assert_eq!(sent[0].notice_id, sent[1].notice_id);
    let sizes: Vec<usize> = sent.iter().map(|e| e.recipient_ids.len()).collect();
    assert_eq!(sizes, [MAX_WATCH_RECIPIENTS, 1]);
    assert_eq!(f.recipients().await.concat(), users, "everyone once");
}

#[tokio::test]
async fn a_worker_whose_claim_was_taken_sends_nothing() {
    let _notices = NOTICES.lock().await;
    let Some(f) = fixture(None).await else { return };
    f.watchers(&["bob"]).await;
    f.queue_push(None).await;
    let late = f.notices.claim().await.unwrap().unwrap();
    f.make_due().await;
    let taker = f.notices.claim().await.unwrap().unwrap();
    assert_eq!(f.notices.send_page(&late).await.unwrap(), Outcome::Lost);
    assert!(f.sent().await.is_empty());
    assert_eq!(f.notices.send_page(&taker).await.unwrap(), Outcome::Done);
    assert_eq!(
        f.notices.send_page(&late).await.unwrap(),
        Outcome::Lost,
        "the row is gone"
    );
    *f.t.authz.actions_fail.lock().unwrap() = Some(Error::unavailable("authz unreachable"));
    assert_eq!(f.notices.send_page(&late).await.unwrap(), Outcome::Lost);
    assert_eq!(f.recipients().await, [["bob"]]);
}

/// The lease is over when the first watcher's answer arrives; the renewal after it keeps a rival away
/// while the second is asked.
#[tokio::test]
async fn a_slow_page_renews_its_lease_between_two_questions() {
    let _notices = NOTICES.lock().await;
    let Some(mut f) = fixture(None).await else { return };
    Arc::get_mut(&mut f.notices).unwrap().renew_after = Duration::ZERO;
    f.watchers(&["bob", "cid"]).await;
    f.queue_push(None).await;
    let claimed = f.notices.claim().await.unwrap().unwrap();
    let (asked, answer) = f.t.authz.park_actions();
    let rival = async {
        asked.notified().await;
        f.make_due().await;
        answer.notify_one();
        asked.notified().await;
        let taken = f.notices.claim().await.unwrap().is_some();
        answer.notify_one();
        taken
    };
    let (sent, taken) = tokio::join!(f.notices.send_page(&claimed), rival);
    assert!(!taken, "the renewed row is not due");
    assert_eq!(sent.unwrap(), Outcome::Done);
    assert_eq!(f.recipients().await, [["bob", "cid"]]);
}

/// A renewal that finds the row taken ends the page at once, the second watcher never asked.
#[tokio::test]
async fn a_renewal_that_finds_the_claim_taken_stops_asking() {
    let _notices = NOTICES.lock().await;
    let Some(mut f) = fixture(None).await else { return };
    Arc::get_mut(&mut f.notices).unwrap().renew_after = Duration::ZERO;
    f.watchers(&["bob", "cid"]).await;
    f.queue_push(None).await;
    let late = f.notices.claim().await.unwrap().unwrap();
    f.make_due().await;
    let taker = f.notices.claim().await.unwrap().unwrap();
    let before = f.t.authz.actions_asked();
    assert_eq!(f.notices.send_page(&late).await.unwrap(), Outcome::Lost);
    assert_eq!(f.t.authz.actions_asked() - before, 1);
    assert_eq!(f.notices.send_page(&taker).await.unwrap(), Outcome::Done);
    assert_eq!(f.recipients().await, [["bob", "cid"]]);
}

#[tokio::test]
async fn a_crash_between_the_emit_and_the_commit_sends_once() {
    let _notices = NOTICES.lock().await;
    let Some(f) = fixture(None).await else { return };
    f.watchers(&["bob"]).await;
    f.queue_push(None).await;
    let claimed = f.notices.claim().await.unwrap().unwrap();
    let page = Page {
        recipients: vec!["bob".into()],
        next: None,
    };
    let mut tx = f.t.pool.begin().await.unwrap();
    let settled = f.notices.settle_tx(&mut tx, &claimed, &page, String::new()).await;
    assert!(settled.unwrap());
    tx.rollback().await.unwrap();
    assert!(f.sent().await.is_empty());
    assert!(f.pass().await.is_empty(), "leased until the crash is certain");
    f.make_due().await;
    assert_eq!(f.pass().await, [Outcome::Done]);
    assert_eq!(f.recipients().await, [["bob"]]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_workers_at_once_send_each_notice_once() {
    let _notices = NOTICES.lock().await;
    let Some(f) = fixture(None).await else { return };
    f.watchers(&["bob", "cid"]).await;
    for _ in 0..10 {
        f.queue_push(None).await;
    }
    let (a, b) = tokio::join!(f.notices.run_pass(), f.notices.run_pass());
    assert_eq!(a.unwrap().len() + b.unwrap().len(), 10);
    let mut ids: Vec<String> = f.sent().await.into_iter().map(|e| e.notice_id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!((ids.len(), f.sent().await.len()), (10, 10));
}

#[tokio::test]
async fn a_day_old_notice_is_dropped_and_an_unregister_takes_its_notices() {
    let _notices = NOTICES.lock().await;
    let Some(f) = fixture(None).await else { return };
    f.watchers(&["bob"]).await;
    f.queue_push(None).await;
    sqlx::query("UPDATE lorehub.watch_notices SET queued_at = now() - interval '25 hours' WHERE repository = $1")
        .bind(&f.id[..])
        .execute(&f.t.pool)
        .await
        .unwrap();
    assert!(f.pass().await.is_empty());
    assert!(queued(&f.t.pool, &f.id).await.is_empty());

    f.queue_push(None).await;
    let claimed = f.notices.claim().await.unwrap().unwrap();
    sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1")
        .bind(&f.id[..])
        .execute(&f.t.pool)
        .await
        .unwrap();
    assert!(queued(&f.t.pool, &f.id).await.is_empty());
    assert_eq!(f.notices.send_page(&claimed).await.unwrap(), Outcome::Lost);
    assert!(f.sent().await.is_empty());
}

#[tokio::test]
async fn init_subscribes_to_the_review_events_and_a_dead_loop_is_red() {
    assert_eq!(
        [REVIEW_OPENED_SUB.id, REVIEW_UPDATED_SUB.id],
        ["lorehub.review-opened.v1", "lorehub.review-updated.v1"]
    );
    let transport = asyncevents::testing::transport(lazy_pool());
    let ctx = Context::with_db_and_transport(lazy_pool(), transport.handle());
    let _module = init_on(
        &ctx,
        FakeCatalog::new([]),
        login_env(),
        Arc::new(Unused),
        Arc::new(Unused),
    )
    .unwrap();
    let subs = ctx.bus().subscriptions();
    for (id, topic) in [
        (REVIEW_OPENED_SUB.id, reviewevents::OPENED.topic()),
        (REVIEW_UPDATED_SUB.id, reviewevents::UPDATED.topic()),
    ] {
        let sub = (id.to_string(), topic.to_string());
        assert!(subs.contains(&sub), "{id}: {subs:?}");
    }

    let state = Arc::new(CatalogState::new("not started".into()));
    let (die, dies) = tokio::sync::oneshot::channel::<()>();
    let task = supervise(
        async move {
            dies.await.unwrap();
            panic!("the loop dies");
        },
        state.clone(),
    );
    assert_eq!(state.get(), Ok(()));
    die.send(()).unwrap();
    task.await.unwrap();
    assert_eq!(state.get(), Err("lorehub watch notice loop died".to_string()));
}
