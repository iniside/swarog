//! Deleted source branches: the `lorehub.branch_deleted`, `branch_created` and `branch_pushed` deliveries, and
//! source-check passes over the fake lorehub, one test at a time (`PASSES`).

use bus::{AnyTx, Delivery};
use reviewapi::{
    RepositoryRules, STATE_CLOSED, TIMELINE_PUSHED, TIMELINE_REOPENED, TIMELINE_SOURCE_DELETED,
    TIMELINE_SOURCE_RESTORED,
};
use tokio::sync::watch;

use super::merge_checks::{open_request, pass, push_by, PASSES};
use super::purge::{fired, repository_changed};
use super::*;
use crate::auto_open::on_branch_created;
use crate::checks::SOURCE_DELETED;
use crate::merge_checks::ROWS_PER_PASS;
use crate::source_checks::{on_branch_deleted, run_pass, Outcome};

const SOURCE_KINDS: [&str; 3] = [TIMELINE_SOURCE_DELETED, TIMELINE_SOURCE_RESTORED, TIMELINE_PUSHED];

pub(super) async fn deleted(f: &Fixture, pool: &PgPool, repository: &str, branch: &str) {
    let mut tx = pool.begin().await.unwrap();
    let event = lorehubevents::BranchDeleted {
        repository: repository.to_string(),
        branch: branch.to_string(),
        branch_name: format!("branch-{branch}"),
        last_head: head_of(branch),
    };
    let delivery = Delivery {
        event_id: "review-test",
        tx: AnyTx::new(&mut *tx),
    };
    on_branch_deleted(f.svc.clone(), delivery, event).await.unwrap();
    tx.commit().await.unwrap();
}

/// A sighting without a pusher: only the source check is queued.
pub(super) async fn created(f: &Fixture, pool: &PgPool, repository: &str, branch: &str, head: &str) {
    let mut tx = pool.begin().await.unwrap();
    let event = lorehubevents::BranchCreated {
        repository: repository.to_string(),
        branch: branch.to_string(),
        branch_name: format!("branch-{branch}"),
        head: head.to_string(),
        pushed_by: None,
        seeded: false,
        revisions: Vec::new(),
        revisions_truncated: false,
        on_default_branch: false,
    };
    let delivery = Delivery {
        event_id: "review-test",
        tx: AnyTx::new(&mut *tx),
    };
    on_branch_created(f.svc.clone(), delivery, event).await.unwrap();
    tx.commit().await.unwrap();
}

/// The outcomes for `repository`'s source checks of passes run until one ends under `ROWS_PER_PASS`.
pub(super) async fn source_pass(f: &Fixture, repository: &str) -> Vec<Outcome> {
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

/// `(kind, actor id, detail)` of the stored timeline rows of `id` with one of `kinds`, oldest first.
pub(super) async fn rows(pool: &PgPool, id: &str, kinds: &[&str]) -> Vec<(String, Option<String>, String)> {
    sqlx::query_as(
        "SELECT kind, actor_id, detail FROM review.timeline_events \
         WHERE merge_request_id = $1::uuid AND kind = ANY($2) ORDER BY created_at, id",
    )
    .bind(id)
    .bind(kinds)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn row(kind: &str, detail: &str) -> (String, Option<String>, String) {
    (kind.to_string(), None, detail.to_string())
}

pub(super) async fn stored(f: &Fixture, id: &str) -> MergeRequest {
    f.svc.store.merge_request(id).await.unwrap().unwrap()
}

/// Whether `id` shows its source deleted, and under which name.
pub(super) async fn shown(f: &Fixture, id: &str) -> (bool, String) {
    let merge_request = stored(f, id).await;
    (
        !merge_request.source_deleted_at.is_empty(),
        merge_request.source_branch_name,
    )
}

/// An open merge request whose creation left no check due.
async fn settled_request(f: &Fixture, repository: &str, source: &str, target: &str) -> MergeRequest {
    let mr = open_request(f, repository, source, target).await;
    assert_eq!(
        source_pass(f, repository).await,
        vec![Outcome::Exists { restored: false }],
        "create queues a check of its source"
    );
    mr
}

fn archive(f: &Fixture, branch: &str) {
    f.lore.archived.lock().unwrap().push(branch.to_string());
}

pub(super) fn unarchive(f: &Fixture, branch: &str) {
    f.lore.archived.lock().unwrap().retain(|b| b != branch);
}

#[tokio::test]
async fn a_deleted_source_marks_blocks_and_notes_the_open_request_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = settled_request(&f, &repository, &source, &target).await;
        assert_eq!(shown(&f, &mr.id).await, (false, String::new()));

        archive(&f, &source);
        deleted(&f, &p, &repository, &source).await;
        assert!(!shown(&f, &mr.id).await.0, "the event alone marks nothing");
        assert_eq!(source_pass(&f, &repository).await, vec![Outcome::Deleted]);
        assert_eq!(shown(&f, &mr.id).await, (true, format!("branch-{source}")));
        // The event delivered twice.
        deleted(&f, &p, &repository, &source).await;
        assert_eq!(source_pass(&f, &repository).await, vec![Outcome::Deleted]);
        assert_eq!(
            rows(&p, &mr.id, &SOURCE_KINDS).await,
            vec![row(TIMELINE_SOURCE_DELETED, "")]
        );

        let author = Identity::user(&mr.author_id);
        let view = f
            .svc
            .get(author.clone(), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(view.merge_request.state, STATE_OPEN, "it is not closed");
        assert!(!view.merge_request.source_deleted_at.is_empty());
        assert_eq!(view.merge_blockers[0], "the source branch was deleted");
        let page = f
            .svc
            .list(
                author.clone(),
                repository.clone(),
                STATE_OPEN.into(),
                String::new(),
                String::new(),
                String::new(),
                0,
                false,
            )
            .await
            .unwrap();
        assert!(!page.items[0].source_deleted_at.is_empty(), "the lists show it");

        // A merge found later still counts, and a merged request has no blocker for it.
        f.lore.merged.lock().unwrap().push(head_of(&source));
        push_by(&f, &p, &repository, &target, &rev('a'), &rev('b'), None).await;
        pass(&f, &repository).await;
        let merged = f.svc.get(author, mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(merged.merge_request.state, "merged");
        assert!(!merged.merge_blockers.iter().any(|line| line.contains("deleted")));
    })
    .await;
}

#[tokio::test]
async fn a_deletion_of_a_merged_source_is_marked_without_a_row() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = settled_request(&f, &repository, &source, &target).await;
        set_state(&p, &mr.id, "merged").await;
        archive(&f, &source);
        deleted(&f, &p, &repository, &source).await;
        assert_eq!(source_pass(&f, &repository).await, vec![Outcome::Deleted]);
        assert_eq!(shown(&f, &mr.id).await, (true, format!("branch-{source}")));
        assert!(rows(&p, &mr.id, &SOURCE_KINDS).await.is_empty());

        // A branch no merge request is from queues nothing.
        deleted(&f, &p, &repository, &lore_id()).await;
        assert!(source_pass(&f, &repository).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_branch_back_before_its_deletion_is_delivered_is_not_marked() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = settled_request(&f, &repository, &source, &target).await;
        // The branch is back, and the deletion arrives after the event that says so.
        created(&f, &p, &repository, &source, &head_of(&source)).await;
        deleted(&f, &p, &repository, &source).await;
        assert_eq!(
            source_pass(&f, &repository).await,
            vec![Outcome::Exists { restored: false }]
        );
        assert_eq!(shown(&f, &mr.id).await, (false, String::new()));
        assert!(rows(&p, &mr.id, &SOURCE_KINDS).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_event_during_the_read_takes_the_check_from_the_worker() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = settled_request(&f, &repository, &source, &target).await;
        deleted(&f, &p, &repository, &source).await;
        let (entered, release) = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        *f.lore.head_gate.lock().unwrap() = Some((entered.clone(), release.clone()));
        let passing = {
            let (f, repository) = (f.clone(), repository.clone());
            tokio::spawn(async move { source_pass(&f, &repository).await })
        };
        entered.notified().await;
        // The worker holds the answer "it exists"; the branch goes now.
        archive(&f, &source);
        deleted(&f, &p, &repository, &source).await;
        release.notify_one();
        assert_eq!(passing.await.unwrap(), vec![Outcome::Lost, Outcome::Deleted]);
        assert!(shown(&f, &mr.id).await.0);
    })
    .await;
}

#[tokio::test]
async fn a_restored_branch_takes_its_head_so_old_approvals_do_not_count() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = settled_request(&f, &repository, &source, &target).await;
        let author = Identity::user(&mr.author_id);
        let reviewer = super::purge::reader(&f, &repository, "Rex#0002");
        let rules = RepositoryRules {
            review_required: true,
            approvals_required: 1,
            ..RepositoryRules::default()
        };
        f.authz
            .grant_action(&mr.author_id, Some(&repository), lorehubapi::OWNER_ACTION);
        f.svc
            .set_rules(author.clone(), repository.clone(), rules, 0)
            .await
            .unwrap();
        f.svc
            .review(
                Identity::user(&reviewer),
                mr.id.clone(),
                "approve".into(),
                String::new(),
                mr.source_head.clone(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        let blockers = || async {
            f.svc
                .get(author.clone(), mr.id.clone(), String::new(), 0)
                .await
                .unwrap()
                .merge_blockers
        };
        assert!(blockers().await.is_empty(), "{:?}", blockers().await);

        archive(&f, &source);
        deleted(&f, &p, &repository, &source).await;
        source_pass(&f, &repository).await;
        assert_eq!(blockers().await, vec!["the source branch was deleted".to_string()]);

        // It comes back at another head; lorehub sees a new branch, not a push.
        unarchive(&f, &source);
        f.lore.heads.lock().unwrap().insert(source.clone(), rev('d'));
        created(&f, &p, &repository, &source, &rev('d')).await;
        assert_eq!(
            source_pass(&f, &repository).await,
            vec![Outcome::Exists { restored: true }]
        );
        assert_eq!(shown(&f, &mr.id).await, (false, String::new()));
        assert_eq!(stored(&f, &mr.id).await.source_head, rev('d'));
        assert_eq!(
            rows(&p, &mr.id, &SOURCE_KINDS).await,
            vec![
                row(TIMELINE_SOURCE_DELETED, ""),
                row(TIMELINE_SOURCE_RESTORED, &rev('d'))
            ]
        );
        assert_eq!(blockers().await.len(), 1, "the approval was of the old head");
        assert_eq!(
            pass(&f, &repository).await.len(),
            1,
            "the new head is checked against the target"
        );
    })
    .await;
}

#[tokio::test]
async fn a_push_brings_a_branch_back_with_its_new_head() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = settled_request(&f, &repository, &source, &target).await;
        archive(&f, &source);
        deleted(&f, &p, &repository, &source).await;
        source_pass(&f, &repository).await;

        unarchive(&f, &source);
        f.lore.heads.lock().unwrap().insert(source.clone(), rev('e'));
        push_by(&f, &p, &repository, &source, &head_of(&source), &rev('e'), None).await;
        assert!(shown(&f, &mr.id).await.0, "the push alone clears nothing");
        assert_eq!(
            source_pass(&f, &repository).await,
            vec![Outcome::Exists { restored: true }]
        );
        let back = stored(&f, &mr.id).await;
        assert_eq!((back.source_deleted_at.as_str(), back.source_head), ("", rev('e')));
        assert_eq!(
            rows(&p, &mr.id, &SOURCE_KINDS).await,
            vec![
                row(TIMELINE_SOURCE_DELETED, ""),
                row(TIMELINE_PUSHED, &rev('e')),
                row(TIMELINE_SOURCE_RESTORED, &rev('e')),
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn a_new_branch_of_the_same_name_is_another_branch() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, again, target) = (lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = settled_request(&f, &repository, &source, &target).await;
        archive(&f, &source);
        deleted(&f, &p, &repository, &source).await;
        f.lore
            .names
            .lock()
            .unwrap()
            .insert(again.clone(), format!("branch-{source}"));
        created(&f, &p, &repository, &again, &head_of(&again)).await;
        assert_eq!(source_pass(&f, &repository).await, vec![Outcome::Deleted]);
        assert!(shown(&f, &mr.id).await.0);
    })
    .await;
}

#[tokio::test]
async fn a_branch_deleted_while_its_request_is_created_is_found() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let author = super::purge::reader(&f, &repository, "Ann#0001");
        f.lore.repositories.lock().unwrap().push(repository.clone());
        // Delivered before the insert, the event finds no request of the branch.
        deleted(&f, &p, &repository, &source).await;
        let mr = create_plain(&f, &author, &repository, &source, &target).await.unwrap();
        archive(&f, &source);
        assert_eq!(source_pass(&f, &repository).await, vec![Outcome::Deleted]);
        assert_eq!(
            shown(&f, &mr.id).await,
            (true, format!("branch-{source}")),
            "named by what create read"
        );
        assert_eq!(rows(&p, &mr.id, &SOURCE_KINDS).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn reopen_refuses_a_deleted_source_and_checks_it_again() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = settled_request(&f, &repository, &source, &target).await;
        let author = Identity::user(&mr.author_id);
        f.svc.close(author.clone(), mr.id.clone()).await.unwrap();
        archive(&f, &source);
        let refused = f.svc.reopen(author.clone(), mr.id.clone()).await;
        assert_err(refused, Status::Conflict, SOURCE_DELETED, "a deleted source");
        *f.lore.unavailable.lock().unwrap() = true;
        let away = f.svc.reopen(author.clone(), mr.id.clone()).await;
        assert_err(away, Status::Unavailable, "", "lorehub away");
        *f.lore.unavailable.lock().unwrap() = false;
        assert_eq!(stored(&f, &mr.id).await.state, STATE_CLOSED);
        assert!(rows(&p, &mr.id, &[TIMELINE_REOPENED]).await.is_empty());

        unarchive(&f, &source);
        f.svc.reopen(author, mr.id.clone()).await.unwrap();
        // Deleted between reopen's read and its write: the check it queued finds that.
        archive(&f, &source);
        assert_eq!(source_pass(&f, &repository).await, vec![Outcome::Deleted]);
        assert!(shown(&f, &mr.id).await.0);
    })
    .await;
}

#[tokio::test]
async fn lorehub_away_marks_nothing_and_a_branch_without_a_revision_exists() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let mr = settled_request(&f, &repository, &source, &target).await;
        deleted(&f, &p, &repository, &source).await;
        *f.lore.unavailable.lock().unwrap() = true;
        assert_eq!(source_pass(&f, &repository).await, vec![Outcome::Retry]);
        assert!(!shown(&f, &mr.id).await.0);
        *f.lore.unavailable.lock().unwrap() = false;
        f.lore.no_head.lock().unwrap().push(source.clone());
        sqlx::query("UPDATE review.source_checks SET not_before = now() WHERE repository = $1")
            .bind(&repository)
            .execute(&p)
            .await
            .unwrap();
        assert_eq!(
            source_pass(&f, &repository).await,
            vec![Outcome::Exists { restored: false }]
        );
        assert_eq!(stored(&f, &mr.id).await.source_head, mr.source_head);
    })
    .await;
}

#[tokio::test]
async fn a_repository_purge_clears_marks_and_checks() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, other, target) = (lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = PASSES.lock().await;
        let _purges = PURGES.lock().await;
        settled_request(&f, &repository, &source, &target).await;
        settled_request(&f, &repository, &other, &target).await;
        archive(&f, &source);
        deleted(&f, &p, &repository, &source).await;
        source_pass(&f, &repository).await;
        deleted(&f, &p, &repository, &source).await;
        archive(&f, &other);
        deleted(&f, &p, &repository, &other).await;

        repository_changed(&f, &p, &repository, lorehubevents::CHANGE_UNREGISTERED).await;
        assert_eq!(
            source_pass(&f, &repository).await,
            vec![Outcome::Dropped, Outcome::Dropped],
            "a check of a purged repository marks nothing"
        );
        let held = || async {
            sqlx::query_scalar::<_, i64>(
                "SELECT (SELECT count(*) FROM review.deleted_branches WHERE repository = $1) + \
                        (SELECT count(*) FROM review.source_checks WHERE repository = $1)",
            )
            .bind(&repository)
            .fetch_one(&p)
            .await
            .unwrap()
        };
        assert_eq!(held().await, 1, "only the first branch was marked");
        deleted(&f, &p, &repository, &source).await;
        assert_eq!(held().await, 1, "nor is a new one queued");
        sqlx::query("INSERT INTO review.source_checks (repository, branch, take_head) VALUES ($1, $2, true)")
            .bind(&repository)
            .bind(&source)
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

/// The one-time queueing at the deploy, on a database of its own: another test's open request must not get a
/// check.
#[tokio::test]
async fn requests_open_at_the_deploy_are_queued_once() {
    let Some(pool) = test_pool().await else { return };
    let (database, own) = super::schema::throwaway_database(&pool).await;
    let p = own.clone();
    let outcome = tokio::spawn(async move {
        let ctx = Context::with_db(p.clone());
        let module = Review::new();
        module.register(&ctx).unwrap();
        module.migrate(&ctx).await.unwrap();
        let (repository, purged) = (lore_id(), lore_id());
        // The database as the deploy finds it: requests, and no `backfills` row.
        sqlx::raw_sql("DELETE FROM review.backfills").execute(&p).await.unwrap();
        for (repository, source, target, state) in [
            (&repository, "shared", "main", "open"),
            (&repository, "shared", "next", "open"),
            (&repository, "done", "main", "merged"),
            (&repository, "shut", "main", "closed"),
            (&purged, "gone", "main", "open"),
        ] {
            sqlx::query(
                "INSERT INTO review.merge_requests (id, repository, source_branch, target_branch, source_head, \
                   base_head, title, description, author_id, author_handle, state, draft, labels) \
                 VALUES (gen_random_uuid(), $1, $2, $3, '', '', 't', '', 'u', 'u', $4, false, '{}')",
            )
            .bind(repository)
            .bind(source)
            .bind(target)
            .bind(state)
            .execute(&p)
            .await
            .unwrap();
        }
        sqlx::query("INSERT INTO review.purged_repositories (repository) VALUES ($1)")
            .bind(&purged)
            .execute(&p)
            .await
            .unwrap();
        let queued = || async {
            sqlx::query_as::<_, (String, bool)>("SELECT branch, take_head FROM review.source_checks ORDER BY branch")
                .fetch_all(&p)
                .await
                .unwrap()
        };
        module.migrate(&ctx).await.unwrap();
        assert_eq!(queued().await, vec![("shared".to_string(), true)]);
        sqlx::raw_sql("DELETE FROM review.source_checks")
            .execute(&p)
            .await
            .unwrap();
        module.migrate(&ctx).await.unwrap();
        assert!(queued().await.is_empty(), "a restart queues nothing again");
    })
    .await;
    own.close().await;
    super::schema::drop_database(&pool, &database).await;
    outcome.unwrap();
}
