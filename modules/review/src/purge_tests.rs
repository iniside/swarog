//! Purge (R4, R5): tombstone deliveries and `user-purge` sweeps. A sweep drains every pending
//! tombstone, so each test that plants one holds `PURGES`.

use bus::{AnyTx, Delivery};

use super::merge_checks::{merged_by, open_request, pass, push_by, PASSES};
use super::*;
use crate::checks::REPOSITORY_PURGING;
use crate::merge_checks::Outcome;
use crate::purge::{on_fired, on_repository_changed, on_user_deleted, MRS_PER_FIRE};
use crate::store::{NewComment, NewMergeRequest};

pub(super) async fn repository_changed(f: &Fixture, pool: &PgPool, repository: &str, change: &str) {
    let mut tx = pool.begin().await.unwrap();
    let event = lorehubevents::RepositoryChanged {
        repository: repository.to_string(),
        name: "repo".to_string(),
        change: change.to_string(),
        by: user(),
    };
    let delivery = Delivery {
        event_id: "review-test",
        tx: AnyTx::new(&mut *tx),
    };
    on_repository_changed(f.svc.clone(), delivery, event).await.unwrap();
    tx.commit().await.unwrap();
}

pub(super) async fn user_deleted(f: &Fixture, pool: &PgPool, user_id: &str) {
    let mut tx = pool.begin().await.unwrap();
    let event = accountsevents::UserDeleted {
        user_id: user_id.to_string(),
        handle: "Gone#0000".to_string(),
    };
    let delivery = Delivery {
        event_id: "review-test",
        tx: AnyTx::new(&mut *tx),
    };
    on_user_deleted(f.svc.clone(), delivery, event).await.unwrap();
    tx.commit().await.unwrap();
}

pub(super) async fn fired(f: &Fixture, pool: &PgPool, name: &str) {
    let mut tx = pool.begin().await.unwrap();
    let delivery = Delivery {
        event_id: "review-test",
        tx: AnyTx::new(&mut *tx),
    };
    on_fired(
        f.svc.clone(),
        delivery,
        schedulerevents::Fired { name: name.to_string() },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// One fire bounded by `per_fire`; answers what it spent.
pub(super) async fn sweep(f: &Fixture, pool: &PgPool, per_fire: i64) -> i64 {
    let mut tx = pool.begin().await.unwrap();
    let spent = f.svc.sweep_purged(&mut tx, per_fire).await.unwrap();
    tx.commit().await.unwrap();
    spent
}

/// `(clear_after_sweep, swept)` of `repository`'s tombstone.
pub(super) async fn tombstone(pool: &PgPool, repository: &str) -> Option<(bool, bool)> {
    sqlx::query_as(
        "SELECT clear_after_sweep, swept_at IS NOT NULL FROM review.purged_repositories WHERE repository = $1",
    )
    .bind(repository)
    .fetch_optional(pool)
    .await
    .unwrap()
}

pub(super) async fn user_swept(pool: &PgPool, user_id: &str) -> bool {
    sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM review.purged_users WHERE user_id = $1")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn count(pool: &PgPool, sql: &'static str, key: &str) -> i64 {
    sqlx::query_scalar(sql).bind(key).fetch_one(pool).await.unwrap()
}

/// How many repositories hold a comment or reviewer row of `user_id` that still carries a handle,
/// a comment `user_id` resolved, a timeline event of `user_id`, or a merge request `user_id`
/// closed or merged, on merge requests not authored by `user_id`.
pub(super) async fn handle_repositories(pool: &PgPool, user_id: &str) -> i64 {
    count(
        pool,
        "SELECT count(*) FROM (\
            SELECT m.repository FROM review.merge_requests m WHERE m.author_id <> $1 AND (m.id IN \
               (SELECT merge_request_id FROM review.comments \
                WHERE (author_id = $1 AND author_handle <> '') OR resolved_by_id = $1 \
                UNION SELECT merge_request_id FROM review.reviewers WHERE user_id = $1 AND handle <> '') \
                OR m.closed_by_id = $1 OR m.merged_by_id = $1 \
                OR EXISTS (SELECT 1 FROM review.timeline_events t WHERE t.merge_request_id = m.id AND t.actor_id = $1)) \
            UNION \
            SELECT repository FROM review.revision_comments WHERE author_id = $1 AND author_handle <> ''\
         ) AS repos",
        user_id,
    )
    .await
}

async fn checks_in(pool: &PgPool, repository: &str) -> i64 {
    count(
        pool,
        "SELECT count(*) FROM review.merge_checks WHERE repository = $1",
        repository,
    )
    .await
}

async fn authored(pool: &PgPool, user_id: &str) -> i64 {
    count(
        pool,
        "SELECT count(*) FROM review.merge_requests WHERE author_id = $1",
        user_id,
    )
    .await
}

/// `with_cleanup` that also deletes the tests' user tombstones.
pub(super) async fn with_purge_cleanup<Fut>(pool: &PgPool, repositories: Vec<String>, users: Vec<String>, body: Fut)
where
    Fut: Future<Output = ()> + Send + 'static,
{
    let outcome = tokio::spawn(body).await;
    let _ = sqlx::query("DELETE FROM review.purged_users WHERE user_id = ANY($1)")
        .bind(&users)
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
pub(super) fn reader(f: &Fixture, repository: &str, handle: &str) -> String {
    let id = user();
    f.authz.grant_write(&id, repository);
    f.directory.insert(&id, handle);
    id
}

/// A `renamed` change neither plants nor clears a tombstone, before or after its sweep.
#[tokio::test]
async fn a_rename_leaves_tombstones_untouched() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (unregistered, live) = (lore_id(), lore_id());
    let p = pool.clone();
    with_purge_cleanup(
        &pool,
        vec![unregistered.clone(), live.clone()],
        Vec::new(),
        async move {
            let _purges = PURGES.lock().await;
            repository_changed(&f, &p, &live, lorehubevents::CHANGE_RENAMED).await;
            assert_eq!(tombstone(&p, &live).await, None, "a rename plants nothing");

            repository_changed(&f, &p, &unregistered, lorehubevents::CHANGE_UNREGISTERED).await;
            repository_changed(&f, &p, &unregistered, lorehubevents::CHANGE_RENAMED).await;
            assert_eq!(
                tombstone(&p, &unregistered).await,
                Some((false, false)),
                "a rename clears nothing"
            );
            sweep(&f, &p, MRS_PER_FIRE).await;
            repository_changed(&f, &p, &unregistered, lorehubevents::CHANGE_RENAMED).await;
            assert_eq!(
                tombstone(&p, &unregistered).await,
                Some((false, true)),
                "nor after the sweep"
            );
        },
    )
    .await;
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
        f.authz.grant_write(&author, &kept);
        let open = create_with(&f, &author, &repository, &target, 0, &["Rex#0002"]).await;
        comment_on(&f, &other, &open.id, "looks fine", "").await.unwrap();
        mark(&f, &other, &open.id, "src/a.rs", &rev('a'), 1).await.unwrap();
        let closed = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        f.svc.close(Identity::user(&author), closed.id.clone()).await.unwrap();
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

        repository_changed(&f, &p, &repository, lorehubevents::CHANGE_UNREGISTERED).await;
        assert_eq!(tombstone(&p, &repository).await, Some((false, false)));
        assert_eq!(
            rows_in(&p, &repository).await,
            2,
            "the delivery only plants the tombstone"
        );
        let refused = create_plain(&f, &author, &repository, &lore_id(), &target).await;
        assert_err(
            refused,
            Status::Unavailable,
            REPOSITORY_PURGING,
            "create past the read check",
        );

        fired(&f, &p, "audit-prune").await;
        assert_eq!(rows_in(&p, &repository).await, 2, "another schedule sweeps nothing");
        fired(&f, &p, schedulerevents::schedule_names::USER_PURGE).await;
        assert_eq!(rows_in(&p, &repository).await, 0);
        assert_eq!(
            checks_in(&p, &repository).await,
            0,
            "the repository's merge checks go with it"
        );
        let comments = count(
            &p,
            "SELECT count(*) FROM review.comments WHERE merge_request_id = $1::uuid",
            &open.id,
        )
        .await;
        let viewed = count(
            &p,
            "SELECT count(*) FROM review.viewed_files WHERE merge_request_id = $1::uuid",
            &open.id,
        )
        .await;
        let reviewers = count(
            &p,
            "SELECT count(*) FROM review.reviewers WHERE merge_request_id = $1::uuid",
            &open.id,
        )
        .await;
        assert_eq!((comments, viewed, reviewers), (0, 0, 0));
        assert_eq!(
            tombstone(&p, &repository).await,
            Some((false, true)),
            "a swept tombstone stays"
        );
        assert_eq!(
            rows_in(&p, &kept).await,
            1,
            "another repository keeps its merge requests"
        );
        assert!(f.svc.store.merge_request(&survivor.id).await.unwrap().is_some());

        let refused = create_plain(&f, &author, &repository, &lore_id(), &target).await;
        assert_err(refused, Status::NotFound, NO_REPOSITORY, "create after the sweep");
        assert_eq!(rows_in(&p, &repository).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_user_purge_deletes_their_requests_and_marks_and_clears_their_handles() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    let gone = user();
    with_purge_cleanup(&pool, vec![repository.clone()], vec![gone.clone()], async move {
        let _purges = PURGES.lock().await;
        f.authz.grant_write(&gone, &repository);
        f.directory.insert(&gone, "Gus#0003");
        let author = reader(&f, &repository, "Ann#0001");
        let theirs = create_plain(&f, &gone, &repository, &lore_id(), &target).await.unwrap();
        let other = create_with(&f, &author, &repository, &target, 0, &["Gus#0003"]).await;
        let said = comment_on(&f, &gone, &other.id, "from a deleted user", "")
            .await
            .unwrap();
        f.svc
            .review(
                Identity::user(&gone),
                other.id.clone(),
                "approve".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        mark(&f, &gone, &other.id, "src/a.rs", &rev('a'), 1).await.unwrap();
        mark(&f, &author, &other.id, "src/a.rs", &rev('a'), 1).await.unwrap();

        user_deleted(&f, &p, &gone).await;
        user_deleted(&f, &p, &gone).await;
        assert_eq!(authored(&p, &gone).await, 1, "the delivery only plants the tombstone");
        assert!(sweep(&f, &p, MRS_PER_FIRE).await >= 1);

        assert!(
            f.svc.store.merge_request(&theirs.id).await.unwrap().is_none(),
            "their merge request is gone"
        );
        let view = f
            .svc
            .get(Identity::user(&author), other.id.clone(), String::new(), 0)
            .await
            .unwrap();
        let comment = view
            .comments
            .iter()
            .find(|c| c.id == said.id)
            .expect("their comment stays");
        assert_eq!(
            (comment.author_id.as_str(), comment.author_handle.as_str()),
            (gone.as_str(), "")
        );
        let reviewer = view
            .reviewers
            .iter()
            .find(|r| r.user_id == gone)
            .expect("their review stays");
        assert_eq!(
            (reviewer.handle.as_str(), reviewer.state.as_str()),
            ("", REVIEWER_APPROVED)
        );
        assert_eq!(view.approvals, 1);
        assert!(
            viewed_page(&f, &gone, &other.id, "", 0).await.unwrap().items.is_empty(),
            "their marks are gone"
        );
        assert_eq!(
            files(&viewed_page(&f, &author, &other.id, "", 0).await.unwrap()),
            vec!["src/a.rs"]
        );
        assert!(user_swept(&p, &gone).await);
        assert_eq!(sweep(&f, &p, MRS_PER_FIRE).await, 0, "a swept user is not swept again");
    })
    .await;
}

/// Purging the author of the highest-numbered merge request of a live repository frees no number: the
/// next merge request there takes a greater one.
#[tokio::test]
async fn a_purged_highest_number_is_never_reused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    let gone = user();
    with_purge_cleanup(&pool, vec![repository.clone()], vec![gone.clone()], async move {
        let _purges = PURGES.lock().await;
        f.authz.grant_write(&gone, &repository);
        f.directory.insert(&gone, "Gus#0003");
        let author = reader(&f, &repository, "Ann#0001");
        let kept = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        let newest = create_plain(&f, &gone, &repository, &lore_id(), &target).await.unwrap();
        assert!(kept.number < newest.number);

        user_deleted(&f, &p, &gone).await;
        assert!(sweep(&f, &p, MRS_PER_FIRE).await >= 1);
        assert!(
            f.svc.store.merge_request(&newest.id).await.unwrap().is_none(),
            "the newest is purged"
        );
        assert!(
            f.svc.store.merge_request(&kept.id).await.unwrap().is_some(),
            "the repository stays live"
        );

        let next = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        assert!(
            next.number > newest.number,
            "the purged !{} came back as !{}",
            newest.number,
            next.number
        );
    })
    .await;
}

/// The closer and merger columns name a user who wrote no comment or reviewer row: the sweep
/// still reaches their repository and clears both ids and handles, and leaves another user's.
#[tokio::test]
async fn a_user_purge_clears_them_as_closer_and_merger() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    let (gone, kept) = (user(), user());
    with_purge_cleanup(&pool, vec![repository.clone()], vec![gone.clone()], async move {
        let _purges = PURGES.lock().await;
        f.authz.grant_write(&gone, &repository);
        f.directory.insert(&gone, "Gus#0003");
        f.authz.grant_write(&kept, &repository);
        f.directory.insert(&kept, "Kim#0005");
        let author = reader(&f, &repository, "Ann#0001");
        let closed = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        let merged = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        let bystander = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        f.svc.close(Identity::user(&gone), closed.id.clone()).await.unwrap();
        f.svc.close(Identity::user(&kept), bystander.id.clone()).await.unwrap();
        sqlx::query(
            "UPDATE review.merge_requests SET state = 'merged', merged_at = now(), merged_by_id = $2, \
             merged_by_handle = 'Gus#0003' WHERE id = $1::uuid",
        )
        .bind(&merged.id)
        .bind(&gone)
        .execute(&p)
        .await
        .unwrap();
        assert_eq!(handle_repositories(&p, &gone).await, 1);

        user_deleted(&f, &p, &gone).await;
        assert!(sweep(&f, &p, MRS_PER_FIRE).await >= 1);
        assert!(user_swept(&p, &gone).await);
        // id, closed_by_id, closed_by_handle, merged_by_id, merged_by_handle.
        type Credits = (String, Option<String>, String, Option<String>, String);
        let who: Vec<Credits> = sqlx::query_as(
            "SELECT id::text, closed_by_id, closed_by_handle, merged_by_id, merged_by_handle \
             FROM review.merge_requests WHERE repository = $1 ORDER BY id",
        )
        .bind(&repository)
        .fetch_all(&p)
        .await
        .unwrap();
        for (id, closed_by_id, closed_by_handle, merged_by_id, merged_by_handle) in who {
            if id == bystander.id {
                assert_eq!(
                    (closed_by_id, closed_by_handle),
                    (Some(kept.clone()), "Kim#0005".to_string()),
                    "another closer stays"
                );
            } else {
                assert_eq!((closed_by_id, closed_by_handle.as_str()), (None, ""), "{id}");
            }
            assert_eq!((merged_by_id, merged_by_handle.as_str()), (None, ""), "{id}");
        }
        let view = f
            .svc
            .get(Identity::user(&author), closed.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(view.merge_request.closed_by_handle, "");
        assert!(!view.merge_request.closed_at.is_empty(), "the close time stays");
        assert_eq!(handle_repositories(&p, &gone).await, 0);
    })
    .await;
}

/// A check queued by a push before its pusher's deletion runs after the sweep: the merge is marked
/// and credits nobody, on the row and in the event.
#[tokio::test]
async fn a_check_run_after_its_pushers_sweep_credits_nobody() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, source, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    let gone = user();
    with_purge_cleanup(&pool, vec![repository.clone()], vec![gone.clone()], async move {
        let _serial = PASSES.lock().await;
        let _purges = PURGES.lock().await;
        f.directory.insert(&gone, "Gus#0003");
        let mr = open_request(&f, &repository, &source, &target).await;
        f.lore.merged.lock().unwrap().push(head_of(&source));
        push_by(&f, &p, &repository, &target, &head_of(&target), &rev('b'), Some(&gone)).await;

        user_deleted(&f, &p, &gone).await;
        sweep(&f, &p, MRS_PER_FIRE).await;
        assert!(user_swept(&p, &gone).await);
        assert_eq!(
            pass(&f, &repository).await,
            vec![Outcome::Done {
                merged: 1,
                truncated: false
            }]
        );
        assert_eq!(
            merged_by(&p, &mr.id).await,
            (None, String::new()),
            "a swept pusher is never written"
        );
        let events = events_of(&p, "review.merged", &mr.id).await;
        assert_eq!(events.len(), 1);
        assert_eq!(
            (events[0]["merged_by_id"].clone(), events[0]["merged_by_handle"].clone()),
            (serde_json::Value::Null, "".into())
        );
    })
    .await;
}

#[tokio::test]
async fn a_fire_deletes_at_most_its_bound() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, theirs, target) = (lore_id(), lore_id(), lore_id());
    let p = pool.clone();
    let gone = user();
    with_purge_cleanup(
        &pool,
        vec![repository.clone(), theirs.clone()],
        vec![gone.clone()],
        async move {
            let _purges = PURGES.lock().await;
            let author = reader(&f, &repository, "Ann#0001");
            f.authz.grant_write(&gone, &theirs);
            f.directory.insert(&gone, "Gus#0003");
            for _ in 0..3 {
                create_plain(&f, &author, &repository, &lore_id(), &target)
                    .await
                    .unwrap();
                create_plain(&f, &gone, &theirs, &lore_id(), &target).await.unwrap();
            }
            repository_changed(&f, &p, &repository, lorehubevents::CHANGE_UNREGISTERED).await;
            user_deleted(&f, &p, &gone).await;

            assert_eq!(sweep(&f, &p, 2).await, 2);
            assert_eq!((rows_in(&p, &repository).await, authored(&p, &gone).await), (1, 3));
            assert_eq!(
                tombstone(&p, &repository).await,
                Some((false, false)),
                "a partly swept repository stays pending"
            );
            assert_eq!(sweep(&f, &p, 2).await, 2);
            assert_eq!((rows_in(&p, &repository).await, authored(&p, &gone).await), (0, 2));
            assert_eq!(tombstone(&p, &repository).await, Some((false, true)));
            assert!(!user_swept(&p, &gone).await, "a partly swept user stays pending");
            assert_eq!(sweep(&f, &p, 2).await, 2);
            assert_eq!(authored(&p, &gone).await, 0);
            assert!(user_swept(&p, &gone).await);
            assert_eq!(sweep(&f, &p, 2).await, 0);
        },
    )
    .await;
}

/// A user's handles count against the fire's bound one repository each: a fire clears at most its
/// bound's repositories, leaves the user pending while any remain, and a user finished with
/// handles cleared spends that many, so the next user waits for the next fire.
#[tokio::test]
async fn a_fire_clears_handles_in_at_most_its_bound_of_repositories() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repositories: Vec<String> = (0..5).map(|_| lore_id()).collect();
    let target = lore_id();
    let p = pool.clone();
    let mut gone = [user(), user()];
    gone.sort();
    let [first, second] = gone.clone();
    with_purge_cleanup(&pool, repositories.clone(), gone.to_vec(), async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repositories[0], "Ann#0001");
        f.directory.insert(&first, "Gus#0003");
        f.directory.insert(&second, "Ida#0004");
        for (i, repository) in repositories.iter().enumerate() {
            f.authz.grant_write(&author, repository);
            let commenter = if i < 4 { &first } else { &second };
            f.authz.grant_read(commenter, repository);
            let mr = create_plain(&f, &author, repository, &lore_id(), &target)
                .await
                .unwrap();
            comment_on(&f, commenter, &mr.id, "before deletion", "").await.unwrap();
        }
        user_deleted(&f, &p, &first).await;
        user_deleted(&f, &p, &second).await;

        assert_eq!(sweep(&f, &p, 2).await, 2);
        assert_eq!(
            (
                handle_repositories(&p, &first).await,
                handle_repositories(&p, &second).await
            ),
            (2, 1)
        );
        assert!(!user_swept(&p, &first).await, "a user with handles left stays pending");
        assert_eq!(sweep(&f, &p, 2).await, 2);
        assert_eq!(
            (
                handle_repositories(&p, &first).await,
                handle_repositories(&p, &second).await
            ),
            (0, 1)
        );
        assert!(user_swept(&p, &first).await);
        assert!(!user_swept(&p, &second).await, "the cleared handles spent the fire");
        assert_eq!(sweep(&f, &p, 2).await, 1);
        assert_eq!(handle_repositories(&p, &second).await, 0);
        assert!(user_swept(&p, &second).await);
        assert_eq!(sweep(&f, &p, 2).await, 0);
    })
    .await;
}

/// The test transaction plants the tombstone under the repository's lock; `create` waits on that
/// lock and then sees the tombstone.
#[tokio::test]
async fn a_create_waiting_on_the_planter_sees_the_tombstone() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![repository.clone()], Vec::new(), async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repository, "Ann#0001");
        create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();

        let mut planting = p.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *planting)
            .await
            .unwrap();
        f.svc
            .store
            .plant_purged_repository_tx(&mut planting, &repository)
            .await
            .unwrap();
        let racer = f.clone();
        let (r, a, t) = (repository.clone(), author.clone(), target.clone());
        let create = tokio::spawn(async move { create_plain(&racer, &a, &r, &lore_id(), &t).await });
        wait_blocked_by(&p, blocker, &create, "create").await;
        planting.commit().await.unwrap();

        assert_err(
            create.await.unwrap(),
            Status::Unavailable,
            REPOSITORY_PURGING,
            "create behind the planter",
        );
        sweep(&f, &p, MRS_PER_FIRE).await;
        assert_eq!(rows_in(&p, &repository).await, 0);
        assert_eq!(checks_in(&p, &repository).await, 0);
        assert_eq!(
            opened_events(&p, &repository).await.len(),
            1,
            "only the swept merge request opened"
        );
    })
    .await;
}

/// The test transaction is `create`'s window: it holds the repository's lock, finds no tombstone
/// and inserts. The planter waits on that lock, so the next sweep sees the insert.
#[tokio::test]
async fn a_create_holding_the_repository_lock_blocks_the_planter_and_the_next_sweep_removes_it() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![repository.clone()], Vec::new(), async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repository, "Ann#0001");

        let mut creating = p.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *creating)
            .await
            .unwrap();
        f.svc
            .store
            .lock_repository_tx(&mut creating, &repository)
            .await
            .unwrap();
        assert!(!f
            .svc
            .store
            .repository_purged_tx(&mut creating, &repository)
            .await
            .unwrap());
        let source = lore_id();
        let new = NewMergeRequest {
            repository: &repository,
            source_branch: &source,
            target_branch: &target,
            source_head: &rev('a'),
            base_head: &rev('b'),
            title: "Add the thing",
            description: "",
            author_id: &author,
            author_handle: "Ann#0001",
            draft: false,
            labels: &[],
        };
        f.svc.store.insert_merge_request_tx(&mut creating, &new).await.unwrap();
        let planter = f.clone();
        let (pp, r) = (p.clone(), repository.clone());
        let planting = tokio::spawn(async move {
            repository_changed(&planter, &pp, &r, lorehubevents::CHANGE_UNREGISTERED).await;
        });
        wait_blocked_by(&p, blocker, &planting, "the planter").await;
        creating.commit().await.unwrap();
        planting.await.unwrap();

        assert_eq!(
            rows_in(&p, &repository).await,
            1,
            "the insert committed before the tombstone"
        );
        sweep(&f, &p, MRS_PER_FIRE).await;
        assert_eq!(rows_in(&p, &repository).await, 0, "the next sweep leaves nothing live");
        assert_eq!(tombstone(&p, &repository).await, Some((false, true)));
    })
    .await;
}

/// `create` checks access, then waits on the repository's lock while the test transaction
/// unregisters, registers again and sweeps; the raised generation refuses the insert.
#[tokio::test]
async fn a_create_that_checked_access_before_an_unregister_and_re_register_inserts_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    with_purge_cleanup(&pool, vec![repository.clone()], Vec::new(), async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repository, "Ann#0001");

        let mut cycling = p.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *cycling)
            .await
            .unwrap();
        f.svc.store.lock_repository_tx(&mut cycling, &repository).await.unwrap();
        let racer = f.clone();
        let (r, a, t) = (repository.clone(), author.clone(), target.clone());
        let create = tokio::spawn(async move { create_plain(&racer, &a, &r, &lore_id(), &t).await });
        wait_blocked_by(&p, blocker, &create, "create").await;
        f.svc
            .store
            .plant_purged_repository_tx(&mut cycling, &repository)
            .await
            .unwrap();
        f.svc
            .store
            .clear_after_sweep_tx(&mut cycling, &repository)
            .await
            .unwrap();
        f.svc.sweep_purged(&mut cycling, MRS_PER_FIRE).await.unwrap();
        cycling.commit().await.unwrap();

        assert_eq!(
            tombstone(&p, &repository).await,
            None,
            "the sweep cleared the re-registered tombstone"
        );
        assert_err(
            create.await.unwrap(),
            Status::Unavailable,
            REPOSITORY_PURGING,
            "create across a re-registration",
        );
        assert_eq!(rows_in(&p, &repository).await, 0);
        create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        assert_eq!(
            rows_in(&p, &repository).await,
            1,
            "a create that checks access afresh inserts"
        );
    })
    .await;
}

/// What the test transaction does under the repository's lock while a user sweep waits.
enum Holder {
    SetReviewers,
    Resolve,
}

/// Two purged users: the first commented on and reviews a merge request in the repository, the
/// second authored one there. The test transaction takes the repository's lock as
/// `set_reviewers` or `resolve` does, the sweep waits on it, then the transaction writes the
/// first user's row; the sweep must not hold that row while it waits.
async fn sweep_waits_without_a_cycle(holder: Holder) {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    let mut gone = vec![user(), user()];
    gone.sort();
    with_purge_cleanup(&pool, vec![repository.clone()], gone.clone(), async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repository, "Ann#0001");
        f.authz.grant_write(&gone[0], &repository);
        f.directory.insert(&gone[0], "Gus#0003");
        f.authz.grant_write(&gone[1], &repository);
        f.directory.insert(&gone[1], "Gil#0004");
        let reviewed = create_with(&f, &author, &repository, &target, 0, &["Gus#0003"]).await;
        let said = comment_on(&f, &gone[0], &reviewed.id, "from the first", "")
            .await
            .unwrap();
        create_plain(&f, &gone[1], &repository, &lore_id(), &target)
            .await
            .unwrap();
        user_deleted(&f, &p, &gone[0]).await;
        user_deleted(&f, &p, &gone[1]).await;

        let mut holding = p.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *holding)
            .await
            .unwrap();
        f.svc.store.lock_repository_tx(&mut holding, &repository).await.unwrap();
        let sweeper = f.clone();
        let sp = p.clone();
        let sweeping = tokio::spawn(async move { sweep(&sweeper, &sp, MRS_PER_FIRE).await });
        wait_blocked_by(&p, blocker, &sweeping, "the sweep").await;
        match holder {
            Holder::SetReviewers => f
                .svc
                .store
                .replace_reviewers_tx(&mut holding, &reviewed.id, &[])
                .await
                .unwrap(),
            Holder::Resolve => {
                f.svc
                    .store
                    .resolve_tx(&mut holding, &said.id, &author, "Ann#0001")
                    .await
                    .unwrap();
            }
        }
        holding.commit().await.unwrap();

        assert!(sweeping.await.unwrap() >= 2);
        assert!(user_swept(&p, &gone[0]).await && user_swept(&p, &gone[1]).await);
        assert_eq!(authored(&p, &gone[1]).await, 0);
        let handle: String = sqlx::query_scalar("SELECT author_handle FROM review.comments WHERE id = $1::uuid")
            .bind(&said.id)
            .fetch_one(&p)
            .await
            .unwrap();
        assert_eq!(handle, "", "the sweep cleared the handle after the holder committed");
    })
    .await;
}

#[tokio::test]
async fn a_user_sweep_and_set_reviewers_form_no_wait_cycle() {
    sweep_waits_without_a_cycle(Holder::SetReviewers).await;
}

#[tokio::test]
async fn a_user_sweep_and_resolve_form_no_wait_cycle() {
    sweep_waits_without_a_cycle(Holder::Resolve).await;
}

/// The test transaction is a comment that took the user's lock before the tombstone committed;
/// the sweep waits on that lock, so the comment's handle is cleared. Every write after that is refused.
#[tokio::test]
async fn a_write_by_a_purged_user_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    let gone = user();
    with_purge_cleanup(&pool, vec![repository.clone()], vec![gone.clone()], async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repository, "Ann#0001");
        f.authz.grant_write(&gone, &repository);
        f.directory.insert(&gone, "Gus#0003");
        let open = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();

        let mut writing = p.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *writing)
            .await
            .unwrap();
        assert!(f
            .svc
            .store
            .lock_users_tx(&mut writing, &[&gone])
            .await
            .unwrap()
            .is_empty());
        let new = NewComment {
            merge_request_id: &open.id,
            author_id: &gone,
            author_handle: "Gus#0003",
            body: "in flight",
            file: "",
            line: 0,
            side: "",
            revision: "",
            thread_root: None,
        };
        let late = f.svc.store.insert_comment_tx(&mut writing, &new).await.unwrap();
        user_deleted(&f, &p, &gone).await;
        let sweeper = f.clone();
        let sp = p.clone();
        let sweeping = tokio::spawn(async move { sweep(&sweeper, &sp, MRS_PER_FIRE).await });
        wait_blocked_by(&p, blocker, &sweeping, "the sweep").await;
        writing.commit().await.unwrap();
        sweeping.await.unwrap();
        assert!(user_swept(&p, &gone).await);
        let handle: String = sqlx::query_scalar("SELECT author_handle FROM review.comments WHERE id = $1::uuid")
            .bind(&late.id)
            .fetch_one(&p)
            .await
            .unwrap();
        assert_eq!(handle, "", "a write in flight across the deletion is swept");

        let commented = comment_on(&f, &gone, &open.id, "after", "").await;
        assert_err(commented, Status::NotFound, NO_MERGE_REQUEST, "comment");
        let reviewed = f
            .svc
            .review(
                Identity::user(&gone),
                open.id.clone(),
                "approve".into(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await;
        assert_err(reviewed, Status::NotFound, NO_MERGE_REQUEST, "review");
        assert_err(
            mark(&f, &gone, &open.id, "src/a.rs", &rev('a'), 1).await,
            Status::NotFound,
            NO_MERGE_REQUEST,
            "viewed",
        );
        let created = create_plain(&f, &gone, &repository, &lore_id(), &target).await;
        assert_err(created, Status::NotFound, NO_REPOSITORY, "create");
        let closed = f.svc.close(Identity::user(&gone), open.id.clone()).await;
        assert_err(closed, Status::NotFound, NO_MERGE_REQUEST, "close");
        assert_eq!(
            closed_by(&p, &open.id).await,
            (None, String::new(), false),
            "a refused close writes nothing"
        );
        assert!(events_of(&p, "review.closed", &open.id).await.is_empty());
        let named = f
            .svc
            .set_reviewers(Identity::user(&author), open.id.clone(), vec!["Gus#0003".into()])
            .await;
        assert_err(named, Status::Invalid, UNKNOWN_REVIEWER, "a purged reviewer");
        let comments = count(&p, "SELECT count(*) FROM review.comments WHERE author_id = $1", &gone).await;
        let reviewers = count(&p, "SELECT count(*) FROM review.reviewers WHERE user_id = $1", &gone).await;
        let viewed = count(&p, "SELECT count(*) FROM review.viewed_files WHERE user_id = $1", &gone).await;
        assert_eq!(
            (comments, reviewers, viewed),
            (1, 0, 0),
            "nothing after the sweep is stored"
        );
        assert_eq!(sweep(&f, &p, MRS_PER_FIRE).await, 0);
    })
    .await;
}

/// A purged caller's ready, set_reviewers and edit before the sweep, and reopen and resolve before
/// and after it, are NotFound and write and emit nothing.
#[tokio::test]
async fn writes_by_a_purged_user_are_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    let gone = user();
    with_purge_cleanup(&pool, vec![repository.clone()], vec![gone.clone()], async move {
        let _purges = PURGES.lock().await;
        let author = reader(&f, &repository, "Ann#0001");
        reader(&f, &repository, "Rex#0002");
        f.authz.grant_write(&gone, &repository);
        f.directory.insert(&gone, "Gus#0003");
        let draft = create_with(&f, &gone, &repository, &target, 1, &[]).await;
        let open = create_with(&f, &author, &repository, &target, 0, &[]).await;
        let thread = comment_on(&f, &author, &open.id, "a thread", "").await.unwrap();
        let closed = create_with(&f, &author, &repository, &target, 0, &[]).await;
        f.svc.close(Identity::user(&author), closed.id.clone()).await.unwrap();
        let resolved = |id: String| {
            let p = p.clone();
            async move {
                sqlx::query_scalar::<_, bool>("SELECT resolved FROM review.comments WHERE id = $1::uuid")
                    .bind(id)
                    .fetch_one(&p)
                    .await
                    .unwrap()
            }
        };

        user_deleted(&f, &p, &gone).await;
        let before = (
            f.svc.store.merge_request(&draft.id).await.unwrap(),
            f.svc.store.merge_request(&closed.id).await.unwrap(),
        );
        let ready = f.svc.ready(Identity::user(&gone), draft.id.clone()).await;
        assert_err(ready, Status::NotFound, NO_MERGE_REQUEST, "ready");
        assert_eq!(
            f.svc.store.merge_request(&draft.id).await.unwrap(),
            before.0,
            "a refused ready writes nothing"
        );
        let named = f
            .svc
            .set_reviewers(Identity::user(&gone), draft.id.clone(), vec!["Rex#0002".into()])
            .await;
        assert_err(named, Status::NotFound, NO_MERGE_REQUEST, "set_reviewers");
        let reviewers = count(
            &p,
            "SELECT count(*) FROM review.reviewers WHERE merge_request_id = $1::uuid",
            &draft.id,
        )
        .await;
        assert_eq!(reviewers, 0, "a refused set_reviewers writes nothing");
        let edited = f
            .svc
            .edit(Identity::user(&gone), draft.id.clone(), "Renamed".into(), String::new())
            .await;
        assert_err(edited, Status::NotFound, NO_MERGE_REQUEST, "edit");
        assert_eq!(
            f.svc.store.merge_request(&draft.id).await.unwrap(),
            before.0,
            "a refused edit writes nothing"
        );
        for swept in [false, true] {
            if swept {
                sweep(&f, &p, MRS_PER_FIRE).await;
                assert!(user_swept(&p, &gone).await);
            }
            let reopened = f.svc.reopen(Identity::user(&gone), closed.id.clone()).await;
            assert_err(reopened, Status::NotFound, NO_MERGE_REQUEST, "reopen");
            let resolving = f
                .svc
                .resolve(Identity::user(&gone), open.id.clone(), thread.id.clone())
                .await;
            assert_err(resolving, Status::NotFound, NO_MERGE_REQUEST, "resolve");
            assert!(!resolved(thread.id.clone()).await, "a refused resolve writes nothing");
        }
        assert!(
            before.0.is_some_and(|mr| mr.draft != 0),
            "the draft existed when ready was refused"
        );
        assert_eq!(
            f.svc.store.merge_request(&closed.id).await.unwrap(),
            before.1,
            "a refused reopen writes nothing"
        );
        assert!(events_of(&p, "review.updated", &draft.id).await.is_empty());
        assert!(events_of(&p, "review.reopened", &closed.id).await.is_empty());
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
        f.authz.grant_write(&author, &late);
        let old = create_plain(&f, &author, &early, &lore_id(), &target).await.unwrap();
        create_plain(&f, &author, &late, &lore_id(), &target).await.unwrap();

        repository_changed(&f, &p, &early, lorehubevents::CHANGE_UNREGISTERED).await;
        repository_changed(&f, &p, &early, lorehubevents::CHANGE_REGISTERED).await;
        assert_eq!(tombstone(&p, &early).await, Some((true, false)));
        let refused = create_plain(&f, &author, &early, &lore_id(), &target).await;
        assert_err(
            refused,
            Status::Unavailable,
            REPOSITORY_PURGING,
            "re-registered, not yet swept",
        );

        repository_changed(&f, &p, &late, lorehubevents::CHANGE_UNREGISTERED).await;
        sweep(&f, &p, MRS_PER_FIRE).await;
        assert_eq!(
            tombstone(&p, &early).await,
            None,
            "the sweep clears a re-registered repository's tombstone"
        );
        assert!(
            f.svc.store.merge_request(&old.id).await.unwrap().is_none(),
            "nothing from before the unregister survives"
        );
        create_plain(&f, &author, &early, &lore_id(), &target).await.unwrap();
        assert_eq!(rows_in(&p, &early).await, 1);

        assert_eq!(tombstone(&p, &late).await, Some((false, true)));
        repository_changed(&f, &p, &late, lorehubevents::CHANGE_REGISTERED).await;
        assert_eq!(
            sweep(&f, &p, MRS_PER_FIRE).await,
            1,
            "a swept tombstone marked to clear is pending again"
        );
        assert_eq!(tombstone(&p, &late).await, None);
        create_plain(&f, &author, &late, &lore_id(), &target).await.unwrap();
        assert_eq!(rows_in(&p, &late).await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_user_purge_clears_them_as_comment_resolver() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let p = pool.clone();
    let (gone, kept) = (user(), user());
    with_purge_cleanup(&pool, vec![repository.clone()], vec![gone.clone()], async move {
        let _purges = PURGES.lock().await;
        f.authz.grant_write(&gone, &repository);
        f.directory.insert(&gone, "Gus#0003");
        f.authz.grant_write(&kept, &repository);
        f.directory.insert(&kept, "Kim#0005");
        let author = reader(&f, &repository, "Ann#0001");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        let resolved_by_gone = comment_on(&f, &author, &mr.id, "one", "").await.unwrap();
        let resolved_by_kept = comment_on(&f, &author, &mr.id, "two", "").await.unwrap();
        f.svc
            .resolve(Identity::user(&gone), mr.id.clone(), resolved_by_gone.id.clone())
            .await
            .unwrap();
        f.svc
            .resolve(Identity::user(&kept), mr.id.clone(), resolved_by_kept.id.clone())
            .await
            .unwrap();
        assert_eq!(handle_repositories(&p, &gone).await, 1);

        user_deleted(&f, &p, &gone).await;
        assert!(sweep(&f, &p, MRS_PER_FIRE).await >= 1);
        assert!(user_swept(&p, &gone).await);
        assert_eq!(handle_repositories(&p, &gone).await, 0);

        let cleared: (bool, Option<String>, String) = sqlx::query_as(
            "SELECT resolved, resolved_by_id, resolved_by_handle FROM review.comments WHERE id = $1::uuid",
        )
        .bind(&resolved_by_gone.id)
        .fetch_one(&p)
        .await
        .unwrap();
        assert_eq!(cleared, (true, None, String::new()));

        let preserved: (bool, Option<String>, String) = sqlx::query_as(
            "SELECT resolved, resolved_by_id, resolved_by_handle FROM review.comments WHERE id = $1::uuid",
        )
        .bind(&resolved_by_kept.id)
        .fetch_one(&p)
        .await
        .unwrap();
        assert_eq!(preserved, (true, Some(kept), "Kim#0005".to_string()));

        let view = f
            .svc
            .get(Identity::user(&author), mr.id.clone(), String::new(), 0)
            .await
            .unwrap();
        assert_eq!(view.comments[0].resolved, 1);
        assert_eq!(view.comments[0].resolved_by_handle, "");
        assert_eq!(view.comments[1].resolved_by_handle, "Kim#0005");
    })
    .await;
}
