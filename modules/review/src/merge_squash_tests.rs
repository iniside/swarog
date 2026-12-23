//! Squashes over the fake lorehub, one test at a time (`PASSES`): the target then holds the squashed revision and
//! never the source head, so only the attempt tells what became of a push.

use super::branch_deletes::delete_pass;
use super::merge_attempts::{
    attempts_pass, cleanup_rule, closed, deadline_ago, look, merge, merged, recorded, row, target_at, try_attempt,
};
use super::merge_checks::{merged_by, open_request, pass, push_by, PASSES};
use super::merge_now::{attempts, entered, gate, merge_with, ready, stored, view, TOKEN};
use super::*;
use crate::branch_deletes::Outcome as DeleteOutcome;
use crate::checks::{EARLIER_MERGE_UNKNOWN, MERGE_RUNNING};
use crate::merge_attempts::{Kind, TIMED_OUT};
use crate::store_merge_attempts::Attempt;
use lorehubapi::{PushOutcome, PushRefusal};
use reviewapi::{MergeAnswer, MERGE_MERGED, MERGE_PENDING, MERGE_REFUSED};

async fn squash(f: &Fixture, who: &str, mr: &MergeRequest) -> Result<MergeAnswer, Error> {
    merge_with(f, who, mr, "squash", TOKEN).await
}

fn spawn_squash(f: &Fixture, who: &str, mr: &MergeRequest) -> tokio::task::JoinHandle<Result<MergeAnswer, Error>> {
    let (f, who, mr) = (f.clone(), who.to_string(), mr.clone());
    tokio::spawn(async move { squash(&f, &who, &mr).await })
}

/// A squash of `mr` given up without a word of what became of it.
async fn given_up(f: &Fixture, p: &PgPool, mr: &MergeRequest, person: &str) -> Attempt {
    let attempt = try_attempt(f, mr, person, Kind::Squash).await.unwrap();
    deadline_ago(p, &attempt, 301.0).await;
    assert_eq!(look(f, p, &mr.repository).await, closed(TIMED_OUT));
    attempt
}

fn pushes(f: &Fixture) -> usize {
    f.merges.pushes.lock().unwrap().len()
}

fn unread() -> Error {
    Error::unavailable("fake lorehub: too slow")
}

#[tokio::test]
async fn a_squash_is_recorded_and_cleaned_up_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        cleanup_rule(&p, &repository).await;
        let (mr, person) = ready(&f, &repository).await;
        let answer = squash(&f, &person, &mr).await.unwrap();
        let (build, push) = (
            f.merges.builds.lock().unwrap().remove(0),
            f.merges.pushes.lock().unwrap().remove(0),
        );
        assert_eq!(
            (answer.state.as_str(), &answer.merge_revision),
            (MERGE_MERGED, &push.revision)
        );
        let (n, title, source) = (mr.number, &mr.title, &mr.source_branch);
        assert_eq!(
            build.message,
            format!("Merge branch-{source}: {title} (!{n})\n\nMerge request !{n}, squashed in the portal.")
        );
        assert!(build.squash);
        assert_eq!(push.squash_of.as_ref(), Some(&mr.source_head));

        let (target, landed) = (&mr.target_branch, &push.revision);
        push_by(&f, &p, &repository, target, &head_of(target), landed, Some(&person)).await;
        pass(&f, &repository).await;
        assert!(attempts_pass(&f, &repository).await.is_empty());
        let after = stored(&f, &mr).await;
        assert_eq!(
            (after.state.as_str(), &after.merge_revision, &after.source_head),
            ("merged", landed, &mr.source_head)
        );
        assert_eq!(
            merged_by(&p, &mr.id).await,
            (Some(person.clone()), "Mia#0003".to_string())
        );
        assert_eq!(recorded(&p, &mr).await, (1, 1, 1));
        assert_eq!(delete_pass(&f, &repository).await, vec![DeleteOutcome::Deleted]);
        assert_eq!(view(&f, &person, &mr).await.merged_kind, "squash");
        assert!(squash(&f, &person, &mr).await.is_err());
        assert_eq!(pushes(&f), 0, "merged already");
    })
    .await;
}

#[tokio::test]
async fn a_squash_whose_answer_was_lost_is_found_by_its_revision() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        *f.merges.lose_answer.lock().unwrap() = true;
        let (mr, person) = ready(&f, &repository).await;
        let answer = squash(&f, &person, &mr).await.unwrap();
        assert_eq!(answer.state, MERGE_MERGED, "the target is read at once");
        assert_eq!(recorded(&p, &mr).await.0, 1);

        // Nor can the target be read: nobody pushes again before the worker read it.
        let (mr, person) = ready(&f, &repository).await;
        f.merges.pushes.lock().unwrap().clear();
        let pushed = gate();
        *f.merges.push_gate.lock().unwrap() = Some(pushed.clone());
        let squashing = spawn_squash(&f, &person, &mr);
        entered(&pushed).await;
        *f.lore.head_failure.lock().unwrap() = Some(unread);
        pushed.1.notify_one();
        assert_eq!(squashing.await.unwrap().unwrap().state, MERGE_PENDING);
        for kind in ["squash", "merge"] {
            let again = merge_with(&f, &person, &mr, kind, TOKEN).await;
            assert_err(again, Status::Conflict, MERGE_RUNNING, kind);
        }
        *f.lore.head_failure.lock().unwrap() = None;
        assert_eq!(look(&f, &p, &repository).await, merged());
        assert_eq!((pushes(&f), recorded(&p, &mr).await.0), (1, 1));
        assert_eq!(attempts(&p, &mr).await, ["merged"]);
    })
    .await;
}

#[tokio::test]
async fn a_squash_stopped_after_its_push_is_recorded_by_the_worker() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        cleanup_rule(&p, &repository).await;
        let (mr, person) = ready(&f, &repository).await;
        try_attempt(&f, &mr, &person, Kind::Squash).await.unwrap();
        target_at(&f, &mr, &rev('d'), &[&merge()]);
        let target = &mr.target_branch;
        push_by(&f, &p, &repository, target, &head_of(target), &rev('d'), None).await;
        pass(&f, &repository).await;
        assert_eq!(stored(&f, &mr).await.state, "open", "the detection cannot find it");
        assert_eq!(look(&f, &p, &repository).await, merged());
        assert_eq!(stored(&f, &mr).await.merge_revision, merge());
        assert_eq!(recorded(&p, &mr).await, (1, 1, 1));
        assert_eq!(view(&f, &person, &mr).await.merged_kind, "squash");
    })
    .await;
}

/// The earlier squash lands after the new merge looked for it, so it is below the revision just built.
#[tokio::test]
async fn a_squash_that_lands_while_the_next_one_is_built_is_not_pushed_again() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        for cut_short in [true, false] {
            let (mr, person) = ready(&f, &repository).await;
            given_up(&f, &p, &mr, &person).await;
            let built = gate();
            *f.merges.build_gate.lock().unwrap() = Some(built.clone());
            let squashing = spawn_squash(&f, &person, &mr);
            entered(&built).await;
            let below = if cut_short { Vec::new() } else { vec![merge()] };
            let below: Vec<&str> = below.iter().map(String::as_str).collect();
            target_at(&f, &mr, &rev('d'), &below);
            *f.lore.truncated.lock().unwrap() = cut_short;
            built.1.notify_one();
            let answer = squashing.await.unwrap();
            *f.lore.truncated.lock().unwrap() = false;
            if cut_short {
                assert_err(answer, Status::Conflict, EARLIER_MERGE_UNKNOWN, "a history cut short");
                assert_eq!(stored(&f, &mr).await.state, "open");
                assert_eq!(attempts(&p, &mr).await, ["closed"]);
                target_at(&f, &mr, &rev('d'), &[]);
                assert_eq!(look(&f, &p, &repository).await, closed(TIMED_OUT));
            } else {
                let answer = answer.unwrap();
                assert_eq!((answer.state.as_str(), answer.merge_revision), (MERGE_MERGED, merge()));
                assert_eq!(recorded(&p, &mr).await.0, 1);
            }
            assert_eq!(pushes(&f), 0, "{cut_short}");
        }

        // What was looked at is not what the new one was built on.
        let (mr, person) = ready(&f, &repository).await;
        given_up(&f, &p, &mr, &person).await;
        *f.merges.build_on.lock().unwrap() = Some(rev('e'));
        let refused = squash(&f, &person, &mr).await.unwrap();
        assert_eq!(refused.state, MERGE_REFUSED);
        assert_eq!(refused.refusal.unwrap().reason, "target_moved");
        assert_eq!(pushes(&f), 0);
        assert_eq!(attempts(&p, &mr).await, ["closed"]);
    })
    .await;
}

#[tokio::test]
async fn a_squash_that_lands_under_a_closed_request_merges_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, person) = ready(&f, &repository).await;
        given_up(&f, &p, &mr, &person).await;
        let author = Identity::user(&mr.author_id);
        assert_eq!(
            f.svc.close(author.clone(), mr.id.clone()).await.unwrap().state,
            "closed"
        );
        target_at(&f, &mr, &rev('d'), &[&merge()]);
        assert_eq!(look(&f, &p, &repository).await, merged());
        let after = stored(&f, &mr).await;
        assert_eq!((after.state.as_str(), after.merge_revision), ("merged", merge()));
        assert_eq!(recorded(&p, &mr).await.0, 1);
        assert!(f.svc.reopen(author, mr.id.clone()).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn an_attempt_proven_dead_is_not_looked_for_again() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (mr, person) = ready(&f, &repository).await;
        let dead = given_up(&f, &p, &mr, &person).await;
        *f.merges.refuse_push.lock().unwrap() = Some(|| Ok(PushOutcome::NotSent(PushRefusal::NotAllowed)));
        let walks = || std::mem::take(&mut *f.lore.calls.lock().unwrap()).len();
        walks();
        target_at(&f, &mr, &rev('d'), &[]);
        assert_eq!(squash(&f, &person, &mr).await.unwrap().state, MERGE_REFUSED);
        assert_eq!(walks(), 1);
        assert!(!row(&p, &dead).await.3);
        assert_eq!(squash(&f, &person, &mr).await.unwrap().state, MERGE_REFUSED);
        assert_eq!(walks(), 0, "it can never land");
        assert!(look(&f, &p, &repository).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn the_time_that_ran_out_never_denies_a_recorded_merge() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (landed, mia) = ready(&f, &repository).await;
        given_up(&f, &p, &landed, &mia).await;
        let (open, ola) = ready(&f, &repository).await;
        let mut waiting = Vec::new();
        for (mr, person) in [(&landed, &mia), (&open, &ola)] {
            let built = gate();
            *f.merges.build_gate.lock().unwrap() = Some(built.clone());
            waiting.push(spawn_squash(&f, person, mr));
            entered(&built).await;
        }
        target_at(&f, &landed, &rev('d'), &[&merge()]);
        assert_eq!(look(&f, &p, &repository).await, merged());
        let late = waiting.pop().unwrap().await.unwrap().unwrap_err();
        assert_eq!(late.status, Status::Unavailable);
        assert!(
            late.msg.contains("reload") && !late.msg.contains("nothing was merged"),
            "{}",
            late.msg
        );
        let answer = waiting.pop().unwrap().await.unwrap().unwrap();
        assert_eq!((answer.state.as_str(), answer.merge_revision), (MERGE_MERGED, merge()));
        assert_eq!(pushes(&f), 0);
    })
    .await;
}

#[tokio::test]
async fn a_new_request_of_a_squashed_branch_stays_open_until_its_own_merge() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let (first, person) = ready(&f, &repository).await;
        let (source, target) = (&first.source_branch, &first.target_branch);
        assert_eq!(squash(&f, &person, &first).await.unwrap().state, MERGE_MERGED);
        let squashed = f.merges.head(target);

        let second = open_request(&f, &repository, source, target).await;
        assert_eq!(second.source_head, first.source_head);
        push_by(&f, &p, &repository, target, &head_of(target), &squashed, Some(&person)).await;
        pass(&f, &repository).await;
        assert!(look(&f, &p, &repository).await.is_empty());
        assert_eq!(stored(&f, &second).await.state, "open");
        assert_eq!(recorded(&p, &second).await, (0, 0, 0));

        super::merge_now::override_gate(&f, &second).await;
        let answer = merge_with(&f, &person, &second, "merge", TOKEN).await.unwrap();
        assert_eq!(answer.state, MERGE_MERGED);
        assert_ne!(answer.merge_revision, squashed);
        assert_eq!(view(&f, &person, &second).await.merged_kind, "merge");
        assert_eq!(stored(&f, &first).await.merge_revision, squashed);
        for mr in [&first, &second] {
            assert_eq!(recorded(&p, mr).await.0, 1);
        }
    })
    .await;
}

#[tokio::test]
async fn a_lorehub_that_cannot_squash_gets_no_push() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        *f.merges.old.lock().unwrap() = true;
        let (mr, person) = ready(&f, &repository).await;
        let refused = squash(&f, &person, &mr).await;
        assert_err(refused, Status::Invalid, "does not squash", "a merge was built");
        assert_eq!(pushes(&f), 0);
        assert!(attempts(&p, &mr).await.is_empty());
        let answer = merge_with(&f, &person, &mr, "merge", TOKEN).await.unwrap();
        assert_eq!(answer.state, MERGE_MERGED);
    })
    .await;
}
