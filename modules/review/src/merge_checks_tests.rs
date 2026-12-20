//! Merged detection: `lorehub.branch_pushed` deliveries and merge-check passes over the fake lorehub.
//! The passes of these tests run one at a time (`PASSES`): a pass claims every due row, and a row
//! of another test's repository only backs off, since the fake answers Unavailable for it.

use bus::{AnyTx, Delivery};
use reviewapi::STATE_CLOSED;
use tokio::sync::{watch, Notify};

use super::*;
use crate::merge_checks::{backoff, on_branch_pushed, run_pass, supervise, Liveness, Outcome, ROWS_PER_PASS};

pub(super) static PASSES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn push(f: &Fixture, pool: &PgPool, repository: &str, branch: &str, previous_head: &str, head: &str) {
    push_by(f, pool, repository, branch, previous_head, head, None).await;
}

/// A push `pushed_by` names, as lorehub's push hint does.
pub(super) async fn push_by(
    f: &Fixture,
    pool: &PgPool,
    repository: &str,
    branch: &str,
    previous_head: &str,
    head: &str,
    pushed_by: Option<&str>,
) {
    deliver_push(f, pool, (repository, branch), (previous_head, head), pushed_by, false).await;
}

/// A new branch's first push, as lorehub marks it with `first_push`.
pub(super) async fn first_push_by(
    f: &Fixture,
    pool: &PgPool,
    repository: &str,
    branch: &str,
    previous_head: &str,
    head: &str,
    pushed_by: Option<&str>,
) {
    deliver_push(f, pool, (repository, branch), (previous_head, head), pushed_by, true).await;
}

async fn deliver_push(
    f: &Fixture,
    pool: &PgPool,
    (repository, branch): (&str, &str),
    (previous_head, head): (&str, &str),
    pushed_by: Option<&str>,
    first_push: bool,
) {
    let mut tx = pool.begin().await.unwrap();
    let event = lorehubevents::BranchPushed {
        repository: repository.to_string(),
        branch: branch.to_string(),
        branch_name: format!("branch-{branch}"),
        previous_head: previous_head.to_string(),
        head: head.to_string(),
        pushed_by: pushed_by.map(str::to_string),
        revision_number: None,
        first_push,
        revisions: Vec::new(),
        revisions_truncated: false,
        on_default_branch: false,
    };
    let delivery = Delivery {
        event_id: "review-test",
        tx: AnyTx::new(&mut *tx),
    };
    on_branch_pushed(f.svc.clone(), delivery, event).await.unwrap();
    tx.commit().await.unwrap();
}

/// The outcomes for `repository`'s rows of passes run until one ends under `ROWS_PER_PASS`, since
/// other tests' `create` queue rows too.
pub(super) async fn pass(f: &Fixture, repository: &str) -> Vec<Outcome> {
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

/// `(previous_head, head, attempts, due now)` of `repository`'s queued target checks into `target`.
async fn checks(pool: &PgPool, repository: &str, target: &str) -> Vec<(String, String, i32, bool)> {
    sqlx::query_as(
        "SELECT previous_head, head, attempts, not_before <= now() FROM review.merge_checks \
         WHERE repository = $1 AND target_branch = $2 AND merge_request_id IS NULL ORDER BY created_at",
    )
    .bind(repository)
    .bind(target)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn make_due(pool: &PgPool, repository: &str) {
    sqlx::query("UPDATE review.merge_checks SET not_before = now() WHERE repository = $1")
        .bind(repository)
        .execute(pool)
        .await
        .unwrap();
}

/// The stored merger id and handle of merge request `id`.
pub(super) async fn merged_by(pool: &PgPool, id: &str) -> (Option<String>, String) {
    sqlx::query_as("SELECT merged_by_id, merged_by_handle FROM review.merge_requests WHERE id = $1::uuid")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The `pushed_by` of `repository`'s queued checks into `target`, oldest first.
async fn pushers(pool: &PgPool, repository: &str, target: &str) -> Vec<Option<String>> {
    sqlx::query_scalar(
        "SELECT pushed_by FROM review.merge_checks WHERE repository = $1 AND target_branch = $2 ORDER BY created_at",
    )
    .bind(repository)
    .bind(target)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn stored(f: &Fixture, id: &str) -> MergeRequest {
    f.svc.store.merge_request(id).await.unwrap().unwrap()
}

fn calls(f: &Fixture) -> Vec<(String, String, usize)> {
    f.lore.calls.lock().unwrap().clone()
}

/// `repository`'s queued source re-checks: `(merge_request_id, expected_pushes)`.
async fn rechecks(pool: &PgPool, repository: &str) -> Vec<(String, i64)> {
    sqlx::query_as(
        "SELECT merge_request_id::text, expected_pushes FROM review.merge_checks \
         WHERE repository = $1 AND merge_request_id IS NOT NULL ORDER BY created_at",
    )
    .bind(repository)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Seconds from `since` (epoch seconds) to the `not_before` of `repository`'s only queued check.
async fn due_in(pool: &PgPool, repository: &str, since: f64) -> f64 {
    let not_before: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM not_before)::float8 FROM review.merge_checks WHERE repository = $1",
    )
    .bind(repository)
    .fetch_one(pool)
    .await
    .unwrap();
    not_before - since
}

async fn db_now(pool: &PgPool) -> f64 {
    sqlx::query_scalar("SELECT extract(epoch FROM clock_timestamp())::float8")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A merge request from `source` into `target` by a new author, the fake lorehub answering for
/// `repository`; its source re-check is still queued.
async fn create_request(f: &Fixture, repository: &str, source: &str, target: &str) -> MergeRequest {
    let author = user();
    f.authz.grant_write(&author, repository);
    f.directory.insert(&author, "Ann#0001");
    f.lore.repositories.lock().unwrap().push(repository.to_string());
    create_plain(f, &author, repository, source, target).await.unwrap()
}

/// An open merge request from `source` into `target`, the fake lorehub answering for `repository`; its
/// source re-check and the target check that queues have run, and the fake's calls are cleared.
pub(super) async fn open_request(f: &Fixture, repository: &str, source: &str, target: &str) -> MergeRequest {
    let mr = create_request(f, repository, source, target).await;
    let drained = pass(f, repository).await;
    assert_eq!(
        drained,
        vec![
            Outcome::Rechecked { moved: false },
            Outcome::Done {
                merged: 0,
                truncated: false
            }
        ]
    );
    f.lore.calls.lock().unwrap().clear();
    mr
}

#[tokio::test]
async fn a_target_push_marks_the_matching_request_merged_and_emits_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, other, target) = (lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = open_request(&f, &repository, &source, &target).await;
        let unmerged = open_request(&f, &repository, &other, &target).await;
        f.lore.merged.lock().unwrap().push(head_of(&source));
        let pusher = user();
        f.directory.insert(&pusher, "Pia#0007");

        push_by(&f, &p, &repository, &target, &rev('a'), &rev('b'), Some(&pusher)).await;
        assert_eq!(
            checks(&p, &repository, &target).await,
            vec![(rev('a'), rev('b'), 0, true)]
        );
        assert_eq!(
            pushers(&p, &repository, &target).await,
            vec![Some(pusher.clone())],
            "the target push row names its pusher"
        );
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 1,
                truncated: false
            }]
        );
        assert_eq!(
            calls(&f),
            vec![(rev('b'), rev('a'), 2)],
            "walks the pushed range with every open source head"
        );

        let merged = stored(&f, &mr.id).await;
        assert_eq!(merged.state, "merged");
        assert!(!merged.merged_at.is_empty());
        assert_eq!(
            merged.merged_by_handle, "Pia#0007",
            "merged-by is the pusher of the push that merged"
        );
        assert_eq!(
            merged_by(&p, &mr.id).await,
            (Some(pusher.clone()), "Pia#0007".to_string())
        );
        assert_eq!(
            stored(&f, &unmerged.id).await.state,
            STATE_OPEN,
            "a source the target does not hold stays open"
        );
        assert_eq!(merged_by(&p, &unmerged.id).await, (None, String::new()));
        let events = events_of(&p, "review.merged", &mr.id).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["source_head"].as_str(), Some(head_of(&source).as_str()));
        assert_eq!(events[0]["target_head"].as_str(), Some(rev('b').as_str()));
        assert_eq!(
            events[0]["source_branch"].as_str(),
            Some(mr.source_branch.as_str()),
            "the Merged names the source branch"
        );
        assert_eq!(events[0]["description"].as_str(), Some(mr.description.as_str()));
        assert_eq!(events[0]["merged_by_id"].as_str(), Some(pusher.as_str()));
        assert_eq!(events[0]["merged_by_handle"].as_str(), Some("Pia#0007"));
        let sent: Vec<serde_json::Value> = sqlx::query_scalar(
            "SELECT payload FROM asyncevents.events WHERE topic = 'webhooks.dispatch_requested' \
               AND payload->>'event_type' = 'merge_request.merged' AND payload->'data'->>'merge_request_id' = $1",
        )
        .bind(&mr.id)
        .fetch_all(&p)
        .await
        .unwrap();
        assert_eq!(sent.len(), 1, "the merge requests one webhook");
        assert_eq!(sent[0]["event_type"], "merge_request.merged");
        assert_eq!(sent[0]["resource"].as_str(), Some(repository.as_str()));
        assert_eq!(sent[0]["data"]["merged_by_id"].as_str(), Some(pusher.as_str()));
        assert_eq!(sent[0]["data"]["merged_by_handle"], "Pia#0007");
        assert_eq!(sent[0]["data"]["into_default_branch"], false);
        assert_eq!(events[0]["number"].as_i64(), Some(mr.number));
        assert_eq!(
            events[0]["into_default_branch"].as_bool(),
            Some(false),
            "a repository naming no default branch"
        );
        assert!(
            checks(&p, &repository, &target).await.is_empty(),
            "a finished check is gone"
        );

        push(&f, &p, &repository, &target, &rev('b'), &rev('c')).await;
        pass(&f, &repository).await;
        assert_eq!(
            events_of(&p, "review.merged", &mr.id).await.len(),
            1,
            "a merged request is never marked again"
        );
        assert!(events_of(&p, "review.merged", &unmerged.id).await.is_empty());
        push(&f, &p, &repository, &source, &head_of(&source), &rev('f')).await;
        assert_eq!(
            stored(&f, &mr.id).await.source_head,
            head_of(&source),
            "a merged request's head never moves"
        );
        assert!(pass(&f, &repository).await.is_empty(), "nor queues a check");
    })
    .await;
}

#[tokio::test]
async fn a_closed_request_or_a_purged_repository_is_not_marked() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, other, target) = (lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let _purges = PURGES.lock().await;
        let closed = open_request(&f, &repository, &source, &target).await;
        f.svc
            .close(Identity::user(&closed.author_id), closed.id.clone())
            .await
            .unwrap();
        push(&f, &p, &repository, &target, &rev('a'), &rev('b')).await;
        assert!(
            checks(&p, &repository, &target).await.is_empty(),
            "no open request targets the branch"
        );

        let open = open_request(&f, &repository, &other, &target).await;
        f.lore
            .merged
            .lock()
            .unwrap()
            .extend([head_of(&source), head_of(&other)]);
        push(&f, &p, &repository, &target, &rev('b'), &rev('c')).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 1,
                truncated: false
            }]
        );
        assert_eq!(
            calls(&f),
            vec![(rev('c'), rev('b'), 1)],
            "a closed request is no candidate"
        );
        assert_eq!(stored(&f, &closed.id).await.state, STATE_CLOSED);
        assert!(events_of(&p, "review.merged", &closed.id).await.is_empty());
        assert_eq!(stored(&f, &open.id).await.state, "merged");

        let third = open_request(&f, &repository, &lore_id(), &target).await;
        sqlx::query("INSERT INTO review.purged_repositories (repository) VALUES ($1)")
            .bind(&repository)
            .execute(&p)
            .await
            .unwrap();
        push(&f, &p, &repository, &third.source_branch, &rev('d'), &rev('e')).await;
        push(&f, &p, &repository, &target, &rev('c'), &rev('d')).await;
        assert!(
            checks(&p, &repository, &target).await.is_empty(),
            "a purged repository queues nothing"
        );
        assert_eq!(
            stored(&f, &third.id).await.source_head,
            third.source_head,
            "nor moves a source head"
        );
    })
    .await;
}

#[tokio::test]
async fn a_check_queued_before_its_repository_was_dropped_marks_and_emits_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let _purges = PURGES.lock().await;
        let mr = open_request(&f, &repository, &source, &target).await;
        f.lore.merged.lock().unwrap().push(head_of(&source));
        push(&f, &p, &repository, &target, &rev('a'), &rev('b')).await;
        assert_eq!(checks(&p, &repository, &target).await.len(), 1);

        super::purge::repository_changed(&f, &p, &repository, lorehubevents::CHANGE_UNREGISTERED).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 0,
                truncated: false
            }]
        );
        assert_eq!(
            calls(&f),
            vec![(rev('b'), rev('a'), 1)],
            "lorehub answered the source head merged"
        );
        assert_eq!(
            stored(&f, &mr.id).await.state,
            STATE_OPEN,
            "a dropped repository's request is never marked"
        );
        assert!(events_of(&p, "review.merged", &mr.id).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn unavailable_keeps_the_check_and_backs_it_off() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = open_request(&f, &repository, &source, &target).await;
        f.lore.merged.lock().unwrap().push(head_of(&source));
        *f.lore.unavailable.lock().unwrap() = true;

        push(&f, &p, &repository, &target, &rev('a'), &rev('b')).await;
        for attempts in 1..=2 {
            make_due(&p, &repository).await;
            let before = db_now(&p).await;
            assert_eq!(pass(&f, &repository).await, vec![Outcome::Retry]);
            let after = db_now(&p).await;
            let kept: Vec<(String, String, i32)> = checks(&p, &repository, &target)
                .await
                .into_iter()
                .map(|(from, to, n, _)| (from, to, n))
                .collect();
            assert_eq!(kept, vec![(rev('a'), rev('b'), attempts)], "kept");
            let (due, delay) = (due_in(&p, &repository, before).await, backoff(attempts).as_secs_f64());
            assert!(
                due >= delay && due <= delay + (after - before),
                "attempt {attempts}: due in {due}s, not after the {delay}s backoff"
            );
        }
        assert_eq!(stored(&f, &mr.id).await.state, STATE_OPEN);

        *f.lore.unavailable.lock().unwrap() = false;
        make_due(&p, &repository).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 1,
                truncated: false
            }]
        );
        assert_eq!(stored(&f, &mr.id).await.state, "merged");
        assert_eq!(events_of(&p, "review.merged", &mr.id).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn two_passes_never_both_process_a_check() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = open_request(&f, &repository, &source, &target).await;
        f.lore.merged.lock().unwrap().push(head_of(&source));
        let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        f.lore
            .gates
            .lock()
            .unwrap()
            .push_back((entered.clone(), release.clone()));
        push(&f, &p, &repository, &target, &rev('a'), &rev('b')).await;

        let first = {
            let (f, repository) = (f.clone(), repository.clone());
            tokio::spawn(async move { pass(&f, &repository).await })
        };
        entered.notified().await;
        assert!(pass(&f, &repository).await.is_empty(), "the claimed check is skipped");
        release.notify_one();
        assert_eq!(
            first.await.unwrap(),
            vec![Outcome::Done {
                merged: 1,
                truncated: false
            }]
        );
        assert_eq!(calls(&f).len(), 1, "lorehub was asked once");
        assert_eq!(events_of(&p, "review.merged", &mr.id).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_source_push_after_the_target_push_still_ends_merged() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = open_request(&f, &repository, &source, &target).await;
        f.lore.merged.lock().unwrap().push(rev('e'));
        let (target_pusher, source_pusher) = (user(), user());
        f.directory.insert(&target_pusher, "Tia#0008");
        f.directory.insert(&source_pusher, "Sol#0009");

        push_by(&f, &p, &repository, &target, &rev('a'), &rev('b'), Some(&target_pusher)).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 0,
                truncated: false
            }]
        );
        assert_eq!(
            stored(&f, &mr.id).await.state,
            STATE_OPEN,
            "the target holds a newer source head than the stored one"
        );

        push_by(
            &f,
            &p,
            &repository,
            &source,
            &head_of(&source),
            &rev('e'),
            Some(&source_pusher),
        )
        .await;
        assert_eq!(stored(&f, &mr.id).await.source_head, rev('e'));
        assert_eq!(
            checks(&p, &repository, &target).await,
            vec![(mr.base_head.clone(), String::new(), 0, true)]
        );
        assert_eq!(
            pushers(&p, &repository, &target).await,
            vec![None],
            "a source push row credits nobody"
        );
        f.lore.heads.lock().unwrap().insert(target.clone(), rev('c'));
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 1,
                truncated: false
            }]
        );
        assert_eq!(
            calls(&f).last().cloned(),
            Some((rev('c'), mr.base_head.clone(), 1)),
            "the target's head at check time"
        );
        assert_eq!(stored(&f, &mr.id).await.state, "merged");
        let events = events_of(&p, "review.merged", &mr.id).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["target_head"].as_str(), Some(rev('c').as_str()));
        assert_eq!(
            events[0]["merged_by_id"],
            serde_json::Value::Null,
            "the source author is not the merger"
        );
        assert_eq!(events[0]["merged_by_handle"].as_str(), Some(""));
        assert_eq!(merged_by(&p, &mr.id).await, (None, String::new()));
        assert_eq!(stored(&f, &mr.id).await.merged_by_handle, "");
    })
    .await;
}

#[tokio::test]
async fn an_unnamed_push_merges_with_no_merger_and_a_failed_lookup_keeps_only_the_id() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, first, second, target) = (lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let unnamed = open_request(&f, &repository, &first, &target).await;
        let unresolved = open_request(&f, &repository, &second, &target).await;

        f.lore.merged.lock().unwrap().push(head_of(&first));
        push(&f, &p, &repository, &target, &rev('a'), &rev('b')).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 1,
                truncated: false
            }]
        );
        assert_eq!(stored(&f, &unnamed.id).await.state, "merged");
        assert_eq!(
            merged_by(&p, &unnamed.id).await,
            (None, String::new()),
            "a push naming no pusher credits nobody"
        );
        let events = events_of(&p, "review.merged", &unnamed.id).await;
        assert_eq!(
            (events[0]["merged_by_id"].clone(), events[0]["merged_by_handle"].clone()),
            (serde_json::Value::Null, "".into())
        );

        let pusher = user();
        f.directory.insert(&pusher, "Pia#0007");
        *f.directory.down.lock().unwrap() = true;
        f.lore.merged.lock().unwrap().push(head_of(&second));
        push_by(&f, &p, &repository, &target, &rev('b'), &rev('c'), Some(&pusher)).await;
        let outcome = pass(&f, &repository).await;
        *f.directory.down.lock().unwrap() = false;
        assert_eq!(
            outcome,
            vec![Outcome::Done {
                merged: 1,
                truncated: false
            }],
            "a directory outage never holds a merge back"
        );
        assert_eq!(
            merged_by(&p, &unresolved.id).await,
            (Some(pusher.clone()), String::new()),
            "the id stays without its handle"
        );
        let events = events_of(&p, "review.merged", &unresolved.id).await;
        assert_eq!(events[0]["merged_by_id"].as_str(), Some(pusher.as_str()));
        assert_eq!(events[0]["merged_by_handle"].as_str(), Some(""));
    })
    .await;
}

#[tokio::test]
async fn a_merge_is_into_the_default_branch_only_when_lore_names_the_target() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, first, second, third, target, other) =
        (lore_id(), lore_id(), lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let into = |events: Vec<serde_json::Value>| events[0]["into_default_branch"].as_bool();

        let to_default = open_request(&f, &repository, &first, &target).await;
        f.lore
            .defaults
            .lock()
            .unwrap()
            .insert(repository.clone(), target.clone());
        f.lore.merged.lock().unwrap().push(head_of(&first));
        push(&f, &p, &repository, &target, &rev('a'), &rev('b')).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 1,
                truncated: false
            }]
        );
        assert_eq!(into(events_of(&p, "review.merged", &to_default.id).await), Some(true));

        let to_other = open_request(&f, &repository, &second, &other).await;
        f.lore.merged.lock().unwrap().push(head_of(&second));
        push(&f, &p, &repository, &other, &rev('a'), &rev('b')).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 1,
                truncated: false
            }]
        );
        assert_eq!(
            into(events_of(&p, "review.merged", &to_other.id).await),
            Some(false),
            "another branch than the default"
        );

        let unread = open_request(&f, &repository, &third, &target).await;
        f.lore.merged.lock().unwrap().push(head_of(&third));
        push(&f, &p, &repository, &target, &rev('b'), &rev('c')).await;
        *f.lore.default_down.lock().unwrap() = true;
        let outcome = pass(&f, &repository).await;
        *f.lore.default_down.lock().unwrap() = false;
        assert!(
            outcome.contains(&Outcome::Done {
                merged: 1,
                truncated: false
            }),
            "a failed read never holds a merge back: {outcome:?}"
        );
        assert_eq!(
            into(events_of(&p, "review.merged", &unread.id).await),
            Some(false),
            "a failed read closes nothing"
        );
    })
    .await;
}

#[tokio::test]
async fn a_target_with_no_head_ends_the_check_unmerged() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = open_request(&f, &repository, &source, &target).await;
        f.lore.no_head.lock().unwrap().push(target.clone());
        push(&f, &p, &repository, &source, &head_of(&source), &rev('e')).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 0,
                truncated: false
            }]
        );
        assert!(calls(&f).is_empty(), "no walk without a head");
        assert!(
            checks(&p, &repository, &target).await.is_empty(),
            "no head is an answer, not a failure"
        );
        assert_eq!(stored(&f, &mr.id).await.state, STATE_OPEN);

        f.lore.no_head.lock().unwrap().clear();
        f.lore.unknown.lock().unwrap().push(target.clone());
        push(&f, &p, &repository, &source, &rev('e'), &rev('f')).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 0,
                truncated: false
            }]
        );
        assert!(calls(&f).is_empty(), "no walk of a deleted target");
        assert!(
            checks(&p, &repository, &target).await.is_empty(),
            "a deleted target is an answer, not a failure"
        );
        assert_eq!(stored(&f, &mr.id).await.state, STATE_OPEN);
    })
    .await;
}

#[tokio::test]
async fn an_invalid_answer_drops_the_check_and_any_other_failure_retries_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = open_request(&f, &repository, &source, &target).await;
        f.lore.merged.lock().unwrap().push(head_of(&source));

        *f.lore.failure.lock().unwrap() = Some(|| Error::internal("fake lorehub broke"));
        push(&f, &p, &repository, &target, &rev('a'), &rev('b')).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Retry],
            "an Internal answer is retried like Unavailable"
        );
        assert_eq!(
            checks(&p, &repository, &target).await,
            vec![(rev('a'), rev('b'), 1, false)]
        );

        *f.lore.failure.lock().unwrap() = Some(|| Error::invalid("fake lorehub: bad range"));
        make_due(&p, &repository).await;
        assert_eq!(pass(&f, &repository).await, vec![Outcome::Dropped]);
        assert!(
            checks(&p, &repository, &target).await.is_empty(),
            "an Invalid answer drops the check"
        );
        assert_eq!(stored(&f, &mr.id).await.state, STATE_OPEN);
        assert!(events_of(&p, "review.merged", &mr.id).await.is_empty());
    })
    .await;
}

/// A worker whose lease ran out while it waited on lorehub: another pass reclaims the row, and the first
/// one's answer, whether a walk, a failure to back off or an Invalid to drop, touches nothing.
#[tokio::test]
async fn a_worker_whose_lease_ran_out_cannot_delete_or_delay_the_reclaimed_check() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let failures: [Option<fn() -> Error>; 3] = [
            None,
            Some(|| Error::unavailable("fake lorehub down")),
            Some(|| Error::invalid("fake lorehub: bad range")),
        ];
        for failure in failures {
            let (source, target) = (lore_id(), lore_id());
            let mr = open_request(&f, &repository, &source, &target).await;
            f.lore.merged.lock().unwrap().push(head_of(&source));
            let gates = [
                (Arc::new(Notify::new()), Arc::new(Notify::new())),
                (Arc::new(Notify::new()), Arc::new(Notify::new())),
            ];
            f.lore.gates.lock().unwrap().extend(gates.iter().cloned());
            push(&f, &p, &repository, &target, &rev('a'), &rev('b')).await;

            let spawn_pass = || {
                let (f, repository) = (f.clone(), repository.clone());
                tokio::spawn(async move { pass(&f, &repository).await })
            };
            let first = spawn_pass();
            gates[0].0.notified().await;
            make_due(&p, &repository).await;
            let second = spawn_pass();
            gates[1].0.notified().await;

            *f.lore.failure.lock().unwrap() = failure;
            gates[0].1.notify_one();
            assert_eq!(first.await.unwrap(), vec![Outcome::Lost], "{failure:?}");
            let leased: bool = sqlx::query_scalar(
                "SELECT not_before > now() + interval '60 seconds' FROM review.merge_checks \
                 WHERE repository = $1 AND target_branch = $2",
            )
            .bind(&repository)
            .bind(&target)
            .fetch_one(&p)
            .await
            .expect("the reclaimed row is still there");
            assert!(leased, "the second claim's lease is untouched");
            assert_eq!(
                stored(&f, &mr.id).await.state,
                STATE_OPEN,
                "the lost worker marked nothing"
            );

            *f.lore.failure.lock().unwrap() = None;
            gates[1].1.notify_one();
            assert_eq!(
                second.await.unwrap(),
                vec![Outcome::Done {
                    merged: 1,
                    truncated: false
                }]
            );
            assert!(checks(&p, &repository, &target).await.is_empty());
            assert_eq!(events_of(&p, "review.merged", &mr.id).await.len(), 1);
        }
    })
    .await;
}

#[tokio::test]
async fn a_push_between_creates_head_read_and_its_insert_ends_as_the_head() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        // create read head_of(source); the push to d is delivered before its insert, so it moves nothing.
        let mr = create_request(&f, &repository, &source, &target).await;
        assert_eq!(rechecks(&p, &repository).await, vec![(mr.id.clone(), 0)]);
        f.lore.heads.lock().unwrap().insert(source.clone(), rev('d'));
        f.lore.merged.lock().unwrap().push(rev('d'));

        let outcomes = pass(&f, &repository).await;
        assert_eq!(
            outcomes,
            vec![
                Outcome::Rechecked { moved: true },
                Outcome::Done {
                    merged: 1,
                    truncated: false
                }
            ]
        );
        assert!(rechecks(&p, &repository).await.is_empty());
        let merged = stored(&f, &mr.id).await;
        assert_eq!(
            (merged.source_head.as_str(), merged.state.as_str()),
            (rev('d').as_str(), "merged")
        );
        let events = events_of(&p, "review.merged", &mr.id).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["source_head"].as_str(), Some(rev('d').as_str()));
    })
    .await;
}

#[tokio::test]
async fn the_source_recheck_never_overwrites_a_newer_head() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = create_request(&f, &repository, &source, &target).await;
        push(&f, &p, &repository, &source, &head_of(&source), &rev('e')).await;
        // The re-check reads an older head than the push it runs after.
        f.lore.heads.lock().unwrap().insert(source.clone(), rev('d'));

        let outcomes = pass(&f, &repository).await;
        assert!(outcomes.contains(&Outcome::Rechecked { moved: false }), "{outcomes:?}");
        assert_eq!(stored(&f, &mr.id).await.source_head, rev('e'));

        let closed = create_request(&f, &repository, &lore_id(), &target).await;
        f.svc
            .close(Identity::user(&closed.author_id), closed.id.clone())
            .await
            .unwrap();
        f.lore
            .heads
            .lock()
            .unwrap()
            .insert(closed.source_branch.clone(), rev('c'));
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Rechecked { moved: true }],
            "a closed request moves, unchecked"
        );
        assert_eq!(stored(&f, &closed.id).await.source_head, rev('c'));

        let merged = create_request(&f, &repository, &lore_id(), &target).await;
        sqlx::query("UPDATE review.merge_requests SET state = 'merged' WHERE id = $1::uuid")
            .bind(&merged.id)
            .execute(&p)
            .await
            .unwrap();
        f.lore
            .heads
            .lock()
            .unwrap()
            .insert(merged.source_branch.clone(), rev('c'));
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Rechecked { moved: false }],
            "a merged request never moves"
        );
        assert_eq!(stored(&f, &merged.id).await.source_head, merged.source_head);
    })
    .await;
}

/// A forced push can move a branch back to an earlier head: `create` stored the source's head, a
/// push to d landed before its insert, the re-check read d, and a forced push back to the stored head
/// was delivered before the re-check committed. The re-check compares the push counter, not the head,
/// so it leaves the delivered head in place.
#[tokio::test]
async fn the_source_recheck_never_overwrites_a_forced_push_back_to_the_created_head() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = create_request(&f, &repository, &source, &target).await;
        f.lore.heads.lock().unwrap().insert(source.clone(), rev('d'));
        push(&f, &p, &repository, &source, &rev('d'), &head_of(&source)).await;
        assert_eq!(stored(&f, &mr.id).await.source_head, head_of(&source));

        let outcomes = pass(&f, &repository).await;
        assert!(outcomes.contains(&Outcome::Rechecked { moved: false }), "{outcomes:?}");
        assert_eq!(
            stored(&f, &mr.id).await.source_head,
            head_of(&source),
            "the delivered head stays"
        );
        assert!(rechecks(&p, &repository).await.is_empty());
    })
    .await;
}

/// An Invalid `branch_head` answer drops the row, whether a target check read the target's head or a
/// source re-check read the source's; a dropped re-check moves nothing and queues no target check.
#[tokio::test]
async fn an_invalid_branch_head_answer_drops_the_target_check_and_the_source_recheck() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = open_request(&f, &repository, &source, &target).await;
        *f.lore.head_failure.lock().unwrap() = Some(|| Error::invalid("fake lorehub: bad branch"));
        push(&f, &p, &repository, &source, &head_of(&source), &rev('e')).await;
        assert_eq!(checks(&p, &repository, &target).await.len(), 1);
        assert_eq!(pass(&f, &repository).await, vec![Outcome::Dropped]);
        assert!(
            checks(&p, &repository, &target).await.is_empty(),
            "an Invalid target head read drops the check"
        );
        assert!(calls(&f).is_empty(), "nothing is walked");
        assert_eq!(stored(&f, &mr.id).await.state, STATE_OPEN);

        *f.lore.head_failure.lock().unwrap() = None;
        let created = create_request(&f, &repository, &lore_id(), &target).await;
        f.lore
            .heads
            .lock()
            .unwrap()
            .insert(created.source_branch.clone(), rev('c'));
        *f.lore.head_failure.lock().unwrap() = Some(|| Error::invalid("fake lorehub: bad branch"));
        assert_eq!(pass(&f, &repository).await, vec![Outcome::Dropped]);
        assert!(
            rechecks(&p, &repository).await.is_empty(),
            "an Invalid source head read drops the re-check"
        );
        assert!(
            checks(&p, &repository, &target).await.is_empty(),
            "a dropped re-check queues no target check"
        );
        assert_eq!(stored(&f, &created.id).await.source_head, created.source_head);
    })
    .await;
}

#[tokio::test]
async fn an_unavailable_source_recheck_backs_off_and_runs_again() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = create_request(&f, &repository, &source, &target).await;
        f.lore.heads.lock().unwrap().insert(source.clone(), rev('d'));
        *f.lore.head_failure.lock().unwrap() = Some(|| Error::unavailable("fake lorehub down"));
        assert_eq!(pass(&f, &repository).await, vec![Outcome::Retry]);
        let row: (i32, bool) = sqlx::query_as(
            "SELECT attempts, not_before <= now() FROM review.merge_checks \
             WHERE repository = $1 AND merge_request_id IS NOT NULL",
        )
        .bind(&repository)
        .fetch_one(&p)
        .await
        .expect("the re-check is kept");
        assert_eq!(row, (1, false), "the re-check backs off");
        assert!(checks(&p, &repository, &target).await.is_empty());
        assert_eq!(stored(&f, &mr.id).await.source_head, head_of(&source));

        *f.lore.head_failure.lock().unwrap() = None;
        make_due(&p, &repository).await;
        let outcomes = pass(&f, &repository).await;
        assert_eq!(
            outcomes,
            vec![
                Outcome::Rechecked { moved: true },
                Outcome::Done {
                    merged: 0,
                    truncated: false
                }
            ]
        );
        assert_eq!(stored(&f, &mr.id).await.source_head, rev('d'));
    })
    .await;
}

/// A source with no revision, or deleted, keeps the head the merge request holds; an open request
/// still queues a check of its target.
#[tokio::test]
async fn a_source_with_no_head_or_deleted_keeps_the_stored_head() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let no_head = create_request(&f, &repository, &lore_id(), &target).await;
        f.lore.no_head.lock().unwrap().push(no_head.source_branch.clone());
        let deleted = create_request(&f, &repository, &lore_id(), &target).await;
        f.lore.unknown.lock().unwrap().push(deleted.source_branch.clone());

        let outcomes = pass(&f, &repository).await;
        let rechecked = outcomes
            .iter()
            .filter(|o| **o == Outcome::Rechecked { moved: false })
            .count();
        let checked = outcomes
            .iter()
            .filter(|o| {
                **o == Outcome::Done {
                    merged: 0,
                    truncated: false,
                }
            })
            .count();
        assert_eq!((rechecked, checked, outcomes.len()), (2, 2, 4), "{outcomes:?}");
        assert!(rechecks(&p, &repository).await.is_empty());
        assert_eq!(stored(&f, &no_head.id).await.source_head, no_head.source_head);
        assert_eq!(stored(&f, &deleted.id).await.source_head, deleted.source_head);
    })
    .await;
}

/// A re-check of a merge request that is gone asks lorehub nothing, drops its row and queues no target check.
#[tokio::test]
async fn a_source_recheck_of_a_missing_request_drops_the_row() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = create_request(&f, &repository, &source, &target).await;
        sqlx::query("DELETE FROM review.merge_requests WHERE id = $1::uuid")
            .bind(&mr.id)
            .execute(&p)
            .await
            .unwrap();
        // A lorehub call would retry; the missing request must not make one.
        *f.lore.head_failure.lock().unwrap() = Some(|| Error::unavailable("fake lorehub down"));
        assert_eq!(pass(&f, &repository).await, vec![Outcome::Rechecked { moved: false }]);
        assert!(rechecks(&p, &repository).await.is_empty());
        assert!(checks(&p, &repository, &target).await.is_empty());
    })
    .await;
}

/// A worker whose claim was taken while it waited on the repository lock, after its lease renewal:
/// its in-transaction delete finds no row under its claim, so it answers Lost and its transaction,
/// the head move and the target check with it, rolls back.
#[tokio::test]
async fn a_source_recheck_that_lost_its_claim_rolls_back() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = create_request(&f, &repository, &source, &target).await;
        f.lore.heads.lock().unwrap().insert(source.clone(), rev('d'));
        let mut holder = p.begin().await.unwrap();
        f.svc.store.lock_repository_tx(&mut holder, &repository).await.unwrap();

        let worker = {
            let (f, repository) = (f.clone(), repository.clone());
            tokio::spawn(async move { pass(&f, &repository).await })
        };
        let mut waited = 0;
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
                 AND objid = hashtext($1)::oid AND objsubid = 2)",
            )
            .bind(&repository)
            .fetch_one(&p)
            .await
            .unwrap();
            if waiting {
                break;
            }
            waited += 1;
            assert!(waited < 500, "the worker never waited on the repository lock");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let taken = sqlx::query(
            "UPDATE review.merge_checks SET claim = gen_random_uuid() \
             WHERE repository = $1 AND merge_request_id IS NOT NULL",
        )
        .bind(&repository)
        .execute(&p)
        .await
        .unwrap();
        assert_eq!(taken.rows_affected(), 1);
        holder.commit().await.unwrap();

        assert_eq!(worker.await.unwrap(), vec![Outcome::Lost]);
        assert_eq!(
            stored(&f, &mr.id).await.source_head,
            head_of(&source),
            "the head move rolled back"
        );
        assert!(
            checks(&p, &repository, &target).await.is_empty(),
            "the target check rolled back"
        );
        assert_eq!(
            rechecks(&p, &repository).await.len(),
            1,
            "the other claim's row is untouched"
        );
    })
    .await;
}

#[tokio::test]
async fn a_truncated_answer_warns_and_keeps_what_it_found() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = open_request(&f, &repository, &source, &target).await;
        f.lore.merged.lock().unwrap().push(head_of(&source));
        *f.lore.truncated.lock().unwrap() = true;
        push(&f, &p, &repository, &target, &rev('a'), &rev('b')).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 1,
                truncated: true
            }]
        );
        assert!(
            checks(&p, &repository, &target).await.is_empty(),
            "a truncated answer ends the check"
        );
        assert_eq!(stored(&f, &mr.id).await.state, "merged");
    })
    .await;
}

#[tokio::test]
async fn candidates_go_to_lore_in_chunks() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let count = lorehubapi::MAX_CANDIDATES as i32 + 1;
        sqlx::query(
            "INSERT INTO review.merge_requests (id, repository, source_branch, target_branch, source_head, base_head, \
             title, description, author_id, author_handle, state, draft, labels) \
             SELECT gen_random_uuid(), $1, lpad(to_hex(g), 32, '0'), $2, lpad(to_hex(g), 64, '0'), $3, 't', '', 'a', \
             'Ann#0001', 'open', false, '{}' FROM generate_series(1, $4) g",
        )
        .bind(&repository)
        .bind(&target)
        .bind(rev('a'))
        .bind(count)
        .execute(&p)
        .await
        .unwrap();
        f.lore.repositories.lock().unwrap().push(repository.clone());
        let last = format!("{count:064x}");
        f.lore.merged.lock().unwrap().push(last.clone());

        push(&f, &p, &repository, &target, &rev('a'), &rev('b')).await;
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 1,
                truncated: false
            }]
        );
        let sizes: Vec<usize> = calls(&f).into_iter().map(|(_, _, n)| n).collect();
        assert_eq!(sizes, vec![lorehubapi::MAX_CANDIDATES, 1]);
        let state: String =
            sqlx::query_scalar("SELECT state FROM review.merge_requests WHERE repository = $1 AND source_head = $2")
                .bind(&repository)
                .bind(&last)
                .fetch_one(&p)
                .await
                .unwrap();
        assert_eq!(state, "merged", "a match in the last chunk is marked");
    })
    .await;
}

#[tokio::test]
async fn a_source_pushed_while_closed_is_the_head_after_reopen() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = open_request(&f, &repository, &source, &target).await;
        let author = Identity::user(&mr.author_id);
        f.svc.close(author.clone(), mr.id.clone()).await.unwrap();
        push(&f, &p, &repository, &source, &head_of(&source), &rev('d')).await;
        assert_eq!(
            stored(&f, &mr.id).await.source_head,
            rev('d'),
            "a closed request is tracked"
        );
        assert!(
            checks(&p, &repository, &target).await.is_empty(),
            "a closed request queues no check"
        );

        // reopen asks lorehub nothing: a deleted source keeps its last head.
        f.lore.unknown.lock().unwrap().push(source.clone());
        *f.lore.unavailable.lock().unwrap() = true;
        let reopened = f.svc.reopen(author, mr.id.clone()).await.unwrap();
        *f.lore.unavailable.lock().unwrap() = false;
        assert_eq!(reopened.state, STATE_OPEN);
        assert_eq!(reopened.source_head, rev('d'));
        assert_eq!(stored(&f, &mr.id).await.source_head, rev('d'));
        assert_eq!(
            checks(&p, &repository, &target).await,
            vec![(mr.base_head.clone(), String::new(), 0, true)]
        );
    })
    .await;
}

#[tokio::test]
async fn a_target_merged_while_closed_ends_merged_after_reopen() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = open_request(&f, &repository, &source, &target).await;
        let author = Identity::user(&mr.author_id);
        f.svc.close(author.clone(), mr.id.clone()).await.unwrap();
        f.lore.merged.lock().unwrap().push(head_of(&source));
        f.lore.heads.lock().unwrap().insert(target.clone(), rev('b'));
        push(&f, &p, &repository, &target, &head_of(&target), &rev('b')).await;
        assert!(
            checks(&p, &repository, &target).await.is_empty(),
            "a closed request queues no check"
        );

        f.svc.reopen(author, mr.id.clone()).await.unwrap();
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 1,
                truncated: false
            }]
        );
        assert_eq!(calls(&f), vec![(rev('b'), mr.base_head.clone(), 1)]);
        assert_eq!(stored(&f, &mr.id).await.state, "merged");
        assert_eq!(
            merged_by(&p, &mr.id).await,
            (None, String::new()),
            "a reopen's check credits nobody"
        );
        let events = events_of(&p, "review.merged", &mr.id).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["merged_by_id"], serde_json::Value::Null);
    })
    .await;
}

#[tokio::test]
async fn the_ready_check_is_red_only_when_the_loop_died() {
    let liveness = Liveness::default();
    assert!(liveness.check().is_ok());
    supervise(async {}, liveness.clone()).await.unwrap();
    assert!(liveness.check().is_err(), "a loop that exited while running");

    let panicked = Liveness::default();
    supervise(async { panic!("pass panicked") }, panicked.clone())
        .await
        .unwrap();
    assert!(panicked.check().is_err(), "a loop that panicked");

    let stopping = Liveness::default();
    stopping.set_stopping();
    supervise(async {}, stopping.clone()).await.unwrap();
    assert!(stopping.check().is_ok(), "a stopped loop is not dead");
}
