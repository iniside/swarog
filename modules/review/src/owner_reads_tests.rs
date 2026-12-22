//! Which code owner rules a merge request touches: the worker's passes over the fake lorehub, one test at a time
//! (`OWNER_PASSES`): a pass claims every due read, and one of another test's repository only backs off.

use std::time::Duration;

use tokio::sync::{watch, Notify};
use tokio::task::JoinHandle;

use super::merge_checks::push_by;
use super::path_owners::{admin, save, Listed};
use super::purge::{fired, repository_changed};
use super::source_checks::created;
use super::*;
use crate::merge_checks::ROWS_PER_PASS;
use crate::owner_reads::{run_pass, stored_example, Outcome, MAX_EXAMPLE_BYTES};
use crate::store_owner_reads::{OwnersTouched, RuleTouch, TouchState};

pub(super) static OWNER_PASSES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The most full passes, and the longest wait, before a test fails instead of holding the machine's test lock.
const MAX_PASSES: usize = 10;
const PATIENCE: Duration = Duration::from_secs(30);

const MAPS: &str = "Content/Maps/";
const UMAPS: &str = "**/*.umap";
const LOBBY: &str = "Content/Maps/Lobby.umap";
const CODE: &str = "Source/Game.cpp";
const ANN: &[&str] = &["Ann#0001"];
const RULES: [Listed<'static>; 2] = [(MAPS, ANN), (UMAPS, ANN)];

/// A repository of the test: its admin has saved `rules` as revision 1, unless there are none.
async fn repository_with(f: &Fixture, rules: &[Listed<'_>]) -> (String, String) {
    let repository = lore_id();
    let boss = admin(f, &repository);
    f.authz.grant_write(&boss, &repository);
    let users = f.directory.users.lock().unwrap().clone();
    match users.iter().find(|(_, handle)| *handle == "Ann#0001") {
        Some((ann, _)) => f.authz.grant_write(ann, &repository),
        None => f.directory.insert(&boss, "Ann#0001"),
    }
    f.lore.repositories.lock().unwrap().push(repository.clone());
    if !rules.is_empty() {
        save(f, &boss, &repository, rules, 0).await.unwrap();
    }
    (repository, boss)
}

/// An open merge request by `author` of a new branch.
async fn request(f: &Fixture, author: &str, repository: &str, target: &str) -> MergeRequest {
    create_plain(f, author, repository, &lore_id(), target).await.unwrap()
}

/// The merge of `source_head` into `target_head` changes `paths`.
pub(super) fn diff(f: &Fixture, target_head: &str, source_head: &str, paths: &[&str]) {
    let paths = paths.iter().map(|p| p.to_string()).collect();
    let heads = (target_head.to_string(), source_head.to_string());
    f.lore.diffs.lock().unwrap().insert(heads, paths);
}

/// `branch` is at `head` in lorehub.
pub(super) fn at(f: &Fixture, branch: &str, head: &str) {
    f.lore
        .heads
        .lock()
        .unwrap()
        .insert(branch.to_string(), head.to_string());
}

/// The outcomes for `repository`'s reads of passes run until one ends under `ROWS_PER_PASS`.
pub(super) async fn owner_pass(f: &Fixture, repository: &str) -> Vec<Outcome> {
    let (_stop_tx, stop) = watch::channel(false);
    let mut mine = Vec::new();
    for _ in 0..MAX_PASSES {
        let outcomes = run_pass(&f.svc, &stop).await.unwrap();
        let full = outcomes.len() == ROWS_PER_PASS;
        mine.extend(outcomes.into_iter().filter(|(r, _)| r == repository).map(|(_, o)| o));
        if !full {
            return mine;
        }
    }
    panic!("reads were still due after {MAX_PASSES} full passes");
}

async fn signalled(entered: &Notify, what: &str) {
    let waited = tokio::time::timeout(PATIENCE, entered.notified()).await;
    waited.unwrap_or_else(|_| panic!("{what} did not start"));
}

async fn ended(passing: JoinHandle<Vec<Outcome>>) -> Vec<Outcome> {
    let waited = tokio::time::timeout(PATIENCE, passing).await;
    waited.expect("the pass ends").unwrap()
}

/// A pass whose first read has its answer and waits for the notify returned.
async fn reading(f: &Fixture, repository: &str) -> (JoinHandle<Vec<Outcome>>, Arc<Notify>) {
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    *f.lore.touched_gate.lock().unwrap() = Some((entered.clone(), release.clone()));
    let passing = {
        let (f, repository) = (f.clone(), repository.to_string());
        tokio::spawn(async move { owner_pass(&f, &repository).await })
    };
    signalled(&entered, "the read").await;
    (passing, release)
}

async fn touched(f: &Fixture, id: &str) -> Option<OwnersTouched> {
    f.svc
        .store
        .owners_touched(&f.svc.store.pool, &[id.to_string()])
        .await
        .unwrap()
        .remove(id)
}

async fn state(f: &Fixture, id: &str) -> TouchState {
    touched(f, id).await.expect("the repository has rules").state
}

/// The answer whose rule `i` has `rules[i]` changes, the first of them at the path.
fn known(rules: &[(i64, &str)]) -> TouchState {
    let touch = |(count, example): &(i64, &str)| RuleTouch {
        count: *count,
        example: (*count > 0).then(|| example.to_string()),
    };
    TouchState::Known(rules.iter().map(touch).collect())
}

fn asked(f: &Fixture) -> Vec<(String, String, Vec<String>)> {
    std::mem::take(&mut *f.lore.touched_calls.lock().unwrap())
}

pub(super) async fn make_due(pool: &PgPool, repository: &str) {
    for sql in [
        "UPDATE review.owner_reads r SET not_before = now() FROM review.merge_requests m \
         WHERE m.id = r.merge_request_id AND m.repository = $1",
        "UPDATE review.owner_read_pauses SET not_before = now() WHERE repository = $1",
    ] {
        sqlx::query(sql).bind(repository).execute(pool).await.unwrap();
    }
}

/// The failures in a row that pause `repository`, and the seconds left; `None` without a pause.
async fn pause(pool: &PgPool, repository: &str) -> Option<(i32, f64)> {
    sqlx::query_as(
        "SELECT failures, extract(epoch FROM not_before - clock_timestamp())::float8 \
         FROM review.owner_read_pauses WHERE repository = $1",
    )
    .bind(repository)
    .fetch_optional(pool)
    .await
    .unwrap()
}

/// The failures of the read of `id` and the seconds until it is due.
async fn waits(pool: &PgPool, id: &str) -> (i32, f64) {
    sqlx::query_as(
        "SELECT failures, extract(epoch FROM not_before - clock_timestamp())::float8 \
         FROM review.owner_reads WHERE merge_request_id = $1::uuid",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The reads of the merge requests `ids` and the pauses of `repository` that are stored.
async fn rows_left(pool: &PgPool, repository: &str, ids: &[String]) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM review.owner_reads WHERE merge_request_id = ANY($2::uuid[])) + \
                (SELECT count(*) FROM review.owner_read_pauses WHERE repository = $1)",
    )
    .bind(repository)
    .bind(ids)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub(super) fn down() -> Error {
    Error::unavailable("fake lorehub: the diff broke")
}

#[tokio::test]
async fn rules_turned_on_over_open_requests_are_read_once_for_each() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, boss) = repository_with(&f, &[]).await;
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let target = lore_id();
        let first = request(&f, &boss, &repository, &target).await;
        let draft = create_with(&f, &boss, &repository, &target, 1, &[]).await;
        let shut = request(&f, &boss, &repository, &target).await;
        f.svc.close(Identity::user(&boss), shut.id.clone()).await.unwrap();
        assert!(owner_pass(&f, &repository).await.is_empty());
        assert!(asked(&f).is_empty(), "without rules no diff is read");
        assert_eq!(touched(&f, &first.id).await, None);

        save(&f, &boss, &repository, &RULES, 0).await.unwrap();
        assert_eq!(state(&f, &first.id).await, TouchState::NotRead);
        let head = head_of(&target);
        diff(&f, &head, &first.source_head, &[CODE, LOBBY, "content/maps/notes.txt"]);
        diff(&f, &head, &draft.source_head, &[CODE]);
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Stored, Outcome::Stored]);
        assert_eq!(
            touched(&f, &first.id).await,
            Some(OwnersTouched {
                source_head: first.source_head.clone(),
                revision: 1,
                state: known(&[(2, LOBBY), (1, LOBBY)]),
            })
        );
        assert_eq!(state(&f, &draft.id).await, known(&[(0, ""), (0, "")]));
        let mut sent = asked(&f);
        sent.sort();
        let patterns = vec![MAPS.to_string(), UMAPS.to_string()];
        let mut wanted = [&first, &draft].map(|mr| (head.clone(), mr.source_head.clone(), patterns.clone()));
        wanted.sort();
        assert_eq!(sent, wanted, "the closed one is not read");
        assert!(owner_pass(&f, &repository).await.is_empty(), "nothing is due again");
        assert_eq!(rows_left(&p, &repository, &[shut.id]).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_push_to_the_source_during_a_read_stores_nothing_for_either_head() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, boss) = repository_with(&f, &RULES).await;
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let target = lore_id();
        let mr = request(&f, &boss, &repository, &target).await;
        diff(&f, &head_of(&target), &rev('b'), &[LOBBY]);
        let (passing, release) = reading(&f, &repository).await;
        at(&f, &mr.source_branch, &rev('b'));
        push_by(&f, &p, &repository, &mr.source_branch, &mr.source_head, &rev('b'), None).await;
        assert_eq!(state(&f, &mr.id).await, TouchState::NotRead);
        release.notify_one();
        assert_eq!(ended(passing).await, [Outcome::Lost, Outcome::Stored]);
        let stored = touched(&f, &mr.id).await.unwrap();
        assert_eq!(
            (stored.source_head, stored.state),
            (rev('b'), known(&[(1, LOBBY), (1, LOBBY)]))
        );

        push_by(&f, &p, &repository, &mr.source_branch, &rev('b'), &rev('c'), None).await;
        assert_eq!(
            state(&f, &mr.id).await,
            TouchState::NotRead,
            "the answer is of the old head"
        );
    })
    .await;
}

#[tokio::test]
async fn a_push_to_the_target_during_a_read_voids_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, boss) = repository_with(&f, &RULES).await;
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let target = lore_id();
        let mr = request(&f, &boss, &repository, &target).await;
        diff(&f, &rev('t'), &mr.source_head, &[LOBBY]);
        let (passing, release) = reading(&f, &repository).await;
        // The worker holds "nothing touched", read against the old target.
        at(&f, &target, &rev('t'));
        push_by(&f, &p, &repository, &target, &head_of(&target), &rev('t'), None).await;
        release.notify_one();
        assert_eq!(ended(passing).await, [Outcome::Lost, Outcome::Stored]);
        assert_eq!(state(&f, &mr.id).await, known(&[(1, LOBBY), (1, LOBBY)]));
    })
    .await;
}

#[tokio::test]
async fn a_list_saved_during_a_read_is_read_again() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, boss) = repository_with(&f, &[(MAPS, ANN)]).await;
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let target = lore_id();
        let mr = request(&f, &boss, &repository, &target).await;
        diff(&f, &head_of(&target), &mr.source_head, &[CODE]);
        let (passing, release) = reading(&f, &repository).await;
        save(&f, &boss, &repository, &[(CODE, ANN)], 1).await.unwrap();
        release.notify_one();
        assert_eq!(ended(passing).await, [Outcome::Lost, Outcome::Stored]);
        let stored = touched(&f, &mr.id).await.unwrap();
        assert_eq!((stored.revision, stored.state), (2, known(&[(1, CODE)])));

        save(&f, &boss, &repository, &RULES, 2).await.unwrap();
        assert_eq!(
            state(&f, &mr.id).await,
            TouchState::NotRead,
            "the answer is of the old list"
        );
    })
    .await;
}

#[tokio::test]
async fn two_workers_never_read_the_same_request_and_a_lost_lease_stores_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, boss) = repository_with(&f, &RULES).await;
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let target = lore_id();
        let mr = request(&f, &boss, &repository, &target).await;
        let (passing, release) = reading(&f, &repository).await;
        assert!(owner_pass(&f, &repository).await.is_empty(), "the lease holds");
        // The first worker's lease runs out; its answer is older than the second one's.
        make_due(&p, &repository).await;
        diff(&f, &head_of(&target), &mr.source_head, &[LOBBY]);
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Stored]);
        release.notify_one();
        assert_eq!(ended(passing).await, [Outcome::Lost]);
        assert_eq!(state(&f, &mr.id).await, known(&[(1, LOBBY), (1, LOBBY)]));

        let mut ids = Vec::new();
        for _ in 0..6 {
            ids.push(request(&f, &boss, &repository, &target).await.id);
        }
        let claims = (0..24).map(|_| f.svc.store.claim_owner_read(Duration::from_secs(60)));
        let claimed = futures::future::join_all(claims).await;
        let mut claimed: Vec<String> = claimed
            .into_iter()
            .filter_map(|claim| claim.unwrap().map(|read| read.merge_request_id))
            .filter(|id| ids.contains(id))
            .collect();
        let all = claimed.len();
        claimed.sort();
        claimed.dedup();
        assert!(
            all > 0 && all == claimed.len(),
            "{all} claims of {} requests",
            claimed.len()
        );
    })
    .await;
}

#[tokio::test]
async fn a_failed_read_says_so_and_waits_longer_each_time() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, boss) = repository_with(&f, &RULES).await;
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let target = lore_id();
        let mr = request(&f, &boss, &repository, &target).await;
        *f.lore.touched_failure.lock().unwrap() = Some(down);
        for (failures, seconds) in [(1, 5.0), (2, 10.0), (3, 20.0)] {
            assert_eq!(owner_pass(&f, &repository).await, [Outcome::Retry]);
            assert_eq!(state(&f, &mr.id).await, TouchState::Failed);
            let (counted, wait) = waits(&p, &mr.id).await;
            assert_eq!(counted, failures);
            assert!(
                wait > seconds - 4.0 && wait <= seconds,
                "{wait} s after failure {failures}"
            );
            assert!(owner_pass(&f, &repository).await.is_empty(), "not before its time");
            let (paused, wait) = pause(&p, &repository).await.unwrap();
            assert!(paused == 1 && wait <= 5.0, "one request pauses the repository {wait} s");
            make_due(&p, &repository).await;
        }
        // Nothing ends the tries, however many failed.
        sqlx::query("UPDATE review.owner_reads SET failures = 5000 WHERE merge_request_id = $1::uuid")
            .bind(&mr.id)
            .execute(&p)
            .await
            .unwrap();
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Retry]);
        let (_, wait) = waits(&p, &mr.id).await;
        assert!(wait > 290.0 && wait <= 300.0, "{wait}");

        // Another head is another read.
        push_by(&f, &p, &repository, &mr.source_branch, &mr.source_head, &rev('b'), None).await;
        assert_eq!(state(&f, &mr.id).await, TouchState::NotRead);
        make_due(&p, &repository).await;
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Retry]);
        assert_eq!(waits(&p, &mr.id).await.0, 1);

        *f.lore.touched_failure.lock().unwrap() = None;
        make_due(&p, &repository).await;
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Stored]);
        assert_eq!(state(&f, &mr.id).await, known(&[(0, ""), (0, "")]));
        assert_eq!(pause(&p, &repository).await, None, "an answer lifts the pause");
    })
    .await;
}

#[tokio::test]
async fn a_failing_repository_pauses_as_a_whole_and_a_healthy_one_is_read() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (broken, boss) = repository_with(&f, &RULES).await;
    let (healthy, lead) = repository_with(&f, &RULES).await;
    let p = pool.clone();
    with_cleanup(&pool, vec![broken.clone(), healthy.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let target = lore_id();
        for _ in 0..4 {
            let mr = request(&f, &boss, &broken, &target).await;
            f.lore.unreadable.lock().unwrap().insert(mr.source_head, down);
        }
        for _ in 0..3 {
            request(&f, &lead, &healthy, &target).await;
        }
        let (_stop_tx, stop) = watch::channel(false);
        let outcomes = run_pass(&f.svc, &stop).await.unwrap();
        let of = |repository: &str| outcomes.iter().filter(|(r, _)| r == repository).count();
        assert_eq!((of(&broken), of(&healthy)), (1, 3), "{outcomes:?}");
        for (failures, seconds) in [(2, 10.0), (3, 20.0)] {
            make_due(&p, &broken).await;
            assert_eq!(owner_pass(&f, &broken).await, [Outcome::Retry]);
            let (paused, wait) = pause(&p, &broken).await.unwrap();
            assert_eq!(paused, failures);
            assert!(
                wait > seconds - 4.0 && wait <= seconds,
                "{wait} s after failure {failures}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn a_request_that_cannot_be_read_holds_up_no_other_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, boss) = repository_with(&f, &RULES).await;
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let (gone, target) = (lore_id(), lore_id());
        let orphan = request(&f, &boss, &repository, &gone).await;
        f.lore.unknown.lock().unwrap().push(gone.clone());
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Retry]);
        assert_eq!(state(&f, &orphan.id).await, TouchState::Failed);
        assert_eq!(
            pause(&p, &repository).await,
            None,
            "a deleted target is its own trouble"
        );
        let other = request(&f, &boss, &repository, &target).await;
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Stored]);
        assert_eq!(state(&f, &other.id).await, known(&[(0, ""), (0, "")]));

        // The target comes back under its id, seen as a new branch.
        f.lore.unknown.lock().unwrap().clear();
        at(&f, &gone, &rev('t'));
        diff(&f, &rev('t'), &orphan.source_head, &[LOBBY]);
        created(&f, &p, &repository, &gone, &rev('t')).await;
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Stored], "due at once");
        assert_eq!(state(&f, &orphan.id).await, known(&[(1, LOBBY), (1, LOBBY)]));
    })
    .await;
}

/// Five minutes pass for the reads of `repository`: every backoff and pause is over.
async fn later(pool: &PgPool, repository: &str) {
    for sql in [
        "UPDATE review.owner_reads r SET not_before = r.not_before - interval '5 minutes' FROM review.merge_requests m \
         WHERE m.id = r.merge_request_id AND m.repository = $1",
        "UPDATE review.owner_read_pauses SET not_before = not_before - interval '5 minutes' WHERE repository = $1",
        "UPDATE review.merge_requests SET created_at = created_at - interval '5 minutes' WHERE repository = $1",
    ] {
        sqlx::query(sql).bind(repository).execute(pool).await.unwrap();
    }
}

#[tokio::test]
async fn two_failing_requests_do_not_starve_a_reread() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, boss) = repository_with(&f, &RULES).await;
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let target = lore_id();
        let healthy = request(&f, &boss, &repository, &target).await;
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Stored]);
        let mut failing = Vec::new();
        for _ in 0..2 {
            let mr = request(&f, &boss, &repository, &target).await;
            f.lore.unreadable.lock().unwrap().insert(mr.source_head.clone(), down);
            failing.push(mr.source_head);
        }
        // Both have failed more than once before the target moves.
        for _ in 0..4 {
            assert_eq!(owner_pass(&f, &repository).await, [Outcome::Retry]);
            later(&p, &repository).await;
        }
        asked(&f);
        let mut head = head_of(&target);
        for round in ['1', '2', '3', '4', '5', '6'] {
            let previous = std::mem::replace(&mut head, rev(round));
            at(&f, &target, &head);
            diff(&f, &head, &healthy.source_head, &[LOBBY]);
            push_by(&f, &p, &repository, &target, &previous, &head, None).await;
            let mut stored = false;
            for _ in 0..3 {
                stored |= owner_pass(&f, &repository).await.contains(&Outcome::Stored);
                later(&p, &repository).await;
            }
            assert!(stored, "not read again after push {round}");
            assert_eq!(state(&f, &healthy.id).await, known(&[(1, LOBBY), (1, LOBBY)]));
        }
        let sent = asked(&f);
        for source in failing {
            let tries = sent.iter().filter(|(_, asked, _)| *asked == source).count();
            assert!(tries >= 3, "a failing request was tried {tries} times");
        }
    })
    .await;
}

#[tokio::test]
async fn an_older_lorehub_without_the_method_is_a_failed_read() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, boss) = repository_with(&f, &RULES).await;
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let mr = request(&f, &boss, &repository, &lore_id()).await;
        *f.lore.touched_failure.lock().unwrap() = Some(|| Error::not_found("unknown method lorehub.touchedPatterns"));
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Retry]);
        assert_eq!(state(&f, &mr.id).await, TouchState::Failed);
        assert!(pause(&p, &repository).await.is_some());
        // lorehub is updated.
        *f.lore.touched_failure.lock().unwrap() = None;
        make_due(&p, &repository).await;
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Stored]);
    })
    .await;
}

#[tokio::test]
async fn a_closed_request_is_not_read_and_a_reopened_one_is_read_again() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, boss) = repository_with(&f, &RULES).await;
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let target = lore_id();
        let mr = request(&f, &boss, &repository, &target).await;
        let author = Identity::user(&boss);
        let (passing, release) = reading(&f, &repository).await;
        f.svc.close(author.clone(), mr.id.clone()).await.unwrap();
        release.notify_one();
        assert_eq!(ended(passing).await, [Outcome::Lost], "closed while it was read");
        f.svc.reopen(author.clone(), mr.id.clone()).await.unwrap();
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Stored], "due at once");

        // The target moves while the request is closed.
        f.svc.close(author.clone(), mr.id.clone()).await.unwrap();
        at(&f, &target, &rev('t'));
        diff(&f, &rev('t'), &mr.source_head, &[LOBBY]);
        push_by(&f, &p, &repository, &target, &head_of(&target), &rev('t'), None).await;
        assert!(owner_pass(&f, &repository).await.is_empty());
        f.svc.reopen(author.clone(), mr.id.clone()).await.unwrap();
        // Closed and reopened within one read: the read is void although nothing it checks has moved.
        let (passing, release) = reading(&f, &repository).await;
        f.svc.close(author.clone(), mr.id.clone()).await.unwrap();
        f.svc.reopen(author, mr.id.clone()).await.unwrap();
        release.notify_one();
        assert_eq!(ended(passing).await, [Outcome::Lost, Outcome::Stored]);
        assert_eq!(state(&f, &mr.id).await, known(&[(1, LOBBY), (1, LOBBY)]));
    })
    .await;
}

#[tokio::test]
async fn a_moved_target_replaces_the_answer_which_stands_until_then() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, boss) = repository_with(&f, &RULES).await;
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let (target, elsewhere) = (lore_id(), lore_id());
        let mr = request(&f, &boss, &repository, &target).await;
        let other = request(&f, &boss, &repository, &elsewhere).await;
        let before = head_of(&target);
        diff(&f, &before, &mr.source_head, &[LOBBY, CODE]);
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Stored, Outcome::Stored]);
        let touches = known(&[(1, LOBBY), (1, LOBBY)]);
        assert_eq!(state(&f, &mr.id).await, touches);
        asked(&f);

        // Another request brought the map: only the code is left of this one.
        diff(&f, &rev('t'), &mr.source_head, &[CODE]);
        at(&f, &target, &rev('t'));
        push_by(&f, &p, &repository, &target, &before, &rev('t'), None).await;
        assert_eq!(state(&f, &mr.id).await, touches, "the last answer stands");
        *f.lore.touched_failure.lock().unwrap() = Some(down);
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Retry]);
        assert_eq!(state(&f, &mr.id).await, touches, "also after a failed read");
        *f.lore.touched_failure.lock().unwrap() = None;
        make_due(&p, &repository).await;
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Stored]);
        assert_eq!(state(&f, &mr.id).await, known(&[(0, ""), (0, "")]));

        // The target is rewritten to where it was: the map is the request's again.
        at(&f, &target, &before);
        push_by(&f, &p, &repository, &target, &rev('t'), &before, None).await;
        assert_eq!(owner_pass(&f, &repository).await, [Outcome::Stored]);
        assert_eq!(state(&f, &mr.id).await, touches);
        assert!(
            asked(&f).iter().all(|(_, source, _)| *source != other.source_head),
            "a request into another branch is not read again"
        );
    })
    .await;
}

#[tokio::test]
async fn an_emptied_list_a_deleted_request_and_a_purge_leave_no_rows() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, boss) = repository_with(&f, &RULES).await;
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = OWNER_PASSES.lock().await;
        let _purges = PURGES.lock().await;
        let target = lore_id();
        let first = request(&f, &boss, &repository, &target).await;
        let second = request(&f, &boss, &repository, &target).await;
        let ids = [first.id.clone(), second.id.clone()];
        f.lore
            .unreadable
            .lock()
            .unwrap()
            .insert(second.source_head.clone(), down);
        for _ in 0..2 {
            owner_pass(&f, &repository).await;
            make_due(&p, &repository).await;
        }
        sqlx::query(
            "INSERT INTO review.owner_read_pauses VALUES ($1, 1, $2::uuid, false, now()) ON CONFLICT (repository) DO NOTHING",
        )
        .bind(&repository)
        .bind(&second.id)
        .execute(&p)
        .await
        .unwrap();
        assert_eq!(rows_left(&p, &repository, &ids).await, 3);

        // Emptied while the second is read again.
        let (passing, release) = reading(&f, &repository).await;
        save(&f, &boss, &repository, &[], 1).await.unwrap();
        assert_eq!(rows_left(&p, &repository, &ids).await, 0);
        release.notify_one();
        assert_eq!(ended(passing).await, [Outcome::Lost]);
        assert_eq!(rows_left(&p, &repository, &ids).await, 0, "the read wrote nothing back");
        assert_eq!(touched(&f, &first.id).await, None);
        asked(&f);
        assert!(owner_pass(&f, &repository).await.is_empty());
        assert!(asked(&f).is_empty(), "without rules no diff is read");

        save(&f, &boss, &repository, &RULES, 2).await.unwrap();
        *f.lore.touched_failure.lock().unwrap() = Some(down);
        owner_pass(&f, &repository).await;
        make_due(&p, &repository).await;
        owner_pass(&f, &repository).await;
        assert_eq!(rows_left(&p, &repository, &ids).await, 3);
        sqlx::query("DELETE FROM review.merge_requests WHERE id = $1::uuid")
            .bind(&first.id)
            .execute(&p)
            .await
            .unwrap();
        assert_eq!(rows_left(&p, &repository, &ids).await, 2);

        repository_changed(&f, &p, &repository, lorehubevents::CHANGE_UNREGISTERED).await;
        make_due(&p, &repository).await;
        assert!(
            owner_pass(&f, &repository).await.is_empty(),
            "a purged repository is not read"
        );
        for _ in 0..20 {
            fired(&f, &p, schedulerevents::schedule_names::USER_PURGE).await;
            if rows_left(&p, &repository, &ids).await == 0 {
                break;
            }
        }
        assert_eq!(rows_left(&p, &repository, &ids).await, 0);
    })
    .await;
}

#[test]
fn an_example_is_cut_on_a_character_and_loses_its_nul() {
    assert_eq!(stored_example(LOBBY), LOBBY);
    assert_eq!(stored_example("a\0b"), "ab");
    let long = format!("a{}", "ż".repeat(MAX_EXAMPLE_BYTES));
    let cut = stored_example(&long);
    assert_eq!(cut.len(), MAX_EXAMPLE_BYTES - 1);
    assert!(long.starts_with(&cut));
}

/// Runs `body` with a registered and migrated module on a database of its own, where no other test's request is due.
async fn on_own_database<Fut>(pool: &PgPool, body: impl FnOnce(PgPool, Review, Context) -> Fut + Send + 'static)
where
    Fut: Future<Output = ()> + Send + 'static,
{
    let (database, own) = super::schema::throwaway_database(pool).await;
    let ctx = Context::with_db(own.clone());
    let module = Review::new();
    module.register(&ctx).unwrap();
    let migrated = module.migrate(&ctx).await;
    let outcome = tokio::spawn(body(own.clone(), module, ctx)).await;
    own.close().await;
    super::schema::drop_database(pool, &database).await;
    migrated.unwrap();
    outcome.unwrap();
}

async fn insert_request(pool: &PgPool, repository: &str, id: &str, target: &str, source_head: &str) {
    sqlx::query(
        "INSERT INTO review.merge_requests (id, repository, source_branch, target_branch, source_head, \
           base_head, title, description, author_id, author_handle, state, draft, labels) \
         VALUES ($1::uuid, $2, $1, $3, $4, '', 't', '', 'u', 'u', 'open', false, '{}')",
    )
    .bind(id)
    .bind(repository)
    .bind(target)
    .bind(source_head)
    .execute(pool)
    .await
    .unwrap();
}

/// A list of one rule, at revision 1.
async fn insert_list(pool: &PgPool, repository: &str) {
    sqlx::query("INSERT INTO review.path_owners VALUES ($1, ARRAY['*'], '{}', '{}', '{}', 1, '', now())")
        .bind(repository)
        .execute(pool)
        .await
        .unwrap();
}

/// One claim at a time, five minutes apart, while each step makes every open request due again: nobody waits for long,
/// whether its last read failed, was answered or was overtaken, however many others fail.
#[tokio::test]
async fn every_due_request_gets_its_turn() {
    let Some(pool) = test_pool().await else { return };
    on_own_database(&pool, |p, module, _ctx| async move {
        let svc = module.svc();
        let (repository, target) = (lore_id(), lore_id());
        // By id the failing ones come first, then the overtaken one.
        let id = |n: u32| format!("00000000-0000-4000-8000-{n:012}");
        let failing: Vec<String> = (1..=10).map(id).collect();
        let (overtaken, late, none) = (id(11), id(14), [String::new()]);
        let mut last = HashMap::new();
        for id in (1..=13).map(id) {
            insert_request(&p, &repository, &id, &target, &rev('a')).await;
            last.insert(id, 0);
        }
        insert_list(&p, &repository).await;
        for step in 1..=90 {
            if step == 60 {
                insert_request(&p, &repository, &late, &target, &rev('a')).await;
                last.insert(late.clone(), step);
            }
            let claim = svc.store.claim_owner_read(Duration::from_secs(180)).await.unwrap();
            let read = claim.expect("something is due at every step");
            let mut tx = p.begin().await.unwrap();
            if failing.contains(&read.merge_request_id) {
                let failed = svc
                    .store
                    .fail_owner_read_tx(&mut tx, &read, Duration::from_secs(300), true);
                assert!(failed.await.unwrap());
            } else {
                if read.merge_request_id == overtaken {
                    svc.store.reread_owners_tx(&mut *tx, &overtaken).await.unwrap();
                }
                let stored = svc.store.store_owner_read_tx(&mut tx, &read, &[0], &none);
                assert_eq!(stored.await.unwrap(), read.merge_request_id != overtaken);
            }
            tx.commit().await.unwrap();
            last.insert(read.merge_request_id, step);
            for (id, turn) in &last {
                // Until each had its first turn nobody has failed. Then every other turn at most is a retry.
                let most = match failing.contains(id) {
                    _ if step < 30 => 30,
                    true => 26,
                    false => 9,
                };
                assert!(step - turn <= most, "at step {step} {id} waits since step {turn}");
            }
            later(&p, &repository).await;
            let mut tx = p.begin().await.unwrap();
            svc.store
                .reread_owners_into_tx(&mut tx, &repository, &target)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
    })
    .await;
}

/// The claim that waits looked for a due request before the other one was committed.
#[tokio::test]
async fn a_claim_that_waited_for_another_one_does_not_take_it() {
    let Some(pool) = test_pool().await else { return };
    let watching = pool.clone();
    on_own_database(&pool, |p, module, _ctx| async move {
        let (repository, id, theirs) = (lore_id(), user(), user());
        insert_request(&p, &repository, &id, &lore_id(), &rev('a')).await;
        insert_list(&p, &repository).await;
        let mut tx = p.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO review.owner_reads (merge_request_id, asked_head, asked_revision, claim, not_before) \
             VALUES ($1::uuid, $2, 1, $3::uuid, now() + interval '1 minute')",
        )
        .bind(&id)
        .bind(rev('a'))
        .bind(&theirs)
        .execute(&mut *tx)
        .await
        .unwrap();
        let svc = module.svc();
        let claiming = tokio::spawn(async move { svc.store.claim_owner_read(Duration::from_secs(60)).await });
        wait_blocked_by(&watching, blocker, &claiming, "the claim").await;
        tx.commit().await.unwrap();
        assert!(claiming.await.unwrap().unwrap().is_none());
        let holds: String = sqlx::query_scalar("SELECT claim::text FROM review.owner_reads")
            .fetch_one(&p)
            .await
            .unwrap();
        assert_eq!(holds, theirs);
    })
    .await;
}

/// The module's own `start`, which both `cmd/server` and `cmd/review-svc` run.
#[tokio::test]
async fn the_started_module_reads_and_stops_in_the_middle_of_a_read() {
    let Some(pool) = test_pool().await else { return };
    on_own_database(&pool, |p, module, ctx| async move {
        let lore = Arc::new(FakeLore::default());
        module.svc().revisions.set(lore.clone()).ok().expect("lore set once");
        let (repository, target, first, second) = (lore_id(), lore_id(), user(), user());
        lore.repositories.lock().unwrap().push(repository.clone());
        insert_request(&p, &repository, &first, &target, &rev('a')).await;
        insert_list(&p, &repository).await;
        module.start(&ctx).await.unwrap();
        let svc = module.svc();
        let wait = async {
            loop {
                let ids = std::slice::from_ref(&first);
                let stored = svc
                    .store
                    .owners_touched(&svc.store.pool, ids)
                    .await
                    .unwrap()
                    .remove(&first);
                if stored.unwrap().state == known(&[(0, "")]) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(30), wait)
            .await
            .expect("the worker read it");

        let entered = Arc::new(Notify::new());
        *lore.touched_gate.lock().unwrap() = Some((entered.clone(), Arc::new(Notify::new())));
        insert_request(&p, &repository, &second, &target, &rev('b')).await;
        signalled(&entered, "the read of the second").await;
        let stopping = std::time::Instant::now();
        module.stop(&ctx).await.unwrap();
        assert!(stopping.elapsed() < Duration::from_secs(3), "{:?}", stopping.elapsed());
        assert!(module.owner_reads_liveness.check().is_ok());
        assert!(waits(&p, &second).await.1 <= 0.0, "the next start reads it at once");
    })
    .await;
}
