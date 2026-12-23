//! Merge attempts over the fake lorehub, one test at a time (`PASSES`): the push is what the fake's target branch
//! then holds, a process that stops is a call that never comes or is aborted.

use std::time::Duration;

use lorehubapi::{MergeLock, PushOutcome, PushRefusal};
use tokio::sync::{watch, Notify};

use super::branch_deletes::delete_pass;
use super::merge_checks::{merged_by, open_request, pass, push_by, PASSES};
use super::purge::{fired, reader, repository_changed, sweep, user_deleted, with_purge_cleanup};
use super::*;
use crate::branch_deletes::Outcome as DeleteOutcome;
use crate::checks::{EARLIER_MERGE_UNKNOWN, MERGE_RUNNING};
use crate::merge_attempts::{
    run_pass, Kind, NewAttempt, Outcome, Settled, NOT_SENT, TARGET_GONE, TARGET_MOVED, TIMED_OUT,
};
use crate::merge_checks::ROWS_PER_PASS;
use crate::store_merge_attempts::Attempt;

/// The revision every attempt here pushes.
pub(super) fn merge() -> String {
    rev('c')
}

pub(super) async fn try_attempt(f: &Fixture, mr: &MergeRequest, person: &str, kind: Kind) -> Result<Attempt, Error> {
    let mut tx = f.svc.begin_write(mr, Some(person), &[]).await?;
    let new = NewAttempt {
        merge_request: mr,
        kind,
        source_head: &mr.source_head,
        target_head: &head_of(&mr.target_branch),
        revision: &merge(),
        person,
        person_handle: "Mia#0003",
    };
    let attempt = f.svc.open_attempt_tx(&mut tx, &new).await?;
    tx.commit().await.unwrap();
    Ok(attempt)
}

/// A merge request with an attempt by the person answered.
async fn attempted(f: &Fixture, repository: &str) -> (MergeRequest, Attempt, String) {
    let mr = open_request(f, repository, &lore_id(), &lore_id()).await;
    let person = reader(f, repository, "Mia#0003");
    let attempt = try_attempt(f, &mr, &person, Kind::Merge).await.unwrap();
    (mr, attempt, person)
}

/// The target of `mr` is at `head`, over what was there and `below`.
pub(super) fn target_at(f: &Fixture, mr: &MergeRequest, head: &str, below: &[&str]) {
    let below = below.iter().map(|r| r.to_string());
    let history = below.chain([head_of(&mr.target_branch)]).collect();
    f.lore.histories.lock().unwrap().insert(head.to_string(), history);
    f.lore
        .heads
        .lock()
        .unwrap()
        .insert(mr.target_branch.clone(), head.to_string());
}

/// The attempt's push went through.
fn land(f: &Fixture, mr: &MergeRequest) {
    target_at(f, mr, &merge(), &[&mr.source_head]);
}

/// What the worker makes of `repository`'s attempts, all due now.
pub(super) async fn look(f: &Fixture, pool: &PgPool, repository: &str) -> Vec<Outcome> {
    sqlx::query("UPDATE review.merge_attempts SET not_before = now() WHERE repository = $1")
        .bind(repository)
        .execute(pool)
        .await
        .unwrap();
    attempts_pass(f, repository).await
}

pub(super) async fn attempts_pass(f: &Fixture, repository: &str) -> Vec<Outcome> {
    let (_stop_tx, stop) = watch::channel(false);
    let mut mine = Vec::new();
    loop {
        let outcomes = run_pass(&f.svc, &stop).await.unwrap();
        let full = outcomes.len() == ROWS_PER_PASS;
        mine.extend(outcomes.into_iter().filter(|(r, _)| r == repository).map(|(_, o)| o));
        if !full {
            return mine;
        }
    }
}

/// Moves the push's start deadline to `secs` ago.
pub(super) async fn deadline_ago(pool: &PgPool, attempt: &Attempt, secs: f64) {
    sqlx::query("UPDATE review.merge_attempts SET start_by = now() - make_interval(secs => $2) WHERE id = $1::uuid")
        .bind(&attempt.id)
        .bind(secs)
        .execute(pool)
        .await
        .unwrap();
}

/// `(state, reason, landed_revision, sent, person_id, person_handle)` of an attempt.
pub(super) async fn row(pool: &PgPool, attempt: &Attempt) -> (String, String, String, bool, Option<String>, String) {
    sqlx::query_as(
        "SELECT state, reason, landed_revision, sent, person_id, person_handle FROM review.merge_attempts \
         WHERE id = $1::uuid",
    )
    .bind(&attempt.id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn state(pool: &PgPool, attempt: &Attempt) -> String {
    row(pool, attempt).await.0
}

async fn stored(f: &Fixture, mr: &MergeRequest) -> MergeRequest {
    f.svc.store.merge_request(&mr.id).await.unwrap().unwrap()
}

pub(super) async fn cleanup_rule(pool: &PgPool, repository: &str) {
    sqlx::query(
        "INSERT INTO review.branch_cleanup (repository, enabled, revision, updated_by, updated_at) \
         VALUES ($1, true, 1, '', now())",
    )
    .bind(repository)
    .execute(pool)
    .await
    .unwrap();
}

/// How often `mr` was recorded as merged: its `review.merged` events, timeline rows and queued branch deletions.
pub(super) async fn recorded(pool: &PgPool, mr: &MergeRequest) -> (usize, i64, i64) {
    let (rows, deletes) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM review.timeline_events WHERE merge_request_id = $1::uuid AND kind = 'merged'), \
                (SELECT count(*) FROM review.branch_deletes WHERE merge_request_id = $1::uuid)",
    )
    .bind(&mr.id)
    .fetch_one(pool)
    .await
    .unwrap();
    (events_of(pool, "review.merged", &mr.id).await.len(), rows, deletes)
}

pub(super) fn closed(reason: &str) -> Vec<Outcome> {
    vec![Outcome::Settled(Settled::Closed(reason.to_string()))]
}

fn running() -> Vec<Outcome> {
    vec![Outcome::Settled(Settled::Running)]
}

pub(super) fn merged() -> Vec<Outcome> {
    vec![Outcome::Settled(Settled::Merged)]
}

fn locked() -> PushRefusal {
    PushRefusal::Locked {
        locks: vec![MergeLock {
            path: "a.txt".to_string(),
            owner_id: user(),
            branch: lore_id(),
        }],
        total: 1,
    }
}

fn unread() -> Error {
    Error::unavailable("fake lorehub: too slow")
}

#[tokio::test]
async fn an_attempt_stopped_before_its_push_closes_only_when_no_push_can_land() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, attempt, _) = attempted(&f, &repository).await;
        let ahead: f64 = sqlx::query_scalar("SELECT ($1::int8 / 1000.0 - extract(epoch FROM now()))::float8")
            .bind(attempt.start_by_ms)
            .fetch_one(&p)
            .await
            .unwrap();
        assert!(ahead > 20.0 && ahead <= 30.0, "the push starts within 30 s: {ahead}");
        assert!(attempts_pass(&f, &repository).await.is_empty(), "not looked at at once");

        assert_eq!(look(&f, &p, &repository).await, running());
        assert!(attempts_pass(&f, &repository).await.is_empty(), "nor again at once");
        deadline_ago(&p, &attempt, 285.0).await;
        assert_eq!(look(&f, &p, &repository).await, running(), "a push may still land");
        assert_eq!(state(&p, &attempt).await, "open");
        deadline_ago(&p, &attempt, 301.0).await;
        assert_eq!(look(&f, &p, &repository).await, closed(TIMED_OUT));

        assert_eq!(state(&p, &attempt).await, "closed");
        assert_eq!(stored(&f, &mr).await.state, STATE_OPEN);
        assert_eq!(recorded(&p, &mr).await, (0, 0, 0));
        assert_eq!(
            look(&f, &p, &repository).await,
            closed(TIMED_OUT),
            "it is still watched"
        );
        assert!(attempts_pass(&f, &repository).await.is_empty(), "now and then");
        target_at(&f, &mr, &rev('d'), &[]);
        assert!(row(&p, &attempt).await.3);
        assert_eq!(look(&f, &p, &repository).await, closed(TIMED_OUT));
        assert!(!row(&p, &attempt).await.3, "another push was first, so it never lands");
        assert!(look(&f, &p, &repository).await.is_empty(), "one proven dead is done");
    })
    .await;
}

#[tokio::test]
async fn an_attempt_stopped_after_its_push_is_recorded_by_the_worker() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        cleanup_rule(&p, &repository).await;
        let (mr, attempt, person) = attempted(&f, &repository).await;
        f.lore
            .defaults
            .lock()
            .unwrap()
            .insert(repository.clone(), mr.target_branch.clone());
        // Somebody pushed on top of the merge since.
        target_at(&f, &mr, &rev('d'), &[&merge(), &mr.source_head]);
        assert_eq!(look(&f, &p, &repository).await, merged());

        let stored = stored(&f, &mr).await;
        assert_eq!(stored.state, "merged");
        assert_eq!(
            (stored.source_head, stored.merge_revision),
            (mr.source_head.clone(), merge())
        );
        assert_eq!(
            merged_by(&p, &mr.id).await,
            (Some(person.clone()), "Mia#0003".to_string())
        );
        assert_eq!(recorded(&p, &mr).await, (1, 1, 1));
        let event = &events_of(&p, "review.merged", &mr.id).await[0];
        assert_eq!(event["merge_revision"].as_str(), Some(merge().as_str()));
        assert_eq!(event["target_head"].as_str(), Some(rev('d').as_str()));
        assert_eq!(event["merged_by_id"].as_str(), Some(person.as_str()));
        assert_eq!(event["into_default_branch"], true);
        let (state, reason, landed, ..) = row(&p, &attempt).await;
        assert_eq!((state.as_str(), reason.as_str(), landed), ("merged", "", merge()));
    })
    .await;
}

#[tokio::test]
async fn a_record_stopped_half_way_is_done_once_by_the_worker() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        cleanup_rule(&p, &repository).await;
        let (mr, attempt, _) = attempted(&f, &repository).await;
        land(&f, &mr);
        let mut holder = p.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *holder)
            .await
            .unwrap();
        sqlx::query("SELECT 1 FROM review.merge_requests WHERE id = $1::uuid FOR UPDATE")
            .bind(&mr.id)
            .execute(&mut *holder)
            .await
            .unwrap();
        let (svc, mine) = (f.svc.clone(), attempt.clone());
        let recording =
            tokio::spawn(async move { svc.settle_answer(&mine, Ok(PushOutcome::Landed { number: 7 })).await });
        wait_blocked_by(&p, blocker, &recording, "the record").await;
        recording.abort();
        assert!(recording.await.unwrap_err().is_cancelled());
        holder.rollback().await.unwrap();
        assert_eq!(recorded(&p, &mr).await, (0, 0, 0));
        assert_eq!(state(&p, &attempt).await, "open", "nothing of the record stays");

        assert_eq!(look(&f, &p, &repository).await, merged());
        assert_eq!(recorded(&p, &mr).await, (1, 1, 1));
    })
    .await;
}

#[tokio::test]
async fn the_detection_and_the_record_leave_one_merge_whoever_is_first() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        cleanup_rule(&p, &repository).await;
        for order in ["detection first", "record first", "at once"] {
            let (mr, attempt, person) = attempted(&f, &repository).await;
            f.directory.insert(&person, "Mia#0003");
            land(&f, &mr);
            f.lore.merged.lock().unwrap().push(mr.source_head.clone());
            f.lore.matches.lock().unwrap().insert(mr.source_head.clone(), merge());
            let target = &mr.target_branch;
            push_by(&f, &p, &repository, target, &head_of(target), &merge(), Some(&person)).await;
            let answered = || f.svc.settle_answer(&attempt, Ok(PushOutcome::Landed { number: 7 }));
            let settled = match order {
                "detection first" => {
                    pass(&f, &repository).await;
                    assert_eq!(recorded(&p, &mr).await, (1, 1, 1), "{order}");
                    answered().await
                }
                "record first" => {
                    let settled = answered().await;
                    assert_eq!(recorded(&p, &mr).await, (1, 1, 1), "{order}");
                    pass(&f, &repository).await;
                    settled
                }
                _ => tokio::join!(answered(), pass(&f, &repository)).0,
            };
            assert_eq!(settled.unwrap(), Settled::Merged, "{order}");
            assert_eq!(recorded(&p, &mr).await, (1, 1, 1), "{order}");
            assert_eq!(state(&p, &attempt).await, "merged", "{order}");
            let stored = stored(&f, &mr).await;
            assert_eq!(
                (stored.state.as_str(), stored.merge_revision),
                ("merged", merge()),
                "{order}"
            );
            assert_eq!(
                merged_by(&p, &mr.id).await,
                (Some(person), "Mia#0003".to_string()),
                "{order}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn a_source_pushed_meanwhile_is_merged_at_the_attempts_head_and_its_branch_stays() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        cleanup_rule(&p, &repository).await;
        let (mr, attempt, _) = attempted(&f, &repository).await;
        let source = &mr.source_branch;
        push_by(&f, &p, &repository, source, &mr.source_head, &rev('e'), None).await;
        f.lore.heads.lock().unwrap().insert(source.clone(), rev('e'));
        assert_eq!(stored(&f, &mr).await.source_head, rev('e'));
        land(&f, &mr);
        pass(&f, &repository).await;
        assert_eq!(
            stored(&f, &mr).await.state,
            STATE_OPEN,
            "the detection looks for the new head"
        );

        let settled = f
            .svc
            .settle_answer(&attempt, Ok(PushOutcome::Landed { number: 7 }))
            .await;
        assert_eq!(settled.unwrap(), Settled::Merged);
        let stored = stored(&f, &mr).await;
        assert_eq!(
            (stored.state.as_str(), &stored.source_head),
            ("merged", &mr.source_head)
        );
        let event = &events_of(&p, "review.merged", &mr.id).await[0];
        assert_eq!(event["source_head"].as_str(), Some(mr.source_head.as_str()));
        assert_eq!(delete_pass(&f, &repository).await, vec![DeleteOutcome::Kept]);
        assert!(
            f.lore.archived.lock().unwrap().is_empty(),
            "the branch holds unmerged work"
        );
    })
    .await;
}

#[tokio::test]
async fn an_open_attempt_refuses_a_second_one_and_a_close() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, attempt, person) = attempted(&f, &repository).await;
        let close = || f.svc.close(Identity::user(&mr.author_id), mr.id.clone());
        assert_err(close().await, Status::Conflict, MERGE_RUNNING, "a close");
        let other = reader(&f, &repository, "Ola#0004");
        let second = try_attempt(&f, &mr, &other, Kind::Squash).await;
        assert_err(second, Status::Conflict, MERGE_RUNNING, "a second attempt");

        let refused = f.svc.settle_answer(&attempt, Ok(PushOutcome::NotSent(locked()))).await;
        assert_eq!(refused.unwrap(), Settled::Closed("locked".to_string()));
        let again = try_attempt(&f, &mr, &person, Kind::Squash).await.unwrap();
        assert_eq!(state(&p, &again).await, "open");
        let refused = f.svc.settle_answer(&again, Ok(PushOutcome::NotSent(locked()))).await;
        assert_eq!(refused.unwrap(), Settled::Closed("locked".to_string()));
        assert_eq!(close().await.unwrap().state, "closed");
        let late = try_attempt(&f, &mr, &person, Kind::Merge).await;
        assert_err(late, Status::Conflict, NOT_OPEN, "an attempt on a closed request");
    })
    .await;
}

#[tokio::test]
async fn a_push_that_was_not_sent_closes_at_once_and_reads_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let answers: [(Result<PushOutcome, Error>, &str); 5] = [
            (Ok(PushOutcome::NotSent(locked())), "locked"),
            (Ok(PushOutcome::NotSent(PushRefusal::TooLate)), "too_late"),
            (Ok(PushOutcome::NotSent(PushRefusal::TargetMoved)), TARGET_MOVED),
            (Err(Error::invalid("malformed")), NOT_SENT),
            (Err(Error::not_found("no such method")), NOT_SENT),
        ];
        for (answer, reason) in answers {
            let (mr, attempt, _) = attempted(&f, &repository).await;
            f.lore.head_calls.lock().unwrap().clear();
            let settled = f.svc.settle_answer(&attempt, answer).await.unwrap();
            assert_eq!(settled, Settled::Closed(reason.to_string()));
            assert!(f.lore.head_calls.lock().unwrap().is_empty(), "{reason}");
            let (state, stored_reason, _, sent, ..) = row(&p, &attempt).await;
            assert_eq!(
                (state.as_str(), stored_reason.as_str(), sent),
                ("closed", reason, false)
            );
            assert_eq!(stored(&f, &mr).await.state, STATE_OPEN);
        }
    })
    .await;
}

/// Each unclear answer over each thing the target can say.
#[tokio::test]
async fn an_unclear_answer_is_decided_by_the_history() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        type Answer = fn() -> Result<PushOutcome, Error>;
        // The answer, its reason once the target moved, whether an unmoved target closes at once, and its reason
        // after the wait.
        let answers: [(Answer, &str, bool, &str); 4] = [
            (
                || Ok(PushOutcome::Refused(PushRefusal::TargetMoved)),
                TARGET_MOVED,
                true,
                "",
            ),
            (
                || Ok(PushOutcome::Refused(PushRefusal::NotAllowed)),
                "not_allowed",
                false,
                "not_allowed",
            ),
            (|| Ok(PushOutcome::Unanswered), TARGET_MOVED, false, TIMED_OUT),
            (|| Err(unread()), TARGET_MOVED, false, TIMED_OUT),
        ];
        for (n, (answer, moved, at_once, timed_out)) in answers.into_iter().enumerate() {
            sqlx::query("UPDATE review.merge_attempts SET sent = false WHERE repository = $1 AND state = 'closed'")
                .bind(&repository)
                .execute(&p)
                .await
                .unwrap();
            let (mr, attempt, _) = attempted(&f, &repository).await;
            land(&f, &mr);
            let settled = f.svc.settle_answer(&attempt, answer()).await.unwrap();
            assert_eq!(settled, Settled::Merged, "{n}: it landed");
            assert_eq!(recorded(&p, &mr).await.0, 1, "{n}");

            let (mr, attempt, _) = attempted(&f, &repository).await;
            target_at(&f, &mr, &rev('d'), &[]);
            let settled = f.svc.settle_answer(&attempt, answer()).await.unwrap();
            assert_eq!(
                settled,
                Settled::Closed(moved.to_string()),
                "{n}: another push was first"
            );
            assert_eq!(recorded(&p, &mr).await.0, 0, "{n}");

            let (_, attempt, _) = attempted(&f, &repository).await;
            let settled = f.svc.settle_answer(&attempt, answer()).await.unwrap();
            if at_once {
                assert_eq!(
                    settled,
                    Settled::Closed(moved.to_string()),
                    "{n}: loreserver said it moved"
                );
                continue;
            }
            assert_eq!(settled, Settled::Running, "{n}: it may still land");
            assert_eq!(look(&f, &p, &repository).await, running(), "{n}");
            deadline_ago(&p, &attempt, 301.0).await;
            assert_eq!(look(&f, &p, &repository).await, closed(timed_out), "{n}");
        }
    })
    .await;
}

#[tokio::test]
async fn the_worker_closes_at_once_when_the_target_moved() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, attempt, _) = attempted(&f, &repository).await;
        target_at(&f, &mr, &rev('d'), &[]);
        assert_eq!(look(&f, &p, &repository).await, closed(TARGET_MOVED));
        assert_eq!(state(&p, &attempt).await, "closed");

        let (mr, attempt, _) = attempted(&f, &repository).await;
        f.lore.unknown.lock().unwrap().push(mr.target_branch.clone());
        assert_eq!(
            look(&f, &p, &repository).await,
            running(),
            "a deleted branch can come back"
        );
        deadline_ago(&p, &attempt, 301.0).await;
        assert_eq!(look(&f, &p, &repository).await, closed(TARGET_GONE));
    })
    .await;
}

#[tokio::test]
async fn a_read_that_failed_or_was_cut_short_decides_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, attempt, _) = attempted(&f, &repository).await;
        target_at(&f, &mr, &rev('d'), &[]);
        deadline_ago(&p, &attempt, 301.0).await;
        let refused = || Ok(PushOutcome::Refused(PushRefusal::TargetMoved));

        *f.lore.truncated.lock().unwrap() = true;
        assert_eq!(
            f.svc.settle_answer(&attempt, refused()).await.unwrap(),
            Settled::Running
        );
        assert_eq!(
            look(&f, &p, &repository).await,
            vec![Outcome::Retry],
            "a cut-short walk"
        );
        *f.lore.truncated.lock().unwrap() = false;
        *f.lore.failure.lock().unwrap() = Some(unread);
        assert_eq!(
            f.svc.settle_answer(&attempt, refused()).await.unwrap(),
            Settled::Running
        );
        assert_eq!(look(&f, &p, &repository).await, vec![Outcome::Retry], "a failed walk");
        *f.lore.failure.lock().unwrap() = None;
        *f.lore.head_failure.lock().unwrap() = Some(unread);
        assert_eq!(look(&f, &p, &repository).await, vec![Outcome::Retry], "an unread head");
        assert!(attempts_pass(&f, &repository).await.is_empty(), "it backs off");
        *f.lore.head_failure.lock().unwrap() = None;
        assert_eq!(state(&p, &attempt).await, "open");

        // A walk cut short after it met the revision did meet it.
        *f.lore.truncated.lock().unwrap() = true;
        target_at(&f, &mr, &rev('d'), &[&merge()]);
        assert_eq!(look(&f, &p, &repository).await, merged());
    })
    .await;
}

#[tokio::test]
async fn a_merge_that_landed_as_another_revision_is_recorded_as_that_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, attempt, _) = attempted(&f, &repository).await;
        let landed = PushOutcome::LandedAs {
            revision: rev('9'),
            number: 8,
        };
        let settled = f.svc.settle_answer(&attempt, Ok(landed)).await.unwrap();
        assert_eq!(settled, Settled::Merged);
        assert_eq!(stored(&f, &mr).await.merge_revision, rev('9'));
        assert_eq!(row(&p, &attempt).await.2, rev('9'));
        let event = &events_of(&p, "review.merged", &mr.id).await[0];
        assert_eq!(event["merge_revision"].as_str(), Some(rev('9').as_str()));
    })
    .await;
}

#[tokio::test]
async fn attempts_go_with_their_repository() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![repository.clone()], Vec::new(), async move {
        let _serial = PASSES.lock().await;
        let _purges = PURGES.lock().await;
        let (mr, attempt, _) = attempted(&f, &repository).await;
        land(&f, &mr);
        repository_changed(&f, &p, &repository, lorehubevents::CHANGE_UNREGISTERED).await;
        assert!(
            look(&f, &p, &repository).await.is_empty(),
            "the worker leaves it to the sweep"
        );
        let landed = || Ok(PushOutcome::Landed { number: 7 });
        assert_eq!(f.svc.settle_answer(&attempt, landed()).await.unwrap(), Settled::Gone);
        assert_eq!(recorded(&p, &mr).await, (0, 0, 0));

        sweep(&f, &p, 64).await;
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM review.merge_attempts WHERE repository = $1")
            .bind(&repository)
            .fetch_one(&p)
            .await
            .unwrap();
        assert_eq!(left, 0);
        assert_eq!(f.svc.settle_answer(&attempt, landed()).await.unwrap(), Settled::Gone);
    })
    .await;
}

#[tokio::test]
async fn a_purged_person_leaves_the_attempts_and_the_record_names_nobody() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let users: [String; 3] = [user(), user(), user()];
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![repository.clone()], users.to_vec(), async move {
        let _serial = PASSES.lock().await;
        let _purges = PURGES.lock().await;
        let mut made = Vec::new();
        for person in &users {
            f.authz.grant_write(person, &repository);
            let mr = open_request(&f, &repository, &lore_id(), &lore_id()).await;
            let attempt = try_attempt(&f, &mr, person, Kind::Merge).await.unwrap();
            made.push((mr, attempt));
        }
        let (planted, closed_one, open_one) = (&made[0], &made[1], &made[2]);
        let nobody = (None, String::new());

        user_deleted(&f, &p, &users[0]).await;
        let landed = Ok(PushOutcome::Landed { number: 7 });
        assert_eq!(f.svc.settle_answer(&planted.1, landed).await.unwrap(), Settled::Merged);
        assert_eq!(merged_by(&p, &planted.0.id).await, nobody, "before the sweep");

        let refused = Ok(PushOutcome::NotSent(locked()));
        f.svc.settle_answer(&closed_one.1, refused).await.unwrap();
        user_deleted(&f, &p, &users[1]).await;
        user_deleted(&f, &p, &users[2]).await;
        fired(&f, &p, "user-purge").await;
        for (n, (_, attempt)) in made.iter().enumerate() {
            let (.., person, handle) = row(&p, attempt).await;
            assert_eq!((person, handle), nobody, "attempt {n}");
        }
        land(&f, &open_one.0);
        assert_eq!(look(&f, &p, &repository).await, merged());
        assert_eq!(merged_by(&p, &open_one.0.id).await, nobody, "after it");
        let event = &events_of(&p, "review.merged", &open_one.0.id).await[0];
        assert!(event["merged_by_id"].is_null());
        assert_eq!(event["merged_by_handle"], "");
    })
    .await;
}

#[tokio::test]
async fn two_workers_record_one_merge() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        cleanup_rule(&p, &repository).await;
        let (mr, _, _) = attempted(&f, &repository).await;
        land(&f, &mr);
        let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        f.lore
            .gates
            .lock()
            .unwrap()
            .push_back((entered.clone(), release.clone()));
        let (slow, first) = (f.clone(), p.clone());
        let id = repository.clone();
        let slow = tokio::spawn(async move { look(&slow, &first, &id).await });
        tokio::time::timeout(Duration::from_secs(60), entered.notified())
            .await
            .expect("the first worker reads the history");
        assert!(
            attempts_pass(&f, &repository).await.is_empty(),
            "a claimed attempt is not due for the other"
        );
        // The first one's lease ran out.
        assert_eq!(look(&f, &p, &repository).await, merged());
        release.notify_one();
        assert_eq!(slow.await.unwrap(), merged());
        assert_eq!(recorded(&p, &mr).await, (1, 1, 1));
    })
    .await;
}

#[tokio::test]
async fn a_new_merge_first_records_one_the_target_already_holds() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, attempt, person) = attempted(&f, &repository).await;
        assert_eq!(
            f.svc
                .settle_answer(&attempt, Ok(PushOutcome::NotSent(locked())))
                .await
                .unwrap(),
            Settled::Closed("locked".into())
        );
        f.lore.calls.lock().unwrap().clear();
        assert!(!f.svc.record_if_landed(&mr).await.unwrap());
        assert!(
            f.lore.calls.lock().unwrap().is_empty(),
            "a push never sent is not looked for"
        );

        let attempt = try_attempt(&f, &mr, &person, Kind::Squash).await.unwrap();
        deadline_ago(&p, &attempt, 301.0).await;
        assert_eq!(look(&f, &p, &repository).await, closed(TIMED_OUT));
        *f.lore.truncated.lock().unwrap() = true;
        assert!(
            !f.svc.record_if_landed(&mr).await.unwrap(),
            "the head it was built on does not hold it"
        );
        target_at(&f, &mr, &rev('d'), &[]);
        assert_err(
            f.svc.record_if_landed(&mr).await,
            Status::Conflict,
            EARLIER_MERGE_UNKNOWN,
            "a cut-short walk",
        );
        *f.lore.truncated.lock().unwrap() = false;
        assert_eq!(stored(&f, &mr).await.state, STATE_OPEN);
        // The squash is there without the source head.
        target_at(&f, &mr, &rev('d'), &[&merge()]);
        assert!(f.svc.record_if_landed(&mr).await.unwrap());
        assert_eq!(recorded(&p, &mr).await.0, 1);
        assert_eq!(merged_by(&p, &mr.id).await, (Some(person), "Mia#0003".to_string()));
        assert_eq!(state(&p, &attempt).await, "merged");
    })
    .await;
}
