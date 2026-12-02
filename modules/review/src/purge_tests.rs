//! Purge (R4, R5): tombstone deliveries and `player-purge` sweeps. A sweep drains every pending
//! tombstone, so each test that plants one holds `PURGES`.

use bus::{AnyTx, Delivery};

use super::*;
use crate::purge::{on_fired, on_player_deleted, on_repository_changed, MRS_PER_FIRE};
use crate::service::REPOSITORY_PURGING;

pub(super) async fn repository_changed(f: &Fixture, pool: &PgPool, repository: &str, change: &str) {
    let mut tx = pool.begin().await.unwrap();
    let event = loreevents::RepositoryChanged {
        repository: repository.to_string(),
        name: "repo".to_string(),
        change: change.to_string(),
        by: player(),
    };
    let delivery = Delivery { event_id: "review-test", tx: AnyTx::new(&mut *tx) };
    on_repository_changed(f.svc.clone(), delivery, event).await.unwrap();
    tx.commit().await.unwrap();
}

async fn player_deleted(f: &Fixture, pool: &PgPool, player_id: &str) {
    let mut tx = pool.begin().await.unwrap();
    let event = accountsevents::PlayerDeleted { player_id: player_id.to_string(), handle: "Gone#0000".to_string() };
    let delivery = Delivery { event_id: "review-test", tx: AnyTx::new(&mut *tx) };
    on_player_deleted(f.svc.clone(), delivery, event).await.unwrap();
    tx.commit().await.unwrap();
}

async fn fired(f: &Fixture, pool: &PgPool, name: &str) {
    let mut tx = pool.begin().await.unwrap();
    let delivery = Delivery { event_id: "review-test", tx: AnyTx::new(&mut *tx) };
    on_fired(f.svc.clone(), delivery, schedulerevents::Fired { name: name.to_string() }).await.unwrap();
    tx.commit().await.unwrap();
}

/// One fire bounded by `per_fire`; answers what it spent.
async fn sweep(f: &Fixture, pool: &PgPool, per_fire: i64) -> i64 {
    let mut tx = pool.begin().await.unwrap();
    let spent = f.svc.sweep_purged(&mut tx, per_fire).await.unwrap();
    tx.commit().await.unwrap();
    spent
}

/// `(clear_after_sweep, swept)` of `repository`'s tombstone.
async fn tombstone(pool: &PgPool, repository: &str) -> Option<(bool, bool)> {
    sqlx::query_as("SELECT clear_after_sweep, swept_at IS NOT NULL FROM review.purged_repositories WHERE repository = $1")
        .bind(repository)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn player_swept(pool: &PgPool, player_id: &str) -> bool {
    sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM review.purged_players WHERE player_id = $1")
        .bind(player_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn count(pool: &PgPool, sql: &str, key: &str) -> i64 {
    sqlx::query_scalar(sql).bind(key).fetch_one(pool).await.unwrap()
}

async fn checks_in(pool: &PgPool, repository: &str) -> i64 {
    count(pool, "SELECT count(*) FROM review.merge_checks WHERE repository = $1", repository).await
}

async fn authored(pool: &PgPool, player_id: &str) -> i64 {
    count(pool, "SELECT count(*) FROM review.merge_requests WHERE author_id = $1", player_id).await
}

/// `with_cleanup` that also deletes the tests' player tombstones.
async fn with_purge_cleanup<Fut>(pool: &PgPool, repositories: Vec<String>, players: Vec<String>, body: Fut)
where
    Fut: Future<Output = ()> + Send + 'static,
{
    let outcome = tokio::spawn(body).await;
    let _ = sqlx::query("DELETE FROM review.purged_players WHERE player_id = ANY($1)")
        .bind(&players)
        .execute(pool)
        .await;
    cleanup(pool, &repositories).await;
    if let Err(e) = outcome {
        if e.is_panic() {
            std::panic::resume_unwind(e.into_panic());
        }
        panic!("review purge test task ended without completing: {e}");
    }
}

/// A reader of `repository` with a handle.
fn reader(f: &Fixture, repository: &str, handle: &str) -> String {
    let id = player();
    f.authz.grant_read(&id, repository);
    f.directory.insert(&id, handle);
    id
}

#[tokio::test]
async fn an_unregister_sweeps_every_request_and_check_of_the_repository() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, kept, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![repository.clone(), kept.clone()], Vec::new(), async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repository, "Ann#0001");
        let other = reader(&f, &repository, "Rex#0002");
        f.authz.grant_read(&author, &kept);
        let open = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;
        comment_on(&f, &other, &open.id, "looks fine", "").await.unwrap();
        mark(&f, &other, &open.id, "src/a.rs", &rev('a'), 1).await.unwrap();
        let closed = create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
        f.svc.close(Identity::player(&author), closed.id.clone()).await.unwrap();
        let survivor = create_plain(&f, &author, &kept, &lore_id(), &target).await.unwrap();
        sqlx::query(
            "INSERT INTO review.merge_checks (id, repository, target_branch, previous_head, head, not_before) \
             VALUES (gen_random_uuid(), $1, $2, '', '', now() + interval '1 hour')",
        )
        .bind(&repository)
        .bind(&target)
        .execute(&p)
        .await
        .unwrap();

        repository_changed(&f, &p, &repository, loreevents::CHANGE_UNREGISTERED).await;
        assert_eq!(tombstone(&p, &repository).await, Some((false, false)));
        assert_eq!(rows_in(&p, &repository).await, 2, "the delivery only plants the tombstone");
        let refused = create_plain(&f, &author, &repository, &lore_id(), &target).await;
        assert_err(refused, Status::Unavailable, REPOSITORY_PURGING, "create past the read check");

        fired(&f, &p, "audit-prune").await;
        assert_eq!(rows_in(&p, &repository).await, 2, "another schedule sweeps nothing");
        fired(&f, &p, schedulerevents::schedule_names::PLAYER_PURGE).await;
        assert_eq!(rows_in(&p, &repository).await, 0);
        assert_eq!(checks_in(&p, &repository).await, 0, "the repository's merge checks go with it");
        let comments = count(&p, "SELECT count(*) FROM review.comments WHERE merge_request_id = $1::uuid", &open.id).await;
        let viewed = count(&p, "SELECT count(*) FROM review.viewed_files WHERE merge_request_id = $1::uuid", &open.id).await;
        let reviewers = count(&p, "SELECT count(*) FROM review.reviewers WHERE merge_request_id = $1::uuid", &open.id).await;
        assert_eq!((comments, viewed, reviewers), (0, 0, 0));
        assert_eq!(tombstone(&p, &repository).await, Some((false, true)), "a swept tombstone stays");
        assert_eq!(rows_in(&p, &kept).await, 1, "another repository keeps its merge requests");
        assert!(f.svc.store.merge_request(&survivor.id).await.unwrap().is_some());

        let refused = create_plain(&f, &author, &repository, &lore_id(), &target).await;
        assert_err(refused, Status::Unavailable, REPOSITORY_PURGING, "create after the sweep");
        assert_eq!(rows_in(&p, &repository).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_player_purge_deletes_their_requests_and_marks_and_clears_their_handles() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    let gone = player();
    with_purge_cleanup(&pool, vec![repository.clone()], vec![gone.clone()], async move {
        let _purges = PURGES.lock().await;
        f.authz.grant_read(&gone, &repository);
        f.directory.insert(&gone, "Gus#0003");
        let author = reader(&f, &repository, "Ann#0001");
        let theirs = create_plain(&f, &gone, &repository, &lore_id(), &target).await.unwrap();
        let other = create_with(&f, &author, &repository, &target, 0, &["Gus#0003"]).await;
        let said = comment_on(&f, &gone, &other.id, "from a deleted player", "").await.unwrap();
        f.svc.review(Identity::player(&gone), other.id.clone(), "approve".into(), String::new()).await.unwrap();
        mark(&f, &gone, &other.id, "src/a.rs", &rev('a'), 1).await.unwrap();
        mark(&f, &author, &other.id, "src/a.rs", &rev('a'), 1).await.unwrap();

        player_deleted(&f, &p, &gone).await;
        player_deleted(&f, &p, &gone).await;
        assert_eq!(authored(&p, &gone).await, 1, "the delivery only plants the tombstone");
        assert!(sweep(&f, &p, MRS_PER_FIRE).await >= 1);

        assert!(f.svc.store.merge_request(&theirs.id).await.unwrap().is_none(), "their merge request is gone");
        let view = f.svc.get(Identity::player(&author), other.id.clone(), String::new(), 0).await.unwrap();
        let comment = view.comments.iter().find(|c| c.id == said.id).expect("their comment stays");
        assert_eq!((comment.author_id.as_str(), comment.author_handle.as_str()), (gone.as_str(), ""));
        let reviewer = view.reviewers.iter().find(|r| r.player_id == gone).expect("their review stays");
        assert_eq!((reviewer.handle.as_str(), reviewer.state.as_str()), ("", REVIEWER_APPROVED));
        assert_eq!(view.approvals, 1);
        assert!(viewed_page(&f, &gone, &other.id, "", 0).await.unwrap().items.is_empty(), "their marks are gone");
        assert_eq!(files(&viewed_page(&f, &author, &other.id, "", 0).await.unwrap()), vec!["src/a.rs"]);
        assert!(player_swept(&p, &gone).await);
        assert_eq!(sweep(&f, &p, MRS_PER_FIRE).await, 0, "a swept player is not swept again");
    })
    .await;
}

#[tokio::test]
async fn a_fire_deletes_at_most_its_bound() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, theirs, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    let gone = player();
    with_purge_cleanup(&pool, vec![repository.clone(), theirs.clone()], vec![gone.clone()], async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repository, "Ann#0001");
        f.authz.grant_read(&gone, &theirs);
        f.directory.insert(&gone, "Gus#0003");
        for _ in 0..3 {
            create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
            create_plain(&f, &gone, &theirs, &lore_id(), &target).await.unwrap();
        }
        repository_changed(&f, &p, &repository, loreevents::CHANGE_UNREGISTERED).await;
        player_deleted(&f, &p, &gone).await;

        assert_eq!(sweep(&f, &p, 2).await, 2);
        assert_eq!((rows_in(&p, &repository).await, authored(&p, &gone).await), (1, 3));
        assert_eq!(tombstone(&p, &repository).await, Some((false, false)), "a partly swept repository stays pending");
        assert_eq!(sweep(&f, &p, 2).await, 2);
        assert_eq!((rows_in(&p, &repository).await, authored(&p, &gone).await), (0, 2));
        assert_eq!(tombstone(&p, &repository).await, Some((false, true)));
        assert!(!player_swept(&p, &gone).await, "a partly swept player stays pending");
        assert_eq!(sweep(&f, &p, 2).await, 2);
        assert_eq!(authored(&p, &gone).await, 0);
        assert!(player_swept(&p, &gone).await);
        assert_eq!(sweep(&f, &p, 2).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_create_racing_a_repository_sweep_leaves_nothing_live() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![repository.clone()], Vec::new(), async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repository, "Ann#0001");
        create_plain(&f, &author, &repository, &lore_id(), &target).await.unwrap();
        repository_changed(&f, &p, &repository, loreevents::CHANGE_UNREGISTERED).await;

        let mut sweeping = p.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *sweeping).await.unwrap();
        f.svc.sweep_purged(&mut sweeping, MRS_PER_FIRE).await.unwrap();
        let racer = f.clone();
        let (r, a, t) = (repository.clone(), author.clone(), target.clone());
        let create = tokio::spawn(async move { create_plain(&racer, &a, &r, &lore_id(), &t).await });
        wait_blocked_by(&p, blocker, &create, "create").await;
        sweeping.commit().await.unwrap();

        assert_err(create.await.unwrap(), Status::Unavailable, REPOSITORY_PURGING, "create behind the sweep");
        assert_eq!(rows_in(&p, &repository).await, 0);
        assert_eq!(checks_in(&p, &repository).await, 0);
        assert_eq!(opened_events(&p, &repository).await.len(), 1, "only the swept merge request opened");
    })
    .await;
}

#[tokio::test]
async fn a_re_registered_repository_works_after_its_sweep() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (early, late, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![early.clone(), late.clone()], Vec::new(), async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &early, "Ann#0001");
        f.authz.grant_read(&author, &late);
        let old = create_plain(&f, &author, &early, &lore_id(), &target).await.unwrap();
        create_plain(&f, &author, &late, &lore_id(), &target).await.unwrap();

        repository_changed(&f, &p, &early, loreevents::CHANGE_UNREGISTERED).await;
        repository_changed(&f, &p, &early, loreevents::CHANGE_REGISTERED).await;
        assert_eq!(tombstone(&p, &early).await, Some((true, false)));
        let refused = create_plain(&f, &author, &early, &lore_id(), &target).await;
        assert_err(refused, Status::Unavailable, REPOSITORY_PURGING, "re-registered, not yet swept");

        repository_changed(&f, &p, &late, loreevents::CHANGE_UNREGISTERED).await;
        sweep(&f, &p, MRS_PER_FIRE).await;
        assert_eq!(tombstone(&p, &early).await, None, "the sweep clears a re-registered repository's tombstone");
        assert!(f.svc.store.merge_request(&old.id).await.unwrap().is_none(), "nothing from before the unregister survives");
        create_plain(&f, &author, &early, &lore_id(), &target).await.unwrap();
        assert_eq!(rows_in(&p, &early).await, 1);

        assert_eq!(tombstone(&p, &late).await, Some((false, true)));
        repository_changed(&f, &p, &late, loreevents::CHANGE_REGISTERED).await;
        assert_eq!(sweep(&f, &p, MRS_PER_FIRE).await, 1, "a swept tombstone marked to clear is pending again");
        assert_eq!(tombstone(&p, &late).await, None);
        create_plain(&f, &author, &late, &lore_id(), &target).await.unwrap();
        assert_eq!(rows_in(&p, &late).await, 1);
    })
    .await;
}
