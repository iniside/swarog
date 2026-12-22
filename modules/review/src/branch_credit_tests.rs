//! Whom the timeline names for a deleted source branch, and which merged requests the rule leaves alone, over the fake
//! lorehub, one test at a time (`PASSES`).

use reviewapi::*;
use tokio::sync::Notify;

use super::branch_deletes::{
    create_with_source, delete_one, delete_pass, make_due, merge, merged_request, owner, row, script, set_cleanup,
    unscript, KINDS,
};
use super::merge_checks::{open_request, pass, push_by, PASSES};
use super::purge::reader;
use super::source_checks::{rows, source_pass, stored, unarchive};
use super::*;
use crate::branch_deletes::Outcome;

/// An open request from a new branch at `head`, not at a head of its own.
async fn open_at(f: &Fixture, repository: &str, target: &str, head: &str) -> MergeRequest {
    let source = lore_id();
    f.lore.heads.lock().unwrap().insert(source.clone(), head.to_string());
    let mr = open_request(f, repository, &source, target).await;
    assert_eq!(mr.source_head, head);
    mr
}

#[tokio::test]
async fn a_deletion_after_an_unchecked_restore_is_named_too() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let first = reader(&f, &repository, "Wes#0004");
        let second = reader(&f, &repository, "Ida#0005");
        let mr = merged_request(&f, &p, &repository, &target).await;
        assert_eq!(delete_one(&f, &first, &mr.id).await.result, DELETION_DELETED);
        source_pass(&f, &repository).await;
        // Brought back, and no check has seen it: the timeline still shows the branch deleted.
        unarchive(&f, &mr.source_branch);
        assert_eq!(delete_one(&f, &second, &mr.id).await.result, DELETION_DELETED);
        assert_eq!(
            rows(&p, &mr.id, &KINDS).await,
            vec![
                row(TIMELINE_BRANCH_DELETED, Some(&first), &mr.source_head),
                row(TIMELINE_BRANCH_DELETED, Some(&second), &mr.source_head),
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn a_deletion_only_asked_for_shows_the_branch_gone() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let writer = reader(&f, &repository, "Wes#0004");
        let mr = merged_request(&f, &p, &repository, &target).await;
        script(&f, &mr, ArchiveScript::LoseAnswer);
        for _ in 0..2 {
            assert_eq!(delete_one(&f, &writer, &mr.id).await.result, DELETION_UNKNOWN);
            make_due(&p, &repository).await;
            assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Deleted]);
        }
        let asked = row(TIMELINE_BRANCH_DELETION_ASKED, Some(&writer), "");
        assert_eq!(
            rows(&p, &mr.id, &KINDS).await,
            vec![asked.clone()],
            "the second finds it shown"
        );
        unscript(&f);
        unarchive(&f, &mr.source_branch);
        source_pass(&f, &repository).await;
        assert_eq!(
            rows(&p, &mr.id, &KINDS).await,
            vec![asked, row(TIMELINE_SOURCE_RESTORED, None, &mr.source_head)]
        );
    })
    .await;
}

/// An empty branch from the target's head, and one from an older revision.
#[tokio::test]
async fn the_rule_leaves_the_branch_of_a_request_that_brought_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let boss = owner(&f, &repository);
        set_cleanup(&f, &boss, &repository, true, 0).await.unwrap();
        let (target, older) = (lore_id(), rev('e'));
        f.lore
            .histories
            .lock()
            .unwrap()
            .insert(head_of(&target), vec![older.clone()]);
        for head in [head_of(&target), older] {
            let mr = open_at(&f, &repository, &target, &head).await;
            merge(&f, &p, &mr).await;
            assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Kept]);
            let kept = row(TIMELINE_BRANCH_KEPT, None, KEPT_NOTHING_MERGED);
            assert_eq!(rows(&p, &mr.id, &KINDS).await, vec![kept.clone()]);
            assert!(f.lore.archive_calls.lock().unwrap().is_empty());

            // A person may still delete it.
            assert_eq!(delete_one(&f, &boss, &mr.id).await.result, DELETION_DELETED);
            assert_eq!(
                rows(&p, &mr.id, &KINDS).await,
                vec![kept, row(TIMELINE_BRANCH_DELETED, Some(&boss), &head)]
            );
            f.lore.archive_calls.lock().unwrap().clear();
        }
    })
    .await;
}

#[tokio::test]
async fn the_rule_deletes_a_branch_that_got_its_first_revision_later() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let boss = owner(&f, &repository);
        set_cleanup(&f, &boss, &repository, true, 0).await.unwrap();
        let target = lore_id();
        let empty = open_at(&f, &repository, &target, &head_of(&target)).await;
        let first = rev('c');
        f.lore
            .heads
            .lock()
            .unwrap()
            .insert(empty.source_branch.clone(), first.clone());
        push_by(
            &f,
            &p,
            &repository,
            &empty.source_branch,
            &empty.source_head,
            &first,
            None,
        )
        .await;
        pass(&f, &repository).await;
        let mr = stored(&f, &empty.id).await;
        assert_eq!((&mr.source_head, &mr.base_head), (&first, &empty.base_head));
        merge(&f, &p, &mr).await;
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Deleted]);
        assert_eq!(
            rows(&p, &mr.id, &KINDS).await,
            vec![row(TIMELINE_BRANCH_DELETED_BY_RULE, None, &first)]
        );
    })
    .await;
}

/// The target's head becomes the source head itself, which the target did not hold at the opening.
#[tokio::test]
async fn the_rule_deletes_after_a_fast_forward_merge() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let boss = owner(&f, &repository);
        set_cleanup(&f, &boss, &repository, true, 0).await.unwrap();
        let mr = open_request(&f, &repository, &lore_id(), &lore_id()).await;
        f.lore.merged.lock().unwrap().push(mr.source_head.clone());
        let (base, head) = (&mr.base_head, &mr.source_head);
        push_by(&f, &p, &repository, &mr.target_branch, base, head, None).await;
        pass(&f, &repository).await;
        f.lore.calls.lock().unwrap().clear();
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Deleted]);
        assert_eq!(
            *f.lore.calls.lock().unwrap(),
            vec![(base.clone(), "0".repeat(64), 1)],
            "asked of the history the request was opened on"
        );
        assert_eq!(
            rows(&p, &mr.id, &KINDS).await,
            vec![row(TIMELINE_BRANCH_DELETED_BY_RULE, None, head)]
        );
    })
    .await;
}

#[tokio::test]
async fn the_rule_leaves_a_branch_whose_history_cannot_be_read() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let boss = owner(&f, &repository);
        set_cleanup(&f, &boss, &repository, true, 0).await.unwrap();
        let next = || async {
            let mr = open_request(&f, &repository, &lore_id(), &lore_id()).await;
            merge(&f, &p, &mr).await;
            mr
        };
        let unread = vec![row(TIMELINE_BRANCH_KEPT, None, KEPT_HISTORY_UNREAD)];

        let long = next().await;
        *f.lore.truncated.lock().unwrap() = true;
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Kept]);
        *f.lore.truncated.lock().unwrap() = false;
        assert_eq!(rows(&p, &long.id, &KINDS).await, unread);

        let broken = next().await;
        *f.lore.failure.lock().unwrap() = Some(|| Error::internal("fake lorehub: a state that does not check out"));
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Kept]);
        *f.lore.failure.lock().unwrap() = None;
        assert_eq!(rows(&p, &broken.id, &KINDS).await, unread);

        let away = next().await;
        *f.lore.unavailable.lock().unwrap() = true;
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Retry]);
        assert!(f.lore.archive_calls.lock().unwrap().is_empty(), "nothing was asked for");
        *f.lore.unavailable.lock().unwrap() = false;
        make_due(&p, &repository).await;
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Deleted]);
        // The row's second attempt, but the first deletion lorehub was asked for: it says so itself.
        assert_eq!(
            rows(&p, &away.id, &KINDS).await,
            vec![row(TIMELINE_BRANCH_DELETED_BY_RULE, None, &away.source_head)]
        );
    })
    .await;
}

/// The history read is slow; what happens meanwhile counts.
#[tokio::test]
async fn the_rule_reads_the_requests_and_itself_after_the_history() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let boss = owner(&f, &repository);
        set_cleanup(&f, &boss, &repository, true, 0).await.unwrap();
        let reading = || async {
            let mr = open_request(&f, &repository, &lore_id(), &lore_id()).await;
            merge(&f, &p, &mr).await;
            // The next request from the branch is not merged with it.
            f.lore.merged.lock().unwrap().clear();
            let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
            f.lore
                .gates
                .lock()
                .unwrap()
                .push_back((entered.clone(), release.clone()));
            let passing = {
                let (f, repository) = (f.clone(), repository.clone());
                tokio::spawn(async move { delete_pass(&f, &repository).await })
            };
            entered.notified().await;
            (mr, release, passing)
        };

        let (used, release, passing) = reading().await;
        let user = create_with_source(&f, &repository, &used.source_branch, 0).await;
        release.notify_one();
        assert_eq!(passing.await.unwrap(), vec![Outcome::Kept]);
        assert_eq!(
            rows(&p, &used.id, &KINDS).await,
            vec![row(TIMELINE_BRANCH_KEPT, None, &format!("in_use {}", user.number))]
        );

        let (off, release, passing) = reading().await;
        set_cleanup(&f, &boss, &repository, false, 1).await.unwrap();
        release.notify_one();
        assert_eq!(passing.await.unwrap(), vec![Outcome::Dropped]);
        assert!(rows(&p, &off.id, &KINDS).await.is_empty());
        assert!(f.lore.archive_calls.lock().unwrap().is_empty());
    })
    .await;
}

/// The rule's first try ends in the history read, so a branch gone afterwards was not asked for by it, whoever finds it.
#[tokio::test]
async fn a_rule_that_never_asked_is_not_named() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let boss = owner(&f, &repository);
        let mut revision = 0;
        for found_by in ["the rule", "the rule, off", "a person"] {
            set_cleanup(&f, &boss, &repository, true, revision).await.unwrap();
            let mr = open_request(&f, &repository, &lore_id(), &lore_id()).await;
            merge(&f, &p, &mr).await;
            *f.lore.unavailable.lock().unwrap() = true;
            assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Retry]);
            *f.lore.unavailable.lock().unwrap() = false;
            f.lore.archived.lock().unwrap().push(mr.source_branch.clone());
            if found_by == "a person" {
                assert_eq!(delete_one(&f, &boss, &mr.id).await.result, DELETION_ALREADY_DELETED);
            }
            let off = found_by == "the rule, off";
            if off {
                set_cleanup(&f, &boss, &repository, false, revision + 1).await.unwrap();
            }
            make_due(&p, &repository).await;
            let ended = if off { Outcome::Dropped } else { Outcome::Deleted };
            assert_eq!(delete_pass(&f, &repository).await, vec![ended], "{found_by}");
            assert!(rows(&p, &mr.id, &KINDS).await.is_empty(), "{found_by}");
            revision += if off { 2 } else { 1 };
        }
    })
    .await;
}
