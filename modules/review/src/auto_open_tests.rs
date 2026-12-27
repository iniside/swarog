//! Draft auto-open: `lorehub.branch_created` and first-push `lorehub.branch_pushed` deliveries and auto-open
//! passes over the fake lorehub. The
//! passes run one at a time (`AUTO_PASSES`): a pass claims every due row, and a row of another
//! test's repository only backs off, since each test's fake answers Unavailable for it.

use bus::{AnyTx, Delivery};
use reviewapi::STATE_CLOSED;
use tokio::sync::watch;

use super::merge_checks::{first_push_by, push_by};
use super::*;
use crate::auto_open::{on_branch_created, run_pass, Outcome};
use crate::merge_checks::ROWS_PER_PASS;

pub(super) static AUTO_PASSES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A branch created after lorehub first saw its repository.
pub(super) async fn created(f: &Fixture, pool: &PgPool, repository: &str, branch: &str, pushed_by: Option<&str>) {
    created_as(f, pool, repository, branch, pushed_by, false).await;
}

async fn created_as(f: &Fixture, pool: &PgPool, repository: &str, branch: &str, pushed_by: Option<&str>, seeded: bool) {
    let mut tx = pool.begin().await.unwrap();
    let event = lorehubevents::BranchCreated {
        repository: repository.to_string(),
        branch: branch.to_string(),
        branch_name: format!("branch-{branch}"),
        head: head_of(branch),
        pushed_by: pushed_by.map(str::to_string),
        seeded,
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

/// Every `(repository, outcome)` of passes run until one ends under `ROWS_PER_PASS`.
async fn auto_pass_all(f: &Fixture) -> Vec<(String, Outcome)> {
    let (_stop_tx, stop) = watch::channel(false);
    let mut all = Vec::new();
    loop {
        let outcomes = run_pass(&f.svc, &stop).await.unwrap();
        let full = outcomes.len() == ROWS_PER_PASS;
        all.extend(outcomes);
        if !full {
            return all;
        }
    }
}

/// The outcomes for `repository`'s rows of [`auto_pass_all`].
pub(super) async fn auto_pass(f: &Fixture, repository: &str) -> Vec<Outcome> {
    auto_pass_all(f)
        .await
        .into_iter()
        .filter(|(r, _)| r == repository)
        .map(|(_, o)| o)
        .collect()
}

/// `(source_branch, pushed_by, attempts)` of `repository`'s queued auto-opens.
async fn queued(pool: &PgPool, repository: &str) -> Vec<(String, String, i32)> {
    sqlx::query_as(
        "SELECT source_branch, pushed_by, attempts FROM review.auto_opens WHERE repository = $1 ORDER BY created_at",
    )
    .bind(repository)
    .fetch_all(pool)
    .await
    .unwrap()
}

pub(super) async fn requests(f: &Fixture, repository: &str) -> Vec<MergeRequest> {
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM review.merge_requests WHERE repository = $1 ORDER BY created_at")
            .bind(repository)
            .fetch_all(&f.svc.store.pool)
            .await
            .unwrap();
    let mut out = Vec::new();
    for id in ids {
        out.push(f.svc.store.merge_request(&id).await.unwrap().unwrap());
    }
    out
}

/// A pusher who reads `repository`, the fake lorehub answering for it with `default` as its default
/// branch.
fn setup(f: &Fixture, repository: &str, default: Option<&str>) -> String {
    let pusher = user();
    f.authz.grant_read(&pusher, repository);
    f.directory.insert(&pusher, "Pia#0007");
    f.lore.repositories.lock().unwrap().push(repository.to_string());
    if let Some(default) = default {
        f.lore
            .defaults
            .lock()
            .unwrap()
            .insert(repository.to_string(), default.to_string());
    }
    pusher
}

#[tokio::test]
async fn a_new_branch_with_a_pusher_opens_one_draft_into_the_default_branch() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, default) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = AUTO_PASSES.lock().await;
        let pusher = setup(&f, &repository, Some(&default));
        created(&f, &p, &repository, &source, Some(&pusher)).await;
        created(&f, &p, &repository, &source, Some(&pusher)).await;
        assert_eq!(
            queued(&p, &repository).await,
            vec![(source.clone(), pusher.clone(), 0)],
            "a redelivery queues once"
        );

        assert_eq!(auto_pass(&f, &repository).await, vec![Outcome::Opened]);
        assert!(queued(&p, &repository).await.is_empty(), "an opened row is gone");
        let opened = requests(&f, &repository).await;
        assert_eq!(opened.len(), 1);
        let mr = &opened[0];
        assert_eq!(mr.draft, 1, "an automatic merge request is a draft");
        assert_eq!(mr.state, STATE_OPEN);
        assert_eq!(mr.title, format!("branch-{source}"), "titled with the branch name");
        assert_eq!(mr.description, "");
        assert_eq!(mr.author_id, pusher);
        assert_eq!(mr.author_handle, "Pia#0007");
        assert_eq!(mr.source_branch, source);
        assert_eq!(mr.target_branch, default);
        assert_eq!(mr.source_head, head_of(&source));
        assert_eq!(mr.base_head, head_of(&default));
        let events = opened_events(&p, &repository).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["author_id"].as_str(), Some(pusher.as_str()));
        assert_eq!(events[0]["draft"].as_i64(), Some(1));

        created(&f, &p, &repository, &source, Some(&pusher)).await;
        assert!(
            queued(&p, &repository).await.is_empty(),
            "a branch with a merge request queues nothing"
        );
        assert!(auto_pass(&f, &repository).await.is_empty());
        assert_eq!(rows_in(&p, &repository).await, 1);
        assert_eq!(opened_events(&p, &repository).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_create_racing_an_auto_open_gets_another_number() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, other, default) = (lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = AUTO_PASSES.lock().await;
        let pusher = setup(&f, &repository, Some(&default));
        f.authz.grant_write(&pusher, &repository);
        created(&f, &p, &repository, &source, Some(&pusher)).await;
        let (outcomes, created) = tokio::join!(
            auto_pass(&f, &repository),
            create_plain(&f, &pusher, &repository, &other, &default),
        );
        assert_eq!(outcomes, vec![Outcome::Opened]);
        let created = created.unwrap();
        let mut numbers: Vec<i64> = requests(&f, &repository).await.iter().map(|mr| mr.number).collect();
        numbers.sort();
        assert!(
            numbers.len() == 2 && numbers[0] < numbers[1],
            "two distinct numbers: {numbers:?}"
        );
        assert!(
            numbers.contains(&created.number),
            "the create numbered {}",
            created.number
        );
        let mut opened: Vec<i64> = opened_events(&p, &repository)
            .await
            .iter()
            .map(|e| e["number"].as_i64().unwrap())
            .collect();
        opened.sort();
        assert_eq!(opened, numbers);
    })
    .await;
}

#[tokio::test]
async fn no_pusher_or_a_purged_repository_queues_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, purged, source, default) = (lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone(), purged.clone()], async move {
        let _purges = PURGES.lock().await;
        let pusher = setup(&f, &repository, Some(&default));
        created(&f, &p, &repository, &source, None).await;
        assert!(
            queued(&p, &repository).await.is_empty(),
            "a branch with no known pusher opens nothing"
        );

        let mut tx = p.begin().await.unwrap();
        f.svc.store.plant_purged_repository_tx(&mut tx, &purged).await.unwrap();
        tx.commit().await.unwrap();
        created(&f, &p, &purged, &source, Some(&pusher)).await;
        assert!(
            queued(&p, &purged).await.is_empty(),
            "a purged repository opens nothing"
        );

        let gone = user();
        let mut tx = p.begin().await.unwrap();
        f.svc.store.plant_purged_user_tx(&mut tx, &gone).await.unwrap();
        tx.commit().await.unwrap();
        created(&f, &p, &repository, &source, Some(&gone)).await;
        assert!(
            queued(&p, &repository).await.is_empty(),
            "a purged pusher opens nothing"
        );
    })
    .await;
}

#[tokio::test]
async fn a_seeded_creation_naming_a_pusher_and_its_next_push_open_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, default) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = AUTO_PASSES.lock().await;
        let pusher = setup(&f, &repository, Some(&default));
        created_as(&f, &p, &repository, &source, Some(&pusher), true).await;
        assert!(
            queued(&p, &repository).await.is_empty(),
            "a seeded branch may be old: it queues nothing"
        );

        push_by(
            &f,
            &p,
            &repository,
            &source,
            &head_of(&source),
            &head_of(&default),
            Some(&pusher),
        )
        .await;
        assert!(
            queued(&p, &repository).await.is_empty(),
            "a push lorehub did not mark first queues nothing"
        );
        assert!(auto_pass(&f, &repository).await.is_empty());
        assert!(requests(&f, &repository).await.is_empty());
    })
    .await;
}

/// A first push opens the draft whether or not its branch's creation was ever delivered, so the
/// two subscriptions need no order.
#[tokio::test]
async fn a_first_push_naming_a_pusher_opens_one_draft_without_a_creation_delivered() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, default) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = AUTO_PASSES.lock().await;
        let pusher = setup(&f, &repository, Some(&default));
        first_push_by(
            &f,
            &p,
            &repository,
            &source,
            &head_of(&default),
            &head_of(&source),
            Some(&pusher),
        )
        .await;
        first_push_by(
            &f,
            &p,
            &repository,
            &source,
            &head_of(&default),
            &head_of(&source),
            Some(&pusher),
        )
        .await;
        assert_eq!(
            queued(&p, &repository).await,
            vec![(source.clone(), pusher.clone(), 0)],
            "a redelivery queues once"
        );
        assert_eq!(auto_pass(&f, &repository).await, vec![Outcome::Opened]);
        let opened = requests(&f, &repository).await;
        assert_eq!(opened.len(), 1);
        assert_eq!(
            (opened[0].author_id.as_str(), opened[0].draft),
            (pusher.as_str(), 1),
            "a draft by the pusher"
        );

        created(&f, &p, &repository, &source, None).await;
        push_by(
            &f,
            &p,
            &repository,
            &source,
            &head_of(&source),
            &head_of(&default),
            Some(&pusher),
        )
        .await;
        assert!(
            queued(&p, &repository).await.is_empty(),
            "a late creation or a later push queues nothing"
        );
        assert!(auto_pass(&f, &repository).await.is_empty());
        assert_eq!(requests(&f, &repository).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_first_push_without_a_pusher_or_in_a_purged_repository_opens_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, purged, source, default) = (lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone(), purged.clone()], async move {
        let _serial = AUTO_PASSES.lock().await;
        let _purges = PURGES.lock().await;
        let pusher = setup(&f, &repository, Some(&default));
        first_push_by(
            &f,
            &p,
            &repository,
            &source,
            &head_of(&default),
            &head_of(&source),
            None,
        )
        .await;
        assert!(
            queued(&p, &repository).await.is_empty(),
            "a first push with no pusher queues nothing"
        );
        push_by(
            &f,
            &p,
            &repository,
            &source,
            &head_of(&source),
            &head_of(&default),
            Some(&pusher),
        )
        .await;
        assert!(
            queued(&p, &repository).await.is_empty(),
            "a later push is not the first"
        );

        let mut tx = p.begin().await.unwrap();
        f.svc.store.plant_purged_repository_tx(&mut tx, &purged).await.unwrap();
        tx.commit().await.unwrap();
        first_push_by(
            &f,
            &p,
            &purged,
            &source,
            &head_of(&default),
            &head_of(&source),
            Some(&pusher),
        )
        .await;
        assert!(
            queued(&p, &purged).await.is_empty(),
            "a purged repository queues nothing"
        );
        assert!(auto_pass(&f, &repository).await.is_empty());
        assert!(requests(&f, &repository).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn the_default_branch_itself_or_no_default_branch_opens_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, bare, default, source) = (lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone(), bare.clone()], async move {
        let _serial = AUTO_PASSES.lock().await;
        let pusher = setup(&f, &repository, Some(&default));
        f.lore.repositories.lock().unwrap().push(bare.clone());
        f.authz.grant_read(&pusher, &bare);
        created(&f, &p, &repository, &default, Some(&pusher)).await;
        created(&f, &p, &bare, &source, Some(&pusher)).await;
        assert_eq!(queued(&p, &repository).await.len(), 1);
        assert_eq!(queued(&p, &bare).await.len(), 1);

        let outcomes = auto_pass_all(&f).await;
        let of = |repo: &String| {
            outcomes
                .iter()
                .filter(|(r, _)| r == repo)
                .map(|(_, o)| o)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            of(&repository),
            vec![&Outcome::Skipped],
            "the default branch is no source"
        );
        assert_eq!(of(&bare), vec![&Outcome::Skipped], "no default branch, no target");
        for repo in [&repository, &bare] {
            assert!(queued(&p, repo).await.is_empty());
            assert_eq!(rows_in(&p, repo).await, 0);
            assert!(opened_events(&p, repo).await.is_empty());
        }
    })
    .await;
}

#[tokio::test]
async fn a_branch_that_had_a_merge_request_opens_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, default) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = AUTO_PASSES.lock().await;
        let pusher = setup(&f, &repository, Some(&default));
        f.authz.grant_write(&pusher, &repository);
        created(&f, &p, &repository, &source, Some(&pusher)).await;
        assert_eq!(queued(&p, &repository).await.len(), 1);
        let mr = create_plain(&f, &pusher, &repository, &source, &default).await.unwrap();
        f.svc.close(Identity::user(&pusher), mr.id.clone()).await.unwrap();

        assert_eq!(
            auto_pass(&f, &repository).await,
            vec![Outcome::Skipped],
            "the worker re-checks under the lock"
        );
        assert!(queued(&p, &repository).await.is_empty());
        let all = requests(&f, &repository).await;
        assert_eq!(
            all.len(),
            1,
            "a closed merge request is never followed by an automatic one"
        );
        assert_eq!(all[0].state, STATE_CLOSED);

        created(&f, &p, &repository, &source, Some(&pusher)).await;
        assert!(queued(&p, &repository).await.is_empty(), "the delivery skips it too");
    })
    .await;
}

#[tokio::test]
async fn a_deleted_branch_or_a_pusher_without_read_opens_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, deleted, unread, default) = (lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = AUTO_PASSES.lock().await;
        let pusher = setup(&f, &repository, Some(&default));
        let stranger = user();
        f.directory.insert(&stranger, "Sam#0002");
        f.lore.unknown.lock().unwrap().push(deleted.clone());
        created(&f, &p, &repository, &deleted, Some(&pusher)).await;
        created(&f, &p, &repository, &unread, Some(&stranger)).await;
        assert_eq!(queued(&p, &repository).await.len(), 2);

        assert_eq!(
            auto_pass(&f, &repository).await,
            vec![Outcome::Skipped, Outcome::Skipped]
        );
        assert!(queued(&p, &repository).await.is_empty());
        assert_eq!(rows_in(&p, &repository).await, 0);
        assert!(opened_events(&p, &repository).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_lore_outage_backs_off_and_a_later_pass_opens() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, default) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = AUTO_PASSES.lock().await;
        let pusher = setup(&f, &repository, Some(&default));
        created(&f, &p, &repository, &source, Some(&pusher)).await;
        *f.lore.unavailable.lock().unwrap() = true;
        assert_eq!(auto_pass(&f, &repository).await, vec![Outcome::Retry]);
        assert_eq!(queued(&p, &repository).await, vec![(source.clone(), pusher.clone(), 1)]);
        assert!(
            auto_pass(&f, &repository).await.is_empty(),
            "a backed-off row is not due"
        );

        *f.lore.unavailable.lock().unwrap() = false;
        sqlx::query("UPDATE review.auto_opens SET not_before = now() WHERE repository = $1")
            .bind(&repository)
            .execute(&p)
            .await
            .unwrap();
        assert_eq!(auto_pass(&f, &repository).await, vec![Outcome::Opened]);
        assert_eq!(rows_in(&p, &repository).await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_repository_unregistered_after_queueing_opens_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, default) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = AUTO_PASSES.lock().await;
        let _purges = PURGES.lock().await;
        let pusher = setup(&f, &repository, Some(&default));
        created(&f, &p, &repository, &source, Some(&pusher)).await;
        assert_eq!(queued(&p, &repository).await.len(), 1);
        let mut tx = p.begin().await.unwrap();
        f.svc
            .store
            .plant_purged_repository_tx(&mut tx, &repository)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        assert_eq!(
            auto_pass(&f, &repository).await,
            vec![Outcome::Skipped],
            "a tombstoned repository is no retry"
        );
        assert!(queued(&p, &repository).await.is_empty());
        assert_eq!(rows_in(&p, &repository).await, 0);
        assert!(opened_events(&p, &repository).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_branch_name_create_would_refuse_as_a_title_opens_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, default) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = AUTO_PASSES.lock().await;
        let pusher = setup(&f, &repository, Some(&default));
        f.lore
            .names
            .lock()
            .unwrap()
            .insert(source.clone(), "feature\0x".to_string());
        created(&f, &p, &repository, &source, Some(&pusher)).await;

        assert_eq!(
            auto_pass(&f, &repository).await,
            vec![Outcome::Skipped],
            "a NUL in the name is no retry"
        );
        assert!(queued(&p, &repository).await.is_empty());
        assert_eq!(rows_in(&p, &repository).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_row_queued_over_7_days_ago_is_dropped_unrun() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, stale, fresh, default) = (lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let _serial = AUTO_PASSES.lock().await;
        let pusher = setup(&f, &repository, Some(&default));
        created(&f, &p, &repository, &stale, Some(&pusher)).await;
        created(&f, &p, &repository, &fresh, Some(&pusher)).await;
        sqlx::query(
            "UPDATE review.auto_opens SET created_at = now() - interval '7 days 1 minute' \
             WHERE repository = $1 AND source_branch = $2",
        )
        .bind(&repository)
        .bind(&stale)
        .execute(&p)
        .await
        .unwrap();

        assert_eq!(
            auto_pass(&f, &repository).await,
            vec![Outcome::Opened],
            "only the fresh row runs"
        );
        assert!(queued(&p, &repository).await.is_empty(), "the stale row is gone");
        let opened = requests(&f, &repository).await;
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0].source_branch, fresh);
    })
    .await;
}

#[tokio::test]
async fn the_purge_sweeps_delete_queued_auto_opens() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, other, source, default) = (lore_id(), lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone(), other.clone()], async move {
        let pusher = setup(&f, &repository, Some(&default));
        let gone = user();
        created(&f, &p, &repository, &source, Some(&pusher)).await;
        created(&f, &p, &other, &source, Some(&gone)).await;

        let mut tx = p.begin().await.unwrap();
        f.svc.store.lock_repository_tx(&mut tx, &repository).await.unwrap();
        f.svc.store.sweep_repository_tx(&mut tx, &repository, 1).await.unwrap();
        f.svc.store.finish_purged_user_tx(&mut tx, &gone).await.unwrap();
        tx.commit().await.unwrap();
        assert!(
            queued(&p, &repository).await.is_empty(),
            "the repository sweep deletes its auto-opens"
        );
        assert!(
            queued(&p, &other).await.is_empty(),
            "the user sweep deletes the auto-opens they pushed"
        );
    })
    .await;
}
