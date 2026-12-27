//! `propose_change` over the fake lorehub: one branch, one revision and one merge request however often it is sent and
//! wherever a process stops. The worker's passes run one at a time (`PROPOSALS`): a pass claims every due row.
//! A stopped process is a call left hanging in lorehub for good, whose hold on the change has run out.

use std::time::Duration;

use lorehubapi::{ChangeRefusal, CreateRefusal, FileRefusal, MergeLock, PushOutcome, PushRefusal};
use reviewapi::{
    ChangeAction, ChangeAnswer, ChangedFile, ProposedChange, CHANGE_OPENED, CHANGE_REFUSED, CHANGE_RUNNING,
    MAX_CHANGED_BYTES, REFUSED_FILES, REFUSED_LOCKED, REFUSED_NAME_TAKEN, REFUSED_OTHER_CHANGE,
};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::auto_open::{auto_pass, created, requests, AUTO_PASSES};
use super::merge_now::{entered, gate, TOKEN};
use super::merges_fake::Gate;
use super::purge::{reader, repository_changed, sweep, user_deleted, with_purge_cleanup};
use super::*;
use crate::auto_open::Outcome as AutoOutcome;
use crate::checks::AGENT_MAY_NOT_CHANGE;
use crate::proposing::{run_pass, Outcome};
use crate::proposing_refusals::{HEAD_MOVED, NO_ANSWER, TARGET_GONE, TOO_LARGE, UNSETTLED};
use crate::purge::MRS_PER_FIRE;

static PROPOSALS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const CONTENT: &str = "bmV3IHRleHQK";

type Edit = fn(&mut ProposedChange);

fn change(repository: &str) -> ProposedChange {
    let parent = lore_id();
    ProposedChange {
        repository: repository.to_string(),
        branch: lore_id(),
        name: format!("fix-{}", unique()),
        start: head_of(&parent),
        parent,
        target_branch: lore_id(),
        title: "Correct the text".to_string(),
        description: "It was wrong.".to_string(),
        message: "Correct the text\r\n\r\nIt was wrong.\n".to_string(),
        files: vec![
            ChangedFile {
                path: "docs/a.txt".to_string(),
                action: ChangeAction::Replace,
                content: Some(CONTENT.to_string()),
            },
            ChangedFile {
                path: "docs/b.txt".to_string(),
                action: ChangeAction::Delete,
                content: None,
            },
        ],
    }
}

/// A repository the fake lorehub answers for, somebody who may write there, and a change.
fn setup(f: &Fixture, repository: &str) -> (String, ProposedChange) {
    f.lore.repositories.lock().unwrap().push(repository.to_string());
    (reader(f, repository, "Mia#0003"), change(repository))
}

async fn propose(f: &Fixture, who: &str, change: &ProposedChange) -> Result<ChangeAnswer, Error> {
    f.svc
        .propose_change(Identity::user(who), change.clone(), TOKEN.to_string())
        .await
}

fn spawn(f: &Fixture, who: &str, change: &ProposedChange) -> JoinHandle<Result<ChangeAnswer, Error>> {
    let (f, who, change) = (f.clone(), who.to_string(), change.clone());
    tokio::spawn(async move { propose(&f, &who, &change).await })
}

/// `(state, reason, lasting)`.
fn told(answer: &ChangeAnswer) -> (&str, &str, bool) {
    let refusal = answer.refusal.as_ref();
    (
        &answer.state,
        refusal.map_or("", |refusal| refusal.reason.as_str()),
        refusal.is_some_and(|refusal| refusal.lasting),
    )
}

/// How often lorehub was asked for a branch, a build and a push.
fn asked(f: &Fixture) -> (usize, usize, usize) {
    let changes = &f.changes;
    (
        changes.creates.lock().unwrap().len(),
        changes.builds.lock().unwrap().len(),
        changes.pushes.lock().unwrap().len(),
    )
}

async fn set(pool: &PgPool, change: &ProposedChange, sql: &'static str) {
    let done = sqlx::query(sql).bind(&change.branch).execute(pool).await.unwrap();
    assert_eq!(done.rows_affected(), 1, "{sql}");
}

/// The hold of a call that stopped runs out.
async fn let_go(pool: &PgPool, change: &ProposedChange) {
    let sql = "UPDATE review.branch_changes SET claimed_until = clock_timestamp() WHERE branch = $1";
    set(pool, change, sql).await;
}

async fn make_due(pool: &PgPool, change: &ProposedChange) {
    let sql = "UPDATE review.branch_changes SET not_before = clock_timestamp() WHERE branch = $1";
    set(pool, change, sql).await;
}

/// No push of the change can land any more.
async fn wait_out(pool: &PgPool, change: &ProposedChange) {
    let sql = "UPDATE review.branch_changes SET start_by = start_by - interval '10 minutes' WHERE branch = $1";
    set(pool, change, sql).await;
    make_due(pool, change).await;
}

/// The state, reason and revision kept of the change.
async fn row(pool: &PgPool, change: &ProposedChange) -> Option<(String, String, String)> {
    sqlx::query_as("SELECT state, reason, revision FROM review.branch_changes WHERE branch = $1")
        .bind(&change.branch)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn worker(f: &Fixture, repository: &str) -> Vec<Outcome> {
    let (_stop_tx, stop) = watch::channel(false);
    let outcomes = run_pass(&f.svc, &stop).await.unwrap();
    let mine = outcomes.into_iter().filter(|(r, _)| r == repository);
    mine.map(|(_, outcome)| outcome).collect()
}

/// Sends the change to a process that stops at `at`.
async fn stopped_at(f: &Fixture, pool: &PgPool, who: &str, change: &ProposedChange, at: &Mutex<Option<Gate>>) {
    let reached = gate();
    *at.lock().unwrap() = Some(reached.clone());
    let call = spawn(f, who, change);
    entered(&reached).await;
    call.abort();
    let_go(pool, change).await;
}

#[tokio::test]
async fn a_change_on_a_new_branch_opens_its_request_once_and_a_repeat_gets_the_same_answer() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PROPOSALS.lock().await;
        let (mia, asked_for) = setup(&f, &repository);
        let answer = propose(&f, &mia, &asked_for).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_OPENED, "", false));

        let mr = requests(&f, &repository).await.remove(0);
        assert_eq!((&answer.merge_request_id, answer.number), (&mr.id, mr.number));
        assert_eq!(
            (&mr.source_branch, &mr.target_branch),
            (&asked_for.branch, &asked_for.target_branch)
        );
        assert_eq!(
            (&mr.title, &mr.description, mr.draft),
            (&asked_for.title, &asked_for.description, 0)
        );
        assert_eq!(
            (mr.author_id.as_str(), mr.author_handle.as_str()),
            (mia.as_str(), "Mia#0003")
        );
        let (create, build, push) = (
            f.changes.creates.lock().unwrap()[0].clone(),
            f.changes.builds.lock().unwrap()[0].clone(),
            f.changes.pushes.lock().unwrap()[0].clone(),
        );
        assert_eq!(
            (&create.branch, &create.name, &create.parent, &create.start),
            (&asked_for.branch, &asked_for.name, &asked_for.parent, &asked_for.start)
        );
        assert_eq!((&build.branch, &build.head), (&asked_for.branch, &asked_for.start));
        assert_eq!(
            build.message,
            "Correct the text\n\nIt was wrong.\n\nChanged in the portal."
        );
        assert_eq!(build.files[0].content.as_deref(), Some(CONTENT));
        assert_eq!((&push.head, &push.revision), (&asked_for.start, &mr.source_head));
        assert_eq!(mr.base_head, head_of(&asked_for.target_branch));
        assert_eq!([&create.person, &build.person, &push.person], [&mia; 3]);
        assert_eq!([&create.token, &build.token, &push.token], [TOKEN; 3]);

        let kept: String = sqlx::query_scalar("SELECT c::text FROM review.branch_changes c WHERE branch = $1")
            .bind(&asked_for.branch)
            .fetch_one(&p)
            .await
            .unwrap();
        assert!(!kept.contains(TOKEN) && !kept.contains(CONTENT) && !kept.contains("wrong"));

        assert_eq!(propose(&f, &mia, &asked_for).await.unwrap(), answer);
        assert_eq!(asked(&f), (1, 1, 1), "a repeat asks lorehub for nothing");
        assert_eq!(opened_events(&p, &repository).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn another_change_under_the_same_branch_id_is_refused_by_name() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PROPOSALS.lock().await;
        let (mia, first) = setup(&f, &repository);
        stopped_at(&f, &p, &mia, &first, &f.changes.build_gate).await;
        let before = asked(&f);
        let edits: [(&str, Edit); 10] = [
            ("name", |c| c.name.push('x')),
            ("parent", |c| c.parent = lore_id()),
            ("start", |c| c.start = rev('a')),
            ("target", |c| c.target_branch = lore_id()),
            ("title", |c| c.title.push('x')),
            ("description", |c| c.description.push('x')),
            ("message", |c| c.message.push('x')),
            ("path", |c| c.files[0].path.push('x')),
            ("content", |c| c.files[0].content = Some("b2xkCg==".to_string())),
            ("action", |c| c.files[0].action = ChangeAction::Add),
        ];
        for (what, edit) in edits {
            let mut other = first.clone();
            edit(&mut other);
            let answer = propose(&f, &mia, &other).await.unwrap();
            assert_eq!(told(&answer), (CHANGE_REFUSED, REFUSED_OTHER_CHANGE, true), "{what}");
        }
        let ola = reader(&f, &repository, "Ola#0004");
        let answer = propose(&f, &ola, &first).await.unwrap();
        assert_eq!(
            told(&answer),
            (CHANGE_REFUSED, REFUSED_OTHER_CHANGE, true),
            "somebody else"
        );
        assert_eq!(asked(&f), before, "nothing was asked of lorehub");

        assert_eq!(propose(&f, &mia, &first).await.unwrap().state, CHANGE_OPENED);
        let other = ProposedChange {
            title: "Another".to_string(),
            ..first.clone()
        };
        let answer = propose(&f, &mia, &other).await.unwrap();
        assert_eq!(
            told(&answer),
            (CHANGE_REFUSED, REFUSED_OTHER_CHANGE, true),
            "once it is opened too"
        );
        assert_eq!(rows_in(&p, &repository).await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_repeat_finishes_what_a_stopped_process_left_at_any_point() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PROPOSALS.lock().await;
        let (mia, _) = setup(&f, &repository);
        let changes = &f.changes;
        // Whether a revision was kept, and the creations, builds and pushes of both calls.
        for (at, kept, want, what) in [
            (&changes.build_gate, false, (1, 2, 1), "before the build"),
            (&changes.create_gate, false, (2, 2, 1), "after the build"),
            (&changes.created_gate, false, (2, 2, 1), "after the branch"),
            (&changes.push_gate, true, (1, 1, 2), "before the push"),
            (&changes.landed_gate, true, (1, 1, 2), "after the push"),
        ] {
            let mine = change(&repository);
            let (before, requests_before) = (asked(&f), rows_in(&p, &repository).await);
            stopped_at(&f, &p, &mia, &mine, at).await;
            let (state, _, revision) = row(&p, &mine).await.unwrap();
            assert_eq!((state.as_str(), !revision.is_empty()), ("open", kept), "{what}");
            assert_eq!(rows_in(&p, &repository).await, requests_before, "{what}");

            assert_eq!(propose(&f, &mia, &mine).await.unwrap().state, CHANGE_OPENED, "{what}");
            assert_eq!(rows_in(&p, &repository).await, requests_before + 1, "{what}");
            let after = asked(&f);
            let spent = (after.0 - before.0, after.1 - before.1, after.2 - before.2);
            assert_eq!(spent, want, "{what}");
            if kept {
                let pushes = f.changes.pushes.lock().unwrap();
                assert!(
                    pushes[before.2..].iter().all(|push| push.revision == revision),
                    "{what}"
                );
            }
        }
    })
    .await;
}

#[tokio::test]
async fn the_worker_opens_what_landed_once_and_drops_what_never_got_a_push() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PROPOSALS.lock().await;
        let (mia, unsent) = setup(&f, &repository);
        stopped_at(&f, &p, &mia, &unsent, &f.changes.build_gate).await;
        assert!(worker(&f, &repository).await.is_empty());
        assert!(row(&p, &unsent).await.is_some(), "the person may still send it again");
        make_due(&p, &unsent).await;
        worker(&f, &repository).await;
        assert_eq!(row(&p, &unsent).await, None);

        let lost = change(&repository);
        stopped_at(&f, &p, &mia, &lost, &f.changes.push_gate).await;
        make_due(&p, &lost).await;
        assert_eq!(worker(&f, &repository).await, [Outcome::Waiting], "it may still land");
        wait_out(&p, &lost).await;
        assert_eq!(worker(&f, &repository).await, [Outcome::Dropped]);
        assert_eq!(row(&p, &lost).await, None);
        assert_eq!(rows_in(&p, &repository).await, 0);
        assert_eq!(
            propose(&f, &mia, &lost).await.unwrap().state,
            CHANGE_OPENED,
            "sent once more"
        );

        let landed = change(&repository);
        stopped_at(&f, &p, &mia, &landed, &f.changes.landed_gate).await;
        make_due(&p, &landed).await;
        assert_eq!(worker(&f, &repository).await, [Outcome::Opened]);
        assert!(worker(&f, &repository).await.is_empty());
        let mine = requests(&f, &repository).await.remove(1);
        assert_eq!((&mine.source_branch, &mine.title), (&landed.branch, &landed.title));
        assert_eq!((&mine.author_id, &mine.target_branch), (&mia, &landed.target_branch));
        assert_eq!(propose(&f, &mia, &landed).await.unwrap().merge_request_id, mine.id);
        assert_eq!(rows_in(&p, &repository).await, 2);
    })
    .await;
}

#[tokio::test]
async fn a_change_sent_twice_at_once_is_made_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PROPOSALS.lock().await;
        let (mia, mine) = setup(&f, &repository);
        let building = gate();
        *f.changes.build_gate.lock().unwrap() = Some(building.clone());
        let first = spawn(&f, &mia, &mine);
        entered(&building).await;
        assert_eq!(propose(&f, &mia, &mine).await.unwrap().state, CHANGE_RUNNING);
        building.1.notify_one();
        assert_eq!(first.await.unwrap().unwrap().state, CHANGE_OPENED);
        assert_eq!(asked(&f), (1, 1, 1));

        // A call that lost its hold while lorehub built has nothing to push any more.
        let mine = change(&repository);
        let building = gate();
        *f.changes.build_gate.lock().unwrap() = Some(building.clone());
        let slow = spawn(&f, &mia, &mine);
        entered(&building).await;
        let_go(&p, &mine).await;
        let quick = propose(&f, &mia, &mine).await.unwrap();
        assert_eq!(quick.state, CHANGE_OPENED);
        building.1.notify_one();
        assert_eq!(slow.await.unwrap().unwrap(), quick);
        assert_eq!(asked(&f), (2, 3, 2), "its revision was not pushed");
        assert_eq!(rows_in(&p, &repository).await, 2);

        // Nor may it replace the revision the other call is pushing.
        let mine = change(&repository);
        let building = gate();
        *f.changes.build_gate.lock().unwrap() = Some(building.clone());
        let slow = spawn(&f, &mia, &mine);
        entered(&building).await;
        let_go(&p, &mine).await;
        let pushing = gate();
        *f.changes.push_gate.lock().unwrap() = Some(pushing.clone());
        let quick = spawn(&f, &mia, &mine);
        entered(&pushing).await;
        building.1.notify_one();
        assert_eq!(slow.await.unwrap().unwrap().state, CHANGE_RUNNING);
        assert_eq!(asked(&f), (4, 5, 3), "its revision was not pushed");
        pushing.1.notify_one();
        assert_eq!(quick.await.unwrap().unwrap().state, CHANGE_OPENED);
    })
    .await;
}

/// The worker has read that the change landed when the person's repeat opens the request and they close it.
#[tokio::test]
async fn a_request_somebody_else_opened_and_closed_is_not_opened_again() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PROPOSALS.lock().await;
        let (mia, mine) = setup(&f, &repository);
        stopped_at(&f, &p, &mia, &mine, &f.changes.landed_gate).await;
        make_due(&p, &mine).await;
        let reading = gate();
        *f.lore.head_gate.lock().unwrap() = Some(reading.clone());
        let late = {
            let (f, repository) = (f.clone(), repository.clone());
            tokio::spawn(async move { worker(&f, &repository).await })
        };
        entered(&reading).await;
        let answer = propose(&f, &mia, &mine).await.unwrap();
        assert_eq!(answer.state, CHANGE_OPENED);
        let closing = f.svc.close(Identity::user(&mia), answer.merge_request_id.clone());
        closing.await.unwrap();
        reading.1.notify_one();
        assert_eq!(late.await.unwrap(), [Outcome::Opened]);
        assert_eq!(rows_in(&p, &repository).await, 1);
        assert_eq!(opened_events(&p, &repository).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn the_automatic_draft_stays_away_from_a_branch_that_opens_its_own_request() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let (_auto, _serial) = (AUTO_PASSES.lock().await, PROPOSALS.lock().await);
        let (mia, late) = setup(&f, &repository);
        let default = lore_id();
        f.lore
            .defaults
            .lock()
            .unwrap()
            .insert(repository.clone(), default.clone());
        let auto_due = || async {
            sqlx::query("UPDATE review.auto_opens SET not_before = now() WHERE repository = $1")
                .bind(&repository)
                .execute(&p)
                .await
                .unwrap();
        };

        // The event of the push comes while the change is open, before the worker saw the push.
        stopped_at(&f, &p, &mia, &late, &f.changes.landed_gate).await;
        created(&f, &p, &repository, &late.branch, Some(&mia)).await;
        assert_eq!(auto_pass(&f, &repository).await, [AutoOutcome::Waiting]);
        assert_eq!(rows_in(&p, &repository).await, 0);
        make_due(&p, &late).await;
        assert_eq!(worker(&f, &repository).await, [Outcome::Opened]);
        auto_due().await;
        assert_eq!(auto_pass(&f, &repository).await, [AutoOutcome::Skipped]);

        // The event is queued before the change is sent, and once more after its request is open.
        let early = change(&repository);
        created(&f, &p, &repository, &early.branch, Some(&mia)).await;
        assert_eq!(propose(&f, &mia, &early).await.unwrap().state, CHANGE_OPENED);
        assert_eq!(auto_pass(&f, &repository).await, [AutoOutcome::Skipped]);
        created(&f, &p, &repository, &early.branch, Some(&mia)).await;
        assert!(auto_pass(&f, &repository).await.is_empty());

        let targets: Vec<String> = requests(&f, &repository)
            .await
            .into_iter()
            .map(|mr| mr.target_branch)
            .collect();
        assert_eq!(
            targets,
            [late.target_branch, early.target_branch],
            "none into the default branch"
        );

        // The change's own target is gone: what was pushed still gets a request.
        let orphan = change(&repository);
        stopped_at(&f, &p, &mia, &orphan, &f.changes.landed_gate).await;
        created(&f, &p, &repository, &orphan.branch, Some(&mia)).await;
        f.lore.unknown.lock().unwrap().push(orphan.target_branch.clone());
        let answer = propose(&f, &mia, &orphan).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_REFUSED, TARGET_GONE, true));
        assert_eq!(auto_pass(&f, &repository).await, [AutoOutcome::Opened]);
        let draft = requests(&f, &repository).await.remove(2);
        assert_eq!((&draft.source_branch, &draft.target_branch), (&orphan.branch, &default));
    })
    .await;
}

#[tokio::test]
async fn a_change_that_cannot_be_settled_ends_in_time_for_the_draft() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let (_auto, _serial) = (AUTO_PASSES.lock().await, PROPOSALS.lock().await);
        let (mia, mine) = setup(&f, &repository);
        let default = lore_id();
        f.lore.defaults.lock().unwrap().insert(repository.clone(), default);
        stopped_at(&f, &p, &mia, &mine, &f.changes.landed_gate).await;
        created(&f, &p, &repository, &mine.branch, Some(&mia)).await;
        // Somebody pushed on top, and the history between is never read to its end.
        f.lore.heads.lock().unwrap().insert(mine.branch.clone(), rev('e'));
        *f.lore.truncated.lock().unwrap() = true;

        wait_out(&p, &mine).await;
        assert_eq!(worker(&f, &repository).await, [Outcome::Retry]);
        let six_days = "UPDATE review.branch_changes SET created_at = now() - interval '6 days 1 minute', \
             start_by = now(), not_before = now() WHERE branch = $1";
        set(&p, &mine, six_days).await;
        assert_eq!(worker(&f, &repository).await, [Outcome::Retry], "a push may still land");
        assert_eq!(auto_pass(&f, &repository).await, [AutoOutcome::Waiting]);

        wait_out(&p, &mine).await;
        assert_eq!(worker(&f, &repository).await, [Outcome::Refused]);
        let answer = propose(&f, &mia, &mine).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_REFUSED, UNSETTLED, true));
        let sql = "UPDATE review.auto_opens SET not_before = now(), created_at = now() - interval '6 days 1 minute' \
             WHERE repository = $1";
        sqlx::query(sql).bind(&repository).execute(&p).await.unwrap();
        assert_eq!(auto_pass(&f, &repository).await, [AutoOutcome::Opened]);
        assert_eq!(requests(&f, &repository).await[0].source_branch, mine.branch);
    })
    .await;
}

#[tokio::test]
async fn a_push_on_top_does_not_hide_the_change_and_one_instead_of_it_ends_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PROPOSALS.lock().await;
        let (mia, below) = setup(&f, &repository);
        let push_on = |branch: &str, top: &str, below: Vec<String>| {
            f.lore.histories.lock().unwrap().insert(top.to_string(), below);
            f.lore.heads.lock().unwrap().insert(branch.to_string(), top.to_string());
        };
        stopped_at(&f, &p, &mia, &below, &f.changes.landed_gate).await;
        let (_, _, revision) = row(&p, &below).await.unwrap();
        push_on(&below.branch, &rev('b'), vec![revision]);
        assert_eq!(propose(&f, &mia, &below).await.unwrap().state, CHANGE_OPENED);
        assert_eq!(requests(&f, &repository).await[0].source_head, rev('b'));

        let instead = change(&repository);
        stopped_at(&f, &p, &mia, &instead, &f.changes.push_gate).await;
        push_on(&instead.branch, &rev('c'), vec![instead.start.clone()]);
        *f.lore.truncated.lock().unwrap() = true;
        assert_eq!(
            propose(&f, &mia, &instead).await.unwrap().state,
            CHANGE_RUNNING,
            "a history that was not read to its end proves nothing"
        );
        *f.lore.truncated.lock().unwrap() = false;
        for _ in 0..2 {
            let answer = propose(&f, &mia, &instead).await.unwrap();
            assert_eq!(told(&answer), (CHANGE_REFUSED, HEAD_MOVED, true));
        }
        let (state, reason, _) = row(&p, &instead).await.unwrap();
        assert_eq!((state.as_str(), reason.as_str()), ("refused", HEAD_MOVED));

        let seen = change(&repository);
        stopped_at(&f, &p, &mia, &seen, &f.changes.push_gate).await;
        push_on(&seen.branch, &rev('d'), vec![seen.start.clone()]);
        make_due(&p, &seen).await;
        assert_eq!(
            worker(&f, &repository).await,
            [Outcome::Refused],
            "the worker finds it too"
        );
        assert_eq!(rows_in(&p, &repository).await, 1);
    })
    .await;
}

#[tokio::test]
async fn an_unclear_push_stays_open_and_is_pushed_again_with_the_same_revision() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PROPOSALS.lock().await;
        let (mia, lost) = setup(&f, &repository);
        *f.changes.lose_answer.lock().unwrap() = true;
        assert_eq!(
            propose(&f, &mia, &lost).await.unwrap().state,
            CHANGE_OPENED,
            "the branch tells"
        );
        *f.changes.lose_answer.lock().unwrap() = false;

        let mine = change(&repository);
        let before = asked(&f);
        let script = |answer| *f.changes.refuse_push.lock().unwrap() = answer;
        script(Some(|| Ok(PushOutcome::Unanswered)));
        assert_eq!(propose(&f, &mia, &mine).await.unwrap().state, CHANGE_RUNNING);
        // Refused, though the copy that was not answered may still land.
        script(Some(|| Ok(PushOutcome::NotSent(PushRefusal::NotAllowed))));
        let answer = propose(&f, &mia, &mine).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_REFUSED, "not_allowed", false));
        script(Some(|| Ok(PushOutcome::Refused(PushRefusal::NotAllowed))));
        let answer = propose(&f, &mia, &mine).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_REFUSED, "not_allowed", false));
        assert_eq!(row(&p, &mine).await.unwrap().0, "open");
        script(None);
        assert_eq!(propose(&f, &mia, &mine).await.unwrap().state, CHANGE_OPENED);
        let after = asked(&f);
        assert_eq!(
            (after.1 - before.1, after.2 - before.2),
            (1, 4),
            "one revision, pushed four times"
        );

        let locked = change(&repository);
        script(Some(|| {
            let lock = MergeLock {
                branch: String::new(),
                path: "docs/a.txt".to_string(),
                owner_id: "somebody".to_string(),
            };
            Ok(PushOutcome::NotSent(PushRefusal::Locked {
                locks: vec![lock],
                total: 1,
            }))
        }));
        let answer = propose(&f, &mia, &locked).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_REFUSED, REFUSED_LOCKED, false));
        let refusal = answer.refusal.unwrap();
        assert_eq!((refusal.locks[0].path.as_str(), refusal.locks_total), ("docs/a.txt", 1));
        script(Some(|| Ok(PushOutcome::NotSent(PushRefusal::NotAllowed))));
        wait_out(&p, &locked).await;
        let answer = propose(&f, &mia, &locked).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_REFUSED, "not_allowed", true), "no copy is left");
    })
    .await;
}

#[tokio::test]
async fn a_lasting_refusal_ends_the_change_and_another_lets_it_be_sent_again() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PROPOSALS.lock().await;
        let (mia, taken) = setup(&f, &repository);
        let refuse_create = |refusal| *f.changes.refuse_create.lock().unwrap() = refusal;
        let refuse_build = |refusal| *f.changes.refuse_build.lock().unwrap() = refusal;

        refuse_create(Some(CreateRefusal::NameTaken));
        let answer = propose(&f, &mia, &taken).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_REFUSED, REFUSED_NAME_TAKEN, true));
        refuse_create(None);
        assert_eq!(propose(&f, &mia, &taken).await.unwrap(), answer, "it stays refused");
        assert_eq!(asked(&f), (1, 1, 0));

        let expired = change(&repository);
        refuse_create(Some(CreateRefusal::TokenRefused));
        let answer = propose(&f, &mia, &expired).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_REFUSED, "token_refused", false));
        refuse_create(None);
        refuse_build(Some(ChangeRefusal::Busy));
        let answer = propose(&f, &mia, &expired).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_REFUSED, "busy", false));
        refuse_build(None);
        assert_eq!(propose(&f, &mia, &expired).await.unwrap().state, CHANGE_OPENED);

        let files = change(&repository);
        let creates = asked(&f).0;
        refuse_build(Some(ChangeRefusal::Files {
            files: vec![lorehubapi::RefusedFile {
                path: "docs/A.txt".to_string(),
                reason: FileRefusal::OtherCase,
                at: Some("docs/a.txt".to_string()),
            }],
        }));
        let answer = propose(&f, &mia, &files).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_REFUSED, REFUSED_FILES, true));
        let file = &answer.refusal.as_ref().unwrap().files[0];
        assert_eq!(
            (file.path.as_str(), file.reason.as_str(), file.at.as_str()),
            ("docs/A.txt", "other_case", "docs/a.txt")
        );
        refuse_build(None);
        let again = propose(&f, &mia, &files).await.unwrap();
        assert_eq!(told(&again), (CHANGE_REFUSED, REFUSED_FILES, true));
        assert_eq!(asked(&f).0, creates, "no branch was asked for");
        assert_eq!(rows_in(&p, &repository).await, 1);
        let corrected = ProposedChange {
            branch: lore_id(),
            ..files.clone()
        };
        let answer = propose(&f, &mia, &corrected).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_OPENED, "", false), "under the same name");
        assert_eq!(rows_in(&p, &repository).await, 2);
    })
    .await;
}

#[tokio::test]
async fn a_branch_nobody_answers_for_is_given_up_in_the_end() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PROPOSALS.lock().await;
        let (mia, mine) = setup(&f, &repository);
        *f.changes.no_create_answer.lock().unwrap() = true;
        for _ in 0..2 {
            assert_eq!(propose(&f, &mia, &mine).await.unwrap().state, CHANGE_RUNNING);
        }
        assert_eq!(asked(&f), (2, 2, 0));
        let sql = "UPDATE review.branch_changes SET created_at = now() - interval '11 minutes' WHERE branch = $1";
        set(&p, &mine, sql).await;
        let answer = propose(&f, &mia, &mine).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_REFUSED, NO_ANSWER, true));
        assert_eq!(row(&p, &mine).await.unwrap().0, "refused");
    })
    .await;
}

/// The clock is paused only while the call hangs in the push, so the limit is reached at once.
#[tokio::test]
async fn a_call_answers_running_at_its_limit_and_the_change_goes_on() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PROPOSALS.lock().await;
        let (mia, mine) = setup(&f, &repository);
        let pushing = gate();
        *f.changes.push_gate.lock().unwrap() = Some(pushing.clone());
        let call = spawn(&f, &mia, &mine);
        entered(&pushing).await;
        let started = tokio::time::Instant::now();
        tokio::time::pause();
        assert_eq!(call.await.unwrap().unwrap().state, CHANGE_RUNNING);
        tokio::time::resume();
        assert!(started.elapsed() < Duration::from_secs(28), "under the gateway's 30 s");
        pushing.1.notify_one();
        for _ in 0..1500 {
            if rows_in(&p, &repository).await == 1 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the request was never opened");
    })
    .await;
}

#[tokio::test]
async fn who_may_not_change_files_and_what_is_no_change() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let (mia, mine) = setup(&f, &repository);
        let stranger = user();
        assert_err(
            propose(&f, &stranger, &mine).await,
            Status::NotFound,
            NO_REPOSITORY,
            "no reader",
        );
        f.authz.grant_read(&stranger, &repository);
        assert_err(
            propose(&f, &stranger, &mine).await,
            Status::Forbidden,
            NOT_WRITER,
            "a reader",
        );
        f.agents.insert(&mia, &stranger);
        assert_err(
            propose(&f, &mia, &mine).await,
            Status::Forbidden,
            AGENT_MAY_NOT_CHANGE,
            "an agent",
        );
        f.agents.parents.lock().unwrap().clear();
        *f.agents.down.lock().unwrap() = true;
        assert_err(
            propose(&f, &mia, &mine).await,
            Status::Unavailable,
            "",
            "accounts is away",
        );
        *f.agents.down.lock().unwrap() = false;
        f.lore.unknown.lock().unwrap().push(mine.target_branch.clone());
        assert_err(propose(&f, &mia, &mine).await, Status::NotFound, "", "no such target");
        f.lore.unknown.lock().unwrap().clear();

        let edits: [(&str, Edit); 7] = [
            ("into itself", |c| c.target_branch = c.branch.clone()),
            ("from itself", |c| c.parent = c.branch.clone()),
            ("a blank message", |c| c.message = " \r\n ".to_string()),
            ("no files", |c| c.files.clear()),
            ("content for a deleted file", |c| {
                c.files[1].content = Some(CONTENT.to_string())
            }),
            ("no content", |c| c.files[0].content = None),
            ("no base64", |c| c.files[0].content = Some("~".to_string())),
        ];
        for (what, edit) in edits {
            let mut bad = mine.clone();
            edit(&mut bad);
            assert_err(propose(&f, &mia, &bad).await, Status::Invalid, "", what);
        }
        let mut large = mine.clone();
        large.files[0].content = Some("AAAA".repeat(MAX_CHANGED_BYTES / 3 + 1));
        let answer = propose(&f, &mia, &large).await.unwrap();
        assert_eq!(told(&answer), (CHANGE_REFUSED, TOO_LARGE, true));
        assert_eq!(asked(&f), (0, 0, 0));
        assert_eq!(row(&p, &mine).await, None, "nothing was kept");
    })
    .await;
}

#[tokio::test]
async fn a_deleted_repository_or_person_leaves_no_change_behind() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, other) = (lore_id(), lore_id());
    let p = pool.clone();
    let (mia, gone) = setup(&f, &repository);
    let (ola, theirs) = setup(&f, &other);
    let (repositories, users) = (vec![repository.clone(), other.clone()], vec![ola.clone()]);
    with_purge_cleanup(&pool, repositories, users, async move {
        let _purges = PURGES.lock().await;
        let _serial = PROPOSALS.lock().await;
        for (who, change) in [(&mia, &gone), (&ola, &theirs)] {
            stopped_at(&f, &p, who, change, &f.changes.landed_gate).await;
            make_due(&p, change).await;
        }
        repository_changed(&f, &p, &repository, lorehubevents::CHANGE_UNREGISTERED).await;
        user_deleted(&f, &p, &ola).await;
        assert!(
            worker(&f, &repository).await.is_empty(),
            "nothing is opened in a deleted repository"
        );
        make_due(&p, &theirs).await;
        assert_eq!(worker(&f, &other).await, [Outcome::Retry], "nor for a deleted person");
        assert!(propose(&f, &mia, &gone).await.is_err());
        sweep(&f, &p, MRS_PER_FIRE).await;
        assert_eq!((row(&p, &gone).await, row(&p, &theirs).await), (None, None));
        assert_eq!(rows_in(&p, &repository).await + rows_in(&p, &other).await, 0);
    })
    .await;
}
