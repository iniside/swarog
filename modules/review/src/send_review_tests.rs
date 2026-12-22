//! `review` with drafts and with the verdict `comment`: a review is sent whole or not at all, and one without a
//! verdict leaves every verdict as it was.

use std::time::Duration;

use reviewapi::{DraftComment, MergeRequestView, MAX_DRAFT_COMMENTS, VERDICT_APPROVE, VERDICT_COMMENT};
use reviewapi::{TIMELINE_REVIEWED, VERDICT_REQUEST_CHANGES};
use serde_json::Value;
use sqlx::{Postgres, Transaction};

use super::draft::{fill, on_line, own, save, stored, Said};
use super::purge::{reader, sweep, user_deleted, with_purge_cleanup};
use super::*;
use crate::checks::{DRAFTS_MOVED, DRAFT_NAMED_TWICE, MAX_MENTIONS, MENTIONS_UNREAD, NOTHING_TO_SEND};
use crate::purge::MRS_PER_FIRE;

const VERDICTS: [&str; 3] = [VERDICT_APPROVE, VERDICT_REQUEST_CHANGES, VERDICT_COMMENT];

#[derive(Clone, Default)]
struct Sent {
    verdict: &'static str,
    body: String,
    head: String,
    model: &'static str,
    drafts: Vec<String>,
}

fn sent(verdict: &'static str, body: &str, drafts: &[&DraftComment]) -> Sent {
    Sent {
        verdict,
        body: body.into(),
        drafts: drafts.iter().map(|d| d.id.clone()).collect(),
        ..Sent::default()
    }
}

async fn send(f: &Fixture, who: &str, mr: &str, sent: Sent) -> Result<Reviewer, Error> {
    f.svc
        .review(
            Identity::user(who),
            mr.into(),
            sent.verdict.into(),
            sent.body,
            sent.head,
            sent.model.into(),
            String::new(),
            sent.drafts,
        )
        .await
}

fn spawn_send(f: &Fixture, who: &str, mr: &str, sent: Sent) -> tokio::task::JoinHandle<Result<Reviewer, Error>> {
    let (f, who, mr) = (f.clone(), who.to_string(), mr.to_string());
    tokio::spawn(async move { send(&f, &who, &mr, sent).await })
}

async fn view(f: &Fixture, who: &str, mr: &str) -> MergeRequestView {
    f.svc
        .get(Identity::user(who), mr.into(), String::new(), 0)
        .await
        .unwrap()
}

/// `(comments, review.commented, review.reviewed)` of the merge request.
async fn published(pool: &PgPool, mr: &str) -> (i64, usize, usize) {
    (
        comment_count(pool, mr).await,
        events_of(pool, "review.commented", mr).await.len(),
        events_of(pool, "review.reviewed", mr).await.len(),
    )
}

/// A transaction of the test's own with its backend's pid.
async fn holding(pool: &PgPool) -> (Transaction<'static, Postgres>, i32) {
    let mut tx = pool.begin().await.unwrap();
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    (tx, pid)
}

#[tokio::test]
async fn exactly_the_named_drafts_become_comments_in_the_order_they_were_written() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let rex = reader(&f, &repository, "Rex#0002");
        let gus = reader(&f, &repository, "Gus#0003");
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &["Gus#0003"]).await;
        let root = comment_on(&f, &author, &mr.id, "a thread", "").await.unwrap();
        let line = save(&f, &rex, &mr.id, "", on_line("on a line")).await.unwrap();
        let unsent = save(&f, &rex, &mr.id, "", Said::default()).await.unwrap();
        let reply = Said {
            body: "a reply".into(),
            thread_root: root.id.clone(),
            ..Said::default()
        };
        let reply = save(&f, &rex, &mr.id, "", reply).await.unwrap();

        let mut review = sent(VERDICT_APPROVE, "Fine", &[&reply, &line]);
        review.drafts[1].make_ascii_uppercase();
        review.head = mr.source_head.clone();
        review.model = "model-a";
        let answer = send(&f, &rex, &mr.id, review).await.unwrap();
        assert_eq!((answer.state.as_str(), answer.rounds), (REVIEWER_APPROVED, 1));

        let comments = view(&f, &gus, &mr.id).await.comments;
        let said: Vec<_> = comments.iter().map(|c| c.body.as_str()).collect();
        assert_eq!(said, ["a thread", "Fine", "on a line", "a reply"]);
        for (comment, draft) in comments[2..].iter().zip([&line, &reply]) {
            assert_eq!(
                (
                    &comment.file,
                    comment.line,
                    &comment.side,
                    &comment.revision,
                    &comment.thread_root
                ),
                (
                    &draft.file,
                    draft.line,
                    &draft.side,
                    &draft.revision,
                    &draft.thread_root
                )
            );
            assert_eq!((&comment.author_id, comment.author_handle.as_str()), (&rex, "Rex#0002"));
            assert_eq!(comment.model, "model-a");
        }
        assert_eq!(own(&f, &rex, &mr.id).await, vec![unsent.clone()]);

        let reviewed = events_of(&p, "review.reviewed", &mr.id).await.remove(0);
        let review_id = reviewed["review_id"].as_str().unwrap();
        assert!(!review_id.is_empty());
        assert_eq!(reviewed["comment_count"], 2);
        assert_eq!(strings(&reviewed["reviewer_ids"]), vec![gus.clone(), rex.clone()]);
        assert_eq!(reviewed["comment_id"], comments[1].id.as_str());
        let commented = events_of(&p, "review.commented", &mr.id).await;
        let ids: Vec<_> = commented.iter().map(|e| e["review_id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["", review_id, review_id], "the comment sent alone has none");
        assert_eq!(strings(&commented[1]["reviewer_ids"]), vec![gus.clone(), rex.clone()]);
        let webhooks: Vec<Value> = sqlx::query_scalar(
            "SELECT payload FROM asyncevents.events WHERE topic = 'webhooks.dispatch_requested' \
               AND payload->>'resource' = $1 AND payload->'data'->>'review_id' = $2 ORDER BY created_at, tie_breaker",
        )
        .bind(&repository)
        .bind(review_id)
        .fetch_all(&p)
        .await
        .unwrap();
        let types: Vec<_> = webhooks.iter().map(|w| w["event_type"].as_str().unwrap()).collect();
        assert_eq!(
            types,
            [
                "merge_request.commented",
                "merge_request.commented",
                "merge_request.reviewed"
            ]
        );

        // What a caller that knows no drafts sends.
        send(&f, &rex, &mr.id, sent(VERDICT_REQUEST_CHANGES, "Wait", &[]))
            .await
            .unwrap();
        assert_eq!(own(&f, &rex, &mr.id).await, vec![unsent.clone()]);
        let plain = events_of(&p, "review.reviewed", &mr.id).await.remove(1);
        assert_eq!(plain["comment_count"], 0);
        assert!(strings(&plain["reviewer_ids"]).is_empty(), "notified as before drafts");

        send(&f, &rex, &mr.id, sent(VERDICT_APPROVE, "", &[&unsent]))
            .await
            .unwrap();
        assert!(own(&f, &rex, &mr.id).await.is_empty(), "the last draft is sent too");
        assert_eq!(published(&p, &mr.id).await, (6, 4, 3));
    })
    .await;
}

#[tokio::test]
async fn a_draft_that_is_not_there_or_named_wrongly_sends_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let rex = reader(&f, &repository, "Rex#0002");
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let other = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let mine = save(&f, &rex, &mr.id, "", on_line("mine")).await.unwrap().id;
        let elsewhere = save(&f, &rex, &other.id, "", Said::default()).await.unwrap().id;
        let theirs = save(&f, &author, &mr.id, "", Said::default()).await.unwrap().id;
        fill(&p, &rex, &mr.id, MAX_DRAFT_COMMENTS - 1).await;
        let all: Vec<String> = own(&f, &rex, &mr.id).await.into_iter().map(|d| d.id).collect();
        let too_many = [all.clone(), vec![ID.to_string()]].concat();

        let (gone, bad) = (Status::Conflict, Status::Invalid);
        let long = "a".repeat(MAX_ID_BYTES + 1);
        let over_cap = id_over_cap("draft_ids");
        let cases = [
            ("one that is gone", vec![mine.clone(), ID.into()], gone, DRAFTS_MOVED),
            ("a stranger's", vec![mine.clone(), theirs], gone, DRAFTS_MOVED),
            ("one on another request", vec![elsewhere], gone, DRAFTS_MOVED),
            ("no id at all", vec!["nonsense".into()], gone, DRAFTS_MOVED),
            (
                "one twice",
                vec![mine.clone(), mine.to_uppercase()],
                bad,
                DRAFT_NAMED_TWICE,
            ),
            ("one more than the cap", too_many, bad, "at most 50"),
            ("an id over the cap", vec![long], bad, over_cap.as_str()),
        ];
        for (what, drafts, status, msg) in cases {
            for verdict in VERDICTS {
                let review = Sent {
                    drafts: drafts.clone(),
                    ..sent(verdict, "a body", &[])
                };
                assert_err(send(&f, &rex, &mr.id, review).await, status, msg, what);
            }
        }
        assert_eq!(published(&p, &mr.id).await, (0, 0, 0));
        assert_eq!(stored(&p, &mr.id).await, MAX_DRAFT_COMMENTS as i64 + 1);
        assert!(view(&f, &rex, &mr.id).await.reviewers.is_empty());

        let review = Sent {
            drafts: all,
            ..sent(VERDICT_COMMENT, "", &[])
        };
        send(&f, &rex, &mr.id, review).await.expect("a full set of drafts");
        assert_eq!(published(&p, &mr.id).await, (50, 50, 1));
        assert_eq!(stored(&p, &mr.id).await, 1, "the author's own stays");
    })
    .await;
}

#[tokio::test]
async fn every_verdict_refuses_a_moved_head() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let rex = reader(&f, &repository, "Rex#0002");
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let draft = save(&f, &rex, &mr.id, "", on_line("late")).await.unwrap();
        for verdict in VERDICTS {
            for drafts in [vec![], vec![&draft]] {
                let mut review = sent(verdict, "a body", &drafts);
                review.head = rev('9');
                let refused = send(&f, &rex, &mr.id, review.clone()).await;
                assert_err(refused, Status::Conflict, HEAD_MOVED, verdict);
                review.head = "9".into();
                let refused = send(&f, &rex, &mr.id, review).await;
                assert_err(refused, Status::Invalid, "revision", verdict);
            }
        }
        assert_eq!(published(&p, &mr.id).await, (0, 0, 0));
        assert_eq!(own(&f, &rex, &mr.id).await, vec![draft.clone()]);

        let mut review = sent(VERDICT_COMMENT, "", &[&draft]);
        review.head = mr.source_head.clone();
        send(&f, &rex, &mr.id, review)
            .await
            .expect("the head it was written at");
    })
    .await;
}

/// The change commits while the send waits on the row lock, after the send read the request and the draft.
#[tokio::test]
async fn a_change_that_commits_before_the_send_locks_the_request_refuses_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let rex = reader(&f, &repository, "Rex#0002");
        let changes = [
            (
                "UPDATE review.merge_requests SET state = 'closed' WHERE id = $1::uuid",
                NOT_OPEN,
            ),
            (
                "UPDATE review.merge_requests SET source_head = repeat('9', 64) WHERE id = $1::uuid",
                HEAD_MOVED,
            ),
            (
                "UPDATE review.draft_comments SET body = 'ask @Ann#0001' WHERE merge_request_id = $1::uuid",
                DRAFTS_MOVED,
            ),
            (
                "DELETE FROM review.draft_comments WHERE merge_request_id = $1::uuid",
                DRAFTS_MOVED,
            ),
        ];
        for (change, refusal) in changes {
            for verdict in VERDICTS {
                let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
                let draft = save(&f, &rex, &mr.id, "", on_line("a draft")).await.unwrap();
                let (mut changing, pid) = holding(&p).await;
                f.svc.store.lock_state_tx(&mut changing, &mr.id).await.unwrap();
                sqlx::query(change).bind(&mr.id).execute(&mut *changing).await.unwrap();
                let mut review = sent(verdict, "a body", &[&draft]);
                review.head = mr.source_head.clone();
                let sending = spawn_send(&f, &rex, &mr.id, review);
                wait_blocked_by(&p, pid, &sending, "the send").await;
                changing.commit().await.unwrap();
                assert_err(sending.await.unwrap(), Status::Conflict, refusal, verdict);
                assert_eq!(published(&p, &mr.id).await, (0, 0, 0), "{verdict}: {refusal}");
                let left = i64::from(!change.starts_with("DELETE"));
                assert_eq!(stored(&p, &mr.id).await, left, "{verdict}: {refusal}");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn two_sends_at_once_publish_the_drafts_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let rex = reader(&f, &repository, "Rex#0002");
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let one = save(&f, &rex, &mr.id, "", on_line("one")).await.unwrap();
        let two = save(&f, &rex, &mr.id, "", on_line("two")).await.unwrap();

        let (mut holder, pid) = holding(&p).await;
        f.svc.store.lock_state_tx(&mut holder, &mr.id).await.unwrap();
        let review = sent(VERDICT_APPROVE, "", &[&one, &two]);
        let sends = [
            spawn_send(&f, &rex, &mr.id, review.clone()),
            spawn_send(&f, &rex, &mr.id, review),
        ];
        // The first waits on the row and the second on the first's user lock, so both have read the drafts.
        let mut both = false;
        for _ in 0..3000 {
            let waiting: i64 = sqlx::query_scalar(
                "WITH first AS (SELECT pid FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))) \
                 SELECT count(*) FROM pg_stat_activity a, first WHERE first.pid = ANY(pg_blocking_pids(a.pid))",
            )
            .bind(pid)
            .fetch_one(&p)
            .await
            .unwrap();
            both = waiting > 0;
            if both {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(both, "the second send never waited on the first");
        holder.commit().await.unwrap();
        let mut refused = 0;
        for sending in sends {
            if let Err(e) = sending.await.unwrap() {
                assert_eq!((e.status, e.msg.as_str()), (Status::Conflict, DRAFTS_MOVED));
                refused += 1;
            }
        }
        assert_eq!(refused, 1);
        assert_eq!(published(&p, &mr.id).await, (2, 2, 1));
        assert_eq!(view(&f, &rex, &mr.id).await.reviewers[0].rounds, 1);
    })
    .await;
}

#[tokio::test]
async fn a_review_without_a_verdict_leaves_every_verdict_as_it_was() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let rex = reader(&f, &repository, "Rex#0002");
        let max = user();
        f.authz.grant_read(&max, &repository);
        f.directory.insert(&max, "Max#0003");
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &["Rex#0002"]).await;
        let mut approval = sent(VERDICT_APPROVE, "Fine", &[]);
        approval.model = "model-a";
        let approved = send(&f, &rex, &mr.id, approval).await.unwrap();
        let before = view(&f, &author, &mr.id).await;
        let timeline = |f: Fixture, who: String, id: String| async move {
            let me = Identity::user(&who);
            let events = f.svc.timeline(me.clone(), id, String::new(), 0).await.unwrap().items;
            assert_eq!(events.iter().filter(|e| e.kind == TIMELINE_REVIEWED).count(), 1);
            (events, f.svc.activity(me, String::new(), 0).await.unwrap())
        };
        let history = timeline(f.clone(), author.clone(), mr.id.clone()).await;

        for (who, handle) in [(&author, "Ann#0001"), (&max, "Max#0003")] {
            let draft = save(&f, who, &mr.id, "", on_line("why?")).await.unwrap();
            let answer = send(&f, who, &mr.id, sent(VERDICT_COMMENT, "", &[&draft]))
                .await
                .unwrap();
            let nobody = Reviewer {
                user_id: who.clone(),
                handle: handle.into(),
                ..Reviewer::default()
            };
            assert_eq!(answer, nobody);
        }
        let mut second = sent(VERDICT_COMMENT, "One more thing", &[]);
        second.model = "model-b";
        assert_eq!(send(&f, &rex, &mr.id, second).await.unwrap(), approved);

        let after = view(&f, &author, &mr.id).await;
        assert_eq!(after.comments.len(), before.comments.len() + 3);
        assert_eq!(after.comments.last().unwrap().model, "model-b");
        assert_eq!(
            (
                after.reviewers,
                after.approvals,
                after.merge_allowed,
                after.merge_blockers
            ),
            (
                before.reviewers,
                before.approvals,
                before.merge_allowed,
                before.merge_blockers
            )
        );
        assert_eq!(timeline(f.clone(), author.clone(), mr.id.clone()).await, history);
        for event in &events_of(&p, "review.reviewed", &mr.id).await[1..] {
            assert_eq!(event["verdict"], VERDICT_COMMENT);
            assert!(!event["review_id"].as_str().unwrap().is_empty());
            assert_eq!(
                strings(&event["reviewer_ids"]),
                vec![rex.clone()],
                "with only a body too"
            );
        }

        for who in [&author, &max, &rex] {
            let refused = send(&f, who, &mr.id, sent(VERDICT_COMMENT, "", &[])).await;
            assert_err(refused, Status::Invalid, NOTHING_TO_SEND, "nothing to send");
        }
        let refused = send(&f, &max, &mr.id, sent(VERDICT_APPROVE, "", &[])).await;
        assert_err(refused, Status::Forbidden, NOT_REVIEWER, "a reader's approval");
        let refused = send(&f, &author, &mr.id, sent(VERDICT_APPROVE, "", &[])).await;
        assert_err(refused, Status::Invalid, "the author cannot", "the author's approval");
        let refused = send(&f, &user(), &mr.id, sent(VERDICT_COMMENT, "hi", &[])).await;
        assert_err(refused, Status::NotFound, NO_MERGE_REQUEST, "no read on the repository");
    })
    .await;
}

#[tokio::test]
async fn a_review_of_a_draft_request_names_no_reviewers() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let rex = reader(&f, &repository, "Rex#0002");
        let mr = create_with(&f, &author, &repository, &lore_id(), 1, &["Rex#0002"]).await;
        for verdict in VERDICTS {
            let draft = save(&f, &rex, &mr.id, "", on_line("early")).await.unwrap();
            send(&f, &rex, &mr.id, sent(verdict, "", &[&draft])).await.unwrap();
        }
        for event in events_of(&p, "review.reviewed", &mr.id).await {
            assert!(strings(&event["reviewer_ids"]).is_empty(), "{}", event["verdict"]);
        }
        for event in events_of(&p, "review.commented", &mr.id).await {
            assert_eq!(event["draft"], 1);
        }
    })
    .await;
}

#[tokio::test]
async fn mentions_are_looked_up_once_for_the_whole_review() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let rex = reader(&f, &repository, "Rex#0002");
        let gus = reader(&f, &repository, "Gus#0003");
        let mr = create_with(&f, &author, &repository, &lore_id(), 0, &[]).await;
        let mut drafts = Vec::new();
        for body in [
            "@Gus#0003 @Nox#0009 look",
            "nobody",
            "@gus#0003 and @Ann#0001 and @Rex#0002",
        ] {
            drafts.push(save(&f, &rex, &mr.id, "", on_line(body)).await.unwrap());
        }
        let drafts: Vec<&DraftComment> = drafts.iter().collect();
        let review = sent(VERDICT_APPROVE, "cc @Ann#0001", &drafts);

        f.authz.take_asked();
        assert_eq!(
            f.directory.handle_lookups.load(Ordering::SeqCst),
            0,
            "a draft looks nobody up"
        );
        *f.directory.handle_lookups_down.lock().unwrap() = true;
        let refused = send(&f, &rex, &mr.id, review.clone()).await;
        assert_eq!(refused.unwrap_err().status, Status::Unavailable);
        assert_eq!((published(&p, &mr.id).await, stored(&p, &mr.id).await), ((0, 0, 0), 3));
        *f.directory.handle_lookups_down.lock().unwrap() = false;

        f.directory.handle_lookups.store(0, Ordering::SeqCst);
        f.authz.take_asked();
        send(&f, &rex, &mr.id, review).await.unwrap();
        assert_eq!(
            f.directory.handle_lookups.load(Ordering::SeqCst),
            4,
            "Ann, Gus, Nox and Rex"
        );
        let asked = f.authz.take_asked();
        for who in [&author, &gus] {
            assert_eq!(asked.iter().filter(|a| *a == who).count(), 1);
        }
        let reviewed = events_of(&p, "review.reviewed", &mr.id).await.remove(0);
        assert_eq!(strings(&reviewed["mentioned_ids"]), vec![author.clone(), gus.clone()]);
        let mentioned: Vec<_> = events_of(&p, "review.commented", &mr.id)
            .await
            .iter()
            .map(|e| strings(&e["mentioned_ids"]))
            .collect();
        assert_eq!(
            mentioned,
            [vec![gus.clone()], vec![], vec![gus.clone(), author.clone()]]
        );

        let many: Vec<String> = (0..5)
            .map(|text| {
                (0..MAX_MENTIONS)
                    .map(|i| {
                        let handle = format!("P{text}x{i}#{i:04}");
                        reader(&f, &repository, &handle);
                        format!("@{handle} ")
                    })
                    .collect()
            })
            .collect();
        let texts: Vec<&str> = many.iter().map(String::as_str).collect();
        f.authz.take_peak_in_flight();
        let found = f
            .svc
            .review_mentions(&rex, &repository, &texts, Duration::from_secs(8))
            .await
            .unwrap();
        assert!(
            found.iter().all(|ids| ids.len() == MAX_MENTIONS),
            "10 per text, not per review"
        );
        let peak = f.authz.take_peak_in_flight();
        assert!((2..=MAX_MENTIONS).contains(&peak), "{peak} at once");
        let late = f.svc.review_mentions(&rex, &repository, &texts, Duration::ZERO).await;
        assert_err(late, Status::Unavailable, MENTIONS_UNREAD, "out of time");
    })
    .await;
}

#[tokio::test]
async fn a_purge_while_a_send_waits_leaves_nothing_of_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, live) = (lore_id(), lore_id());
    let p = pool.clone();
    let gone = user();
    let repositories = vec![repository.clone(), live.clone()];
    with_purge_cleanup(&pool, repositories, vec![gone.clone()], async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repository, "Ann#0001");
        for on in [&repository, &live] {
            f.authz.grant_write(&author, on);
            f.authz.grant_write(&gone, on);
        }
        f.directory.insert(&gone, "Gus#0003");
        for of_user in [false, true] {
            let on = if of_user { &live } else { &repository };
            let mr = create_with(&f, &author, on, &lore_id(), 0, &[]).await;
            let draft = save(&f, &gone, &mr.id, "", on_line("in flight")).await.unwrap();
            let (mut holder, pid) = holding(&p).await;
            // Each takes the lock the send waits on.
            if of_user {
                f.svc.store.lock_users_tx(&mut holder, &[&gone]).await.unwrap();
            } else {
                f.svc.store.plant_purged_repository_tx(&mut holder, on).await.unwrap();
            }
            let sending = spawn_send(&f, &gone, &mr.id, sent(VERDICT_APPROVE, "a body", &[&draft]));
            wait_blocked_by(&p, pid, &sending, "the send").await;
            if of_user {
                user_deleted(&f, &p, &gone).await;
            }
            holder.commit().await.unwrap();
            assert_err(
                sending.await.unwrap(),
                Status::NotFound,
                NO_MERGE_REQUEST,
                "purged meanwhile",
            );
            assert_eq!(published(&p, &mr.id).await, (0, 0, 0));
            sweep(&f, &p, MRS_PER_FIRE).await;
            assert_eq!(stored(&p, &mr.id).await, 0);
        }
    })
    .await;
}
