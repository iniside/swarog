//! `delete_source_branches`, the rule (`set_branch_cleanup`) and the deletion passes over the fake lorehub, one
//! test at a time (`PASSES`).

use lorehubapi::ArchiveRefusal;
use reviewapi::*;
use tokio::sync::{watch, Notify};

use super::merge_checks::{open_request, pass, push_by, PASSES};
use super::purge::{fired, reader, repository_changed, user_deleted, with_purge_cleanup};
use super::source_checks::{rows, shown, source_pass, stored};
use super::*;
use crate::branch_deletes::{run_pass, Outcome};
use crate::checks::{CLEANUP_MOVED, MAY_NOT_SET_CLEANUP};
use crate::merge_checks::ROWS_PER_PASS;

pub(super) const KINDS: [&str; 7] = [
    TIMELINE_BRANCH_DELETED,
    TIMELINE_BRANCH_DELETED_BY_RULE,
    TIMELINE_BRANCH_DELETION_ASKED,
    TIMELINE_BRANCH_DELETION_ASKED_BY_RULE,
    TIMELINE_BRANCH_KEPT,
    TIMELINE_SOURCE_DELETED,
    TIMELINE_SOURCE_RESTORED,
];

pub(super) async fn delete_pass(f: &Fixture, repository: &str) -> Vec<Outcome> {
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

pub(super) async fn make_due(pool: &PgPool, repository: &str) {
    sqlx::query("UPDATE review.branch_deletes SET not_before = now() WHERE repository = $1")
        .bind(repository)
        .execute(pool)
        .await
        .unwrap();
}

async fn queued(pool: &PgPool, repository: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM review.branch_deletes WHERE repository = $1")
        .bind(repository)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn delete(f: &Fixture, caller: &str, ids: &[&str]) -> Result<Vec<SourceBranchDeletion>, Error> {
    f.svc
        .delete_source_branches(Identity::user(caller), ids.iter().map(|id| id.to_string()).collect())
        .await
}

/// The one result of `delete` for `id`.
pub(super) async fn delete_one(f: &Fixture, caller: &str, id: &str) -> SourceBranchDeletion {
    let mut results = delete(f, caller, &[id]).await.unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].merge_request_id, id);
    results.remove(0)
}

/// A merged merge request from a new branch into `target`; nothing is queued for it.
pub(super) async fn merged_request(f: &Fixture, pool: &PgPool, repository: &str, target: &str) -> MergeRequest {
    let mr = open_request(f, repository, &lore_id(), target).await;
    source_pass(f, repository).await;
    set_state(pool, &mr.id, "merged").await;
    sqlx::query("UPDATE review.merge_requests SET merged_at = now() WHERE id = $1::uuid")
        .bind(&mr.id)
        .execute(pool)
        .await
        .unwrap();
    stored(f, &mr.id).await
}

/// Merges `mr` through a push of its target, as the merge check finds it.
pub(super) async fn merge(f: &Fixture, pool: &PgPool, mr: &MergeRequest) {
    f.lore.merged.lock().unwrap().push(mr.source_head.clone());
    push_by(f, pool, &mr.repository, &mr.target_branch, &rev('a'), &rev('b'), None).await;
    pass(f, &mr.repository).await;
    assert_eq!(stored(f, &mr.id).await.state, STATE_MERGED);
}

pub(super) async fn set_cleanup(
    f: &Fixture,
    caller: &str,
    repository: &str,
    enabled: bool,
    revision: i64,
) -> Result<BranchCleanup, Error> {
    f.svc
        .set_branch_cleanup(Identity::user(caller), repository.to_string(), enabled, revision)
        .await
}

pub(super) fn owner(f: &Fixture, repository: &str) -> String {
    let id = reader(f, repository, "Own#0001");
    f.authz.grant_action(&id, Some(repository), lorehubapi::OWNER_ACTION);
    id
}

pub(super) fn script(f: &Fixture, mr: &MergeRequest, script: ArchiveScript) {
    f.lore
        .archive_scripts
        .lock()
        .unwrap()
        .insert(mr.source_branch.clone(), script);
}

pub(super) fn unscript(f: &Fixture) {
    f.lore.archive_scripts.lock().unwrap().clear();
}

pub(super) fn row(kind: &str, by: Option<&str>, detail: &str) -> (String, Option<String>, String) {
    (kind.to_string(), by.map(str::to_string), detail.to_string())
}

#[tokio::test]
async fn a_writer_deletes_a_merged_source_and_the_timeline_names_them() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = merged_request(&f, &p, &repository, &target).await;
        let writer = reader(&f, &repository, "Wes#0004");
        let done = delete_one(&f, &writer, &mr.id).await;
        assert_eq!(
            done,
            SourceBranchDeletion {
                merge_request_id: mr.id.clone(),
                result: DELETION_DELETED.into(),
                branch_name: format!("branch-{}", mr.source_branch),
                head: mr.source_head.clone(),
                in_use_by: 0,
            }
        );
        assert_eq!(
            *f.lore.archive_calls.lock().unwrap(),
            vec![(mr.source_branch.clone(), mr.source_head.clone())]
        );
        let expected = vec![row(TIMELINE_BRANCH_DELETED, Some(&writer), &mr.source_head)];
        assert_eq!(rows(&p, &mr.id, &KINDS).await, expected);
        assert_eq!(
            shown(&f, &mr.id).await,
            (true, format!("branch-{}", mr.source_branch)),
            "shown at once"
        );
        assert_eq!(queued(&p, &repository).await, 0);
        assert_eq!(
            source_pass(&f, &repository).await,
            vec![crate::source_checks::Outcome::Deleted]
        );

        assert_eq!(delete_one(&f, &writer, &mr.id).await.result, DELETION_ALREADY_DELETED);
        assert_eq!(rows(&p, &mr.id, &KINDS).await, expected, "a repeat writes nothing");
        assert_eq!(stored(&f, &mr.id).await.state, STATE_MERGED);
    })
    .await;
}

#[tokio::test]
async fn each_request_of_a_bulk_delete_answers_for_itself() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, foreign, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone(), foreign.clone()], async move {
        let _serial = PASSES.lock().await;
        let writer = reader(&f, &repository, "Wes#0004");
        f.directory.insert(&writer, "Wes#0004");
        let fine = merged_request(&f, &p, &repository, &target).await;
        let open = open_request(&f, &repository, &lore_id(), &target).await;
        let as_target = merged_request(&f, &p, &repository, &target).await;
        let stacked = open_request(&f, &repository, &lore_id(), &as_target.source_branch).await;
        let as_source = merged_request(&f, &p, &repository, &target).await;
        let again = create_with_source(&f, &repository, &as_source.source_branch, 1).await;
        let moved = merged_request(&f, &p, &repository, &target).await;
        f.lore
            .heads
            .lock()
            .unwrap()
            .insert(moved.source_branch.clone(), rev('d'));
        let theirs = merged_request(&f, &p, &foreign, &target).await;
        let read_only = merged_request(&f, &p, &foreign, &target).await;
        let refusals = [
            (ArchiveRefusal::Locked, DELETION_LOCKED),
            (ArchiveRefusal::Protected, DELETION_PROTECTED),
            (ArchiveRefusal::DefaultBranch, DELETION_DEFAULT_BRANCH),
            (ArchiveRefusal::NotSetUp, DELETION_NOT_SET_UP),
            (ArchiveRefusal::UnknownBranch, DELETION_UNKNOWN_BRANCH),
            (ArchiveRefusal::ByServer, DELETION_REFUSED),
            (ArchiveRefusal::NoHead, DELETION_HEAD_MOVED),
        ];
        let mut refused = Vec::new();
        for (refusal, result) in refusals {
            let mr = merged_request(&f, &p, &repository, &target).await;
            script(&f, &mr, ArchiveScript::Refuse(refusal));
            refused.push((mr, result));
        }
        let broken = merged_request(&f, &p, &repository, &target).await;
        script(
            &f,
            &broken,
            ArchiveScript::Fail(|| Error::internal("fake lorehub broke")),
        );

        let mut expected: Vec<(String, &str, String, i64)> = vec![
            (fine.id.clone(), DELETION_DELETED, fine.source_head.clone(), 0),
            (open.id.clone(), DELETION_NOT_MERGED, String::new(), 0),
            (as_target.id.clone(), DELETION_IN_USE, String::new(), stacked.number),
            (as_source.id.clone(), DELETION_IN_USE, String::new(), again.number),
            (moved.id.clone(), DELETION_HEAD_MOVED, rev('d'), 0),
            (theirs.id.clone(), DELETION_NOT_FOUND, String::new(), 0),
            (broken.id.clone(), DELETION_FAILED, String::new(), 0),
            ("no-such-id".into(), DELETION_NOT_FOUND, String::new(), 0),
        ];
        for (mr, result) in &refused {
            expected.push((mr.id.clone(), result, String::new(), 0));
        }
        let asked: Vec<&str> = expected.iter().map(|(id, ..)| id.as_str()).collect();
        let got: Vec<(String, String, String, i64)> = delete(&f, &writer, &asked)
            .await
            .unwrap()
            .into_iter()
            .map(|r| (r.merge_request_id, r.result, r.head, r.in_use_by))
            .collect();
        let expected: Vec<(String, String, String, i64)> = expected
            .into_iter()
            .map(|(id, result, head, number)| (id, result.to_string(), head, number))
            .collect();
        assert_eq!(got, expected);

        f.authz.grant_read(&writer, &foreign);
        assert_eq!(delete_one(&f, &writer, &read_only.id).await.result, DELETION_FORBIDDEN);
        for mr in [&as_target, &as_source, &theirs, &read_only] {
            assert!(
                !f.lore
                    .archive_calls
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(branch, _)| *branch == mr.source_branch),
                "a refused branch is never asked for"
            );
        }
        assert_eq!(queued(&p, &repository).await, 0);
        for mr in [&open, &as_target, &moved, &broken, &refused[0].0] {
            assert!(rows(&p, &mr.id, &KINDS).await.is_empty(), "a refusal writes no row");
        }
    })
    .await;
}

/// A draft or open merge request by a new author from the existing branch `source`.
pub(super) async fn create_with_source(f: &Fixture, repository: &str, source: &str, draft: i64) -> MergeRequest {
    let author = reader(f, repository, "Two#0002");
    let created = f
        .svc
        .create(
            Identity::user(&author),
            repository.to_string(),
            source.to_string(),
            lore_id(),
            "Again".into(),
            String::new(),
            draft,
            Vec::new(),
            Vec::new(),
        )
        .await
        .unwrap();
    // Its source re-check, or the next `open_request` finds it due.
    pass(f, repository).await;
    created
}

#[tokio::test]
async fn a_bulk_delete_is_bounded_and_needs_authz() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = merged_request(&f, &p, &repository, &target).await;
        let writer = reader(&f, &repository, "Wes#0004");
        let many: Vec<String> = (0..=MAX_BRANCH_DELETIONS).map(|i| format!("no-{i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_err(delete(&f, &writer, &many).await, Status::Invalid, "at most 50", "51");
        assert_eq!(
            delete(&f, &writer, &many[1..]).await.unwrap().len(),
            MAX_BRANCH_DELETIONS
        );
        assert!(delete(&f, &writer, &[]).await.unwrap().is_empty());
        assert_err(
            delete(&f, &writer, &[&mr.id, &mr.id.to_uppercase()]).await,
            Status::Invalid,
            "twice",
            "one request twice",
        );
        f.authz.set_mode(AuthzMode::Down);
        assert_err(
            delete(&f, &writer, &[&mr.id]).await,
            Status::Unavailable,
            "",
            "authz down",
        );
        f.authz.set_mode(AuthzMode::Up);
        assert!(f.lore.archive_calls.lock().unwrap().is_empty());
        assert_eq!(queued(&p, &repository).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_lost_answer_is_unknown_and_the_worker_finds_out_what_happened() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let writer = reader(&f, &repository, "Wes#0004");
        let gone = merged_request(&f, &p, &repository, &target).await;
        let kept = merged_request(&f, &p, &repository, &target).await;
        script(&f, &gone, ArchiveScript::LoseAnswer);
        script(
            &f,
            &kept,
            ArchiveScript::Fail(|| Error::unavailable("fake lorehub down")),
        );
        for mr in [&gone, &kept] {
            assert_eq!(delete_one(&f, &writer, &mr.id).await.result, DELETION_UNKNOWN);
            assert!(rows(&p, &mr.id, &KINDS).await.is_empty(), "nothing is claimed yet");
        }
        assert!(
            delete_pass(&f, &repository).await.is_empty(),
            "the rows are the calls' until their lease ends"
        );
        unscript(&f);
        f.lore.archive_calls.lock().unwrap().clear();

        *f.lore.unavailable.lock().unwrap() = true;
        make_due(&p, &repository).await;
        assert_eq!(
            delete_pass(&f, &repository).await,
            vec![Outcome::Retry, Outcome::Retry],
            "lorehub away"
        );
        *f.lore.unavailable.lock().unwrap() = false;
        make_due(&p, &repository).await;
        let mut outcomes = delete_pass(&f, &repository).await;
        outcomes.sort_by_key(|o| *o != Outcome::Deleted);
        assert_eq!(outcomes, vec![Outcome::Deleted, Outcome::Dropped]);
        assert!(
            f.lore.archive_calls.lock().unwrap().is_empty(),
            "the worker never deletes for a user"
        );
        assert_eq!(
            rows(&p, &gone.id, &KINDS).await,
            vec![row(TIMELINE_BRANCH_DELETION_ASKED, Some(&writer), "")],
            "who deleted it is not known"
        );
        assert!(shown(&f, &gone.id).await.0);
        assert!(rows(&p, &kept.id, &KINDS).await.is_empty());
        assert_eq!(queued(&p, &repository).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_repeat_after_a_lost_answer_names_who_asked_first() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let first = reader(&f, &repository, "Wes#0004");
        let second = reader(&f, &repository, "Ida#0005");
        let mr = merged_request(&f, &p, &repository, &target).await;
        script(&f, &mr, ArchiveScript::LoseAnswer);
        assert_eq!(delete_one(&f, &first, &mr.id).await.result, DELETION_UNKNOWN);
        unscript(&f);
        assert_eq!(delete_one(&f, &second, &mr.id).await.result, DELETION_ALREADY_DELETED);
        assert_eq!(
            rows(&p, &mr.id, &KINDS).await,
            vec![row(TIMELINE_BRANCH_DELETION_ASKED, Some(&first), &mr.source_head)]
        );
        assert_eq!(queued(&p, &repository).await, 0);

        // Deleted by hand in Lore: nobody is credited.
        let by_hand = merged_request(&f, &p, &repository, &target).await;
        f.lore.archived.lock().unwrap().push(by_hand.source_branch.clone());
        assert_eq!(
            delete_one(&f, &second, &by_hand.id).await.result,
            DELETION_ALREADY_DELETED
        );
        assert!(rows(&p, &by_hand.id, &KINDS).await.is_empty());
        assert!(shown(&f, &by_hand.id).await.0);
    })
    .await;
}

#[tokio::test]
async fn two_callers_at_once_leave_one_row() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let first = reader(&f, &repository, "Wes#0004");
        let second = reader(&f, &repository, "Ida#0005");
        let mr = merged_request(&f, &p, &repository, &target).await;
        let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        script(&f, &mr, ArchiveScript::Gate(entered.clone(), release.clone()));
        let calling = {
            let (f, first, id) = (f.clone(), first.clone(), mr.id.clone());
            tokio::spawn(async move { delete_one(&f, &first, &id).await })
        };
        entered.notified().await;
        unscript(&f);
        assert_eq!(delete_one(&f, &second, &mr.id).await.result, DELETION_DELETED);
        release.notify_one();
        assert_eq!(calling.await.unwrap().result, DELETION_ALREADY_DELETED);
        assert_eq!(
            rows(&p, &mr.id, &KINDS).await,
            vec![row(TIMELINE_BRANCH_DELETED, Some(&second), &mr.source_head)]
        );
        assert_eq!(queued(&p, &repository).await, 0);
    })
    .await;
}

/// Eight calls that never answer take the whole budget; the ninth branch is never asked for.
#[tokio::test]
async fn a_call_out_of_time_tells_sent_from_not_sent() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let writer = reader(&f, &repository, "Wes#0004");
        let mut ids = Vec::new();
        for _ in 0..9 {
            let mr = merged_request(&f, &p, &repository, &target).await;
            script(&f, &mr, ArchiveScript::Hang);
            ids.push(mr.id);
        }
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        let started = std::time::Instant::now();
        let results = delete(&f, &writer, &ids).await.unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        let results: Vec<&str> = results.iter().map(|r| r.result.as_str()).collect();
        assert_eq!(results[..8], [DELETION_UNKNOWN; 8]);
        assert_eq!(results[8], DELETION_NOT_SENT);
        assert_eq!(f.lore.archive_calls.lock().unwrap().len(), 8);
        assert_eq!(queued(&p, &repository).await, 8, "what was sent is followed up");
    })
    .await;
}

#[tokio::test]
async fn the_rule_is_an_owners_and_set_rules_leaves_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let (boss, writer) = (owner(&f, &repository), reader(&f, &repository, "Wes#0004"));
        let rules = |who: &str| f.svc.rules(Identity::user(who), repository.clone());
        assert_eq!(rules(&writer).await.unwrap().branch_cleanup, BranchCleanup::default());
        assert_err(
            set_cleanup(&f, &writer, &repository, true, 0).await,
            Status::Forbidden,
            MAY_NOT_SET_CLEANUP,
            "a writer",
        );
        assert_err(
            set_cleanup(&f, &user(), &repository, true, 0).await,
            Status::NotFound,
            NO_REPOSITORY,
            "a stranger",
        );
        assert_err(
            set_cleanup(&f, &boss, &repository, true, -1).await,
            Status::Invalid,
            "negative",
            "a negative revision",
        );
        let on = BranchCleanup {
            enabled: true,
            revision: 1,
        };
        assert_eq!(set_cleanup(&f, &boss, &repository, true, 0).await.unwrap(), on);
        for stale in [0, 2] {
            assert_err(
                set_cleanup(&f, &boss, &repository, false, stale).await,
                Status::Conflict,
                CLEANUP_MOVED,
                "a stale revision",
            );
        }
        // An older client's `set_rules` names no cleanup.
        let set = f
            .svc
            .set_rules(Identity::user(&boss), repository.clone(), RepositoryRules::default(), 0)
            .await
            .unwrap();
        assert_eq!(set.branch_cleanup, on);
        assert_eq!(rules(&writer).await.unwrap().branch_cleanup, on);
        let off = set_cleanup(&f, &boss, &repository, false, 1).await.unwrap();
        assert_eq!((off.enabled, off.revision), (false, 2));
    })
    .await;
}

#[tokio::test]
async fn the_rule_deletes_after_a_merge_found_while_it_is_on() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let boss = owner(&f, &repository);
        let early = open_request(&f, &repository, &lore_id(), &lore_id()).await;
        merge(&f, &p, &early).await;
        assert_eq!(queued(&p, &repository).await, 0, "off by default");

        set_cleanup(&f, &boss, &repository, true, 0).await.unwrap();
        assert_eq!(queued(&p, &repository).await, 0, "an older merge is left alone");
        let mr = open_request(&f, &repository, &lore_id(), &lore_id()).await;
        merge(&f, &p, &mr).await;
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Deleted]);
        assert_eq!(
            rows(&p, &mr.id, &KINDS).await,
            vec![row(TIMELINE_BRANCH_DELETED_BY_RULE, None, &mr.source_head)]
        );
        assert!(shown(&f, &mr.id).await.0);

        let late = open_request(&f, &repository, &lore_id(), &lore_id()).await;
        merge(&f, &p, &late).await;
        set_cleanup(&f, &boss, &repository, false, 1).await.unwrap();
        f.lore.archive_calls.lock().unwrap().clear();
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Dropped]);
        assert!(
            f.lore.archive_calls.lock().unwrap().is_empty(),
            "turned off before the pass"
        );
        assert!(rows(&p, &late.id, &KINDS).await.is_empty());
        assert!(delete_pass(&f, &repository).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn the_rule_gives_up_on_a_refusal_and_waits_out_an_outage() {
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
        let refused = next().await;
        script(&f, &refused, ArchiveScript::Refuse(ArchiveRefusal::NotSetUp));
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Kept]);
        assert_eq!(
            rows(&p, &refused.id, &KINDS).await,
            vec![row(TIMELINE_BRANCH_KEPT, None, "not_set_up")]
        );

        let moved = next().await;
        f.lore
            .heads
            .lock()
            .unwrap()
            .insert(moved.source_branch.clone(), rev('d'));
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Kept]);
        assert_eq!(
            rows(&p, &moved.id, &KINDS).await,
            vec![row(TIMELINE_BRANCH_KEPT, None, &format!("head_moved {}", rev('d')))]
        );

        let used = next().await;
        // The second request from the branch is not merged with it.
        f.lore.merged.lock().unwrap().clear();
        let user = create_with_source(&f, &repository, &used.source_branch, 0).await;
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Kept]);
        assert_eq!(
            rows(&p, &used.id, &KINDS).await,
            vec![row(TIMELINE_BRANCH_KEPT, None, &format!("in_use {}", user.number))]
        );

        let away = next().await;
        script(
            &f,
            &away,
            ArchiveScript::Fail(|| Error::unavailable("fake lorehub down")),
        );
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Retry]);
        assert!(delete_pass(&f, &repository).await.is_empty(), "not before its backoff");
        make_due(&p, &repository).await;
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Retry]);
        assert!(rows(&p, &away.id, &KINDS).await.is_empty());
        sqlx::query("UPDATE review.branch_deletes SET created_at = now() - interval '8 days' WHERE repository = $1")
            .bind(&repository)
            .execute(&p)
            .await
            .unwrap();
        make_due(&p, &repository).await;
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Kept]);
        assert_eq!(
            rows(&p, &away.id, &KINDS).await,
            vec![row(TIMELINE_BRANCH_KEPT, None, KEPT_UNAVAILABLE)]
        );
        assert_eq!(queued(&p, &repository).await, 0);
        assert_eq!(stored(&f, &away.id).await.state, STATE_MERGED);
    })
    .await;
}

#[tokio::test]
async fn a_rule_deletion_whose_end_was_lost_was_asked_by_the_rule() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let boss = owner(&f, &repository);
        set_cleanup(&f, &boss, &repository, true, 0).await.unwrap();
        let mr = open_request(&f, &repository, &lore_id(), &lore_id()).await;
        merge(&f, &p, &mr).await;
        script(&f, &mr, ArchiveScript::LoseAnswer);
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Retry]);
        unscript(&f);
        make_due(&p, &repository).await;
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Deleted]);
        let by_rule = |head: &str| vec![row(TIMELINE_BRANCH_DELETION_ASKED_BY_RULE, None, head)];
        assert_eq!(rows(&p, &mr.id, &KINDS).await, by_rule(&mr.source_head));

        // Lost, and the rule is off when the worker comes back: it still names that it asked.
        let off = open_request(&f, &repository, &lore_id(), &lore_id()).await;
        merge(&f, &p, &off).await;
        script(&f, &off, ArchiveScript::LoseAnswer);
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Retry]);
        set_cleanup(&f, &boss, &repository, false, 1).await.unwrap();
        make_due(&p, &repository).await;
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Deleted]);
        assert_eq!(rows(&p, &off.id, &KINDS).await, by_rule(""));

        // Deleted by hand before the rule's first call: not the rule's.
        set_cleanup(&f, &boss, &repository, true, 2).await.unwrap();
        let by_hand = open_request(&f, &repository, &lore_id(), &lore_id()).await;
        merge(&f, &p, &by_hand).await;
        f.lore.archived.lock().unwrap().push(by_hand.source_branch.clone());
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Deleted]);
        assert!(rows(&p, &by_hand.id, &KINDS).await.is_empty());
        assert!(shown(&f, &by_hand.id).await.0);
    })
    .await;
}

#[tokio::test]
async fn a_worker_that_lost_its_lease_writes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let boss = owner(&f, &repository);
        set_cleanup(&f, &boss, &repository, true, 0).await.unwrap();
        let mr = open_request(&f, &repository, &lore_id(), &lore_id()).await;
        merge(&f, &p, &mr).await;
        let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        script(&f, &mr, ArchiveScript::Gate(entered.clone(), release.clone()));
        let slow = {
            let (f, repository) = (f.clone(), repository.clone());
            tokio::spawn(async move { delete_pass(&f, &repository).await })
        };
        entered.notified().await;
        unscript(&f);
        make_due(&p, &repository).await;
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Deleted]);
        release.notify_one();
        assert_eq!(slow.await.unwrap(), vec![Outcome::Lost]);
        assert_eq!(rows(&p, &mr.id, &KINDS).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn purges_clear_the_rule_the_queue_and_who_asked() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (boss, writer) = (owner(&f, &repository), reader(&f, &repository, "Wes#0004"));
    let p = pool.clone();
    let users = vec![boss.clone(), writer.clone()];
    with_purge_cleanup(&pool, vec![repository.clone()], users, async move {
        let _serial = PASSES.lock().await;
        let _purges = PURGES.lock().await;
        set_cleanup(&f, &boss, &repository, true, 0).await.unwrap();
        let asked = merged_request(&f, &p, &repository, &target).await;
        script(&f, &asked, ArchiveScript::LoseAnswer);
        delete_one(&f, &writer, &asked.id).await;
        let done = merged_request(&f, &p, &repository, &target).await;
        delete_one(&f, &writer, &done.id).await;

        for who in [&boss, &writer] {
            user_deleted(&f, &p, who).await;
        }
        let named = || async {
            sqlx::query_scalar::<_, i64>(
                "SELECT (SELECT count(*) FROM review.branch_cleanup WHERE updated_by = ANY($1)) + \
                        (SELECT count(*) FROM review.branch_deletes WHERE requested_by = ANY($1) OR requested_handle <> '') + \
                        (SELECT count(*) FROM review.timeline_events WHERE actor_id = ANY($1))",
            )
            .bind([&boss, &writer].map(|id| id.to_string()).as_slice())
            .fetch_one(&p)
            .await
            .unwrap()
        };
        assert!(named().await >= 3);
        for _ in 0..20 {
            fired(&f, &p, schedulerevents::schedule_names::USER_PURGE).await;
            if named().await == 0 {
                break;
            }
        }
        assert_eq!(named().await, 0);
        assert!(f.svc.store.rules(&repository).await.unwrap().branch_cleanup.enabled);
        assert_eq!(rows(&p, &done.id, &KINDS).await[0].0, TIMELINE_BRANCH_DELETED);
        unscript(&f);
        make_due(&p, &repository).await;
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Deleted]);
        assert_eq!(
            rows(&p, &asked.id, &KINDS).await,
            vec![row(TIMELINE_BRANCH_DELETION_ASKED, None, "")],
            "a purged account is no actor, and not the rule"
        );

        let waiting = open_request(&f, &repository, &lore_id(), &lore_id()).await;
        merge(&f, &p, &waiting).await;
        assert_eq!(queued(&p, &repository).await, 1);
        repository_changed(&f, &p, &repository, lorehubevents::CHANGE_UNREGISTERED).await;
        f.lore.archive_calls.lock().unwrap().clear();
        assert_eq!(delete_pass(&f, &repository).await, vec![Outcome::Dropped]);
        assert!(f.lore.archive_calls.lock().unwrap().is_empty());
        let held = || async {
            sqlx::query_scalar::<_, i64>(
                "SELECT (SELECT count(*) FROM review.branch_cleanup WHERE repository = $1) + \
                        (SELECT count(*) FROM review.branch_deletes WHERE repository = $1) + \
                        (SELECT count(*) FROM review.merge_requests WHERE repository = $1)",
            )
            .bind(&repository)
            .fetch_one(&p)
            .await
            .unwrap()
        };
        sqlx::query(
            "INSERT INTO review.branch_deletes (id, merge_request_id, repository, by_rule) \
             VALUES (gen_random_uuid(), $1::uuid, $2, true)",
        )
        .bind(&waiting.id)
        .bind(&repository)
        .execute(&p)
        .await
        .unwrap();
        for _ in 0..20 {
            fired(&f, &p, schedulerevents::schedule_names::USER_PURGE).await;
            if held().await == 0 {
                break;
            }
        }
        assert_eq!(held().await, 0);
    })
    .await;
}

#[tokio::test]
async fn merged_by_source_answers_the_latest_merge_of_each_branch() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let first = merged_request(&f, &p, &repository, &target).await;
        let branch = first.source_branch.clone();
        let latest = create_with_source(&f, &repository, &branch, 0).await;
        set_state(&p, &latest.id, "merged").await;
        sqlx::query("UPDATE review.merge_requests SET merged_at = now() + interval '1 second' WHERE id = $1::uuid")
            .bind(&latest.id)
            .execute(&p)
            .await
            .unwrap();
        let other = merged_request(&f, &p, &repository, &target).await;
        let open = open_request(&f, &repository, &lore_id(), &branch).await;
        let caller = Identity::user(&first.author_id);
        let asked = vec![other.source_branch.clone(), open.source_branch.clone(), branch.clone()];
        let found = f
            .svc
            .merged_by_source(caller.clone(), repository.clone(), asked.clone())
            .await
            .unwrap();
        let shape: Vec<(&str, i64, i64)> = found
            .iter()
            .map(|m| (m.branch.as_str(), m.number, m.in_use_by))
            .collect();
        assert_eq!(
            shape,
            vec![
                (other.source_branch.as_str(), other.number, 0),
                (branch.as_str(), latest.number, open.number)
            ]
        );
        assert_eq!(found[1].merge_request_id, latest.id);
        assert_eq!(found[1].source_head, latest.source_head);
        assert!(!found[1].merged_at.is_empty());

        let public = |branches: Vec<String>| f.svc.public_merged_by_source(repository.clone(), branches);
        assert_err(
            public(asked.clone()).await,
            Status::NotFound,
            NO_REPOSITORY,
            "not public",
        );
        f.lore.public.lock().unwrap().push(repository.clone());
        assert_eq!(public(asked).await.unwrap(), found);
        let refused = [vec!["short".to_string()], vec![lore_id(); MAX_MERGED_SOURCES + 1]];
        for branches in refused {
            assert_err(public(branches).await, Status::Invalid, "", "a bad list");
        }
        let stranger = f
            .svc
            .merged_by_source(Identity::user(user()), repository.clone(), vec![branch])
            .await;
        assert_err(stranger, Status::NotFound, NO_REPOSITORY, "a stranger");
    })
    .await;
}
