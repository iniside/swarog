use std::time::Duration;

use bus::{AnyTx, Delivery};
use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::CREATE_PROJECT;

use crate::purge::{on_fired, on_user_deleted, sweep_tx};
use crate::service::USER_PURGED;
use crate::store;
use crate::test_support::{assert_refused, fixture, ALICE, BOB};

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

async fn user_deleted(pool: &PgPool, user_id: &str) {
    let mut tx = pool.begin().await.unwrap();
    let event = accountsevents::UserDeleted {
        user_id: user_id.to_string(),
        handle: "Gone#0000".to_string(),
    };
    on_user_deleted(
        Delivery {
            event_id: "tracker-test",
            tx: AnyTx::new(&mut *tx),
        },
        event,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn fired(pool: &PgPool, name: &str) {
    let mut tx = pool.begin().await.unwrap();
    let event = schedulerevents::Fired { name: name.to_string() };
    on_fired(
        Delivery {
            event_id: "tracker-test",
            tx: AnyTx::new(&mut *tx),
        },
        event,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn sweep(pool: &PgPool, per_fire: i64) -> i64 {
    let mut tx = pool.begin().await.unwrap();
    let deleted = sweep_tx(&mut tx, per_fire).await.unwrap();
    tx.commit().await.unwrap();
    deleted
}

/// `Some(swept)` of `user_id`'s tombstone.
async fn tombstone(pool: &PgPool, user_id: &str) -> Option<bool> {
    sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM tracker.purged_users WHERE user_id = $1::uuid")
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_deleted_users_create_is_refused_and_leaves_no_row() {
    let f = fixture().await;
    let pool = pool().await;
    user_deleted(&pool, ALICE).await;
    assert_refused(f.create(ALICE, "GONE", false).await, Status::Forbidden, USER_PURGED);
    assert_eq!(f.row("GONE").await, None);
}

#[tokio::test]
async fn a_grant_answered_after_the_deletion_leaves_the_row_pending_for_the_sweep() {
    let f = fixture().await;
    let pool = pool().await;
    let row = f.pending("LATE", false).await;
    user_deleted(&pool, ALICE).await;
    assert_eq!(store::mark_granted(&f.pipe, &row.id).await.unwrap(), None);
    assert!(!f.row("LATE").await.unwrap().granted);
    assert_refused(f.create(ALICE, "LATE", false).await, Status::Forbidden, USER_PURGED);
    fired(&pool, schedulerevents::schedule_names::USER_PURGE).await;
    assert_eq!(f.row("LATE").await, None);
}

#[tokio::test]
async fn the_user_purge_fire_deletes_only_the_deleted_users_pending_rows() {
    let f = fixture().await;
    let pool = pool().await;
    f.create(ALICE, "KEPT", false).await.unwrap();
    f.pending("PEND", false).await;
    f.authz.holds_globally(BOB, &[CREATE_PROJECT]);
    f.authz
        .grant_answers
        .lock()
        .unwrap()
        .push(Error::unavailable("authz down"));
    f.create(BOB, "OTHER", false).await.unwrap_err();
    user_deleted(&pool, ALICE).await;

    fired(&pool, "another-schedule").await;
    assert!(f.row("PEND").await.is_some());
    assert_eq!(tombstone(&pool, ALICE).await, Some(false));

    fired(&pool, schedulerevents::schedule_names::USER_PURGE).await;
    assert_eq!(f.row("PEND").await, None);
    assert!(f.row("KEPT").await.unwrap().granted);
    assert!(!f.row("OTHER").await.unwrap().granted);
    assert_eq!(tombstone(&pool, ALICE).await, Some(true));
}

#[tokio::test]
async fn a_fire_deletes_at_most_per_fire_rows_and_stamps_the_tombstone_once_none_is_left() {
    let f = fixture().await;
    let pool = pool().await;
    f.pending("ONE", false).await;
    f.pending("TWO", false).await;
    user_deleted(&pool, ALICE).await;
    assert_eq!(sweep(&pool, 1).await, 1);
    assert_eq!(tombstone(&pool, ALICE).await, Some(false));
    assert_eq!(sweep(&pool, 1).await, 1);
    assert_eq!(tombstone(&pool, ALICE).await, Some(true));
    assert_eq!(sweep(&pool, 1).await, 0);
    assert_eq!((f.row("ONE").await, f.row("TWO").await), (None, None));
}

#[tokio::test]
async fn a_redelivered_deletion_keeps_the_swept_tombstone_and_the_refusal() {
    let f = fixture().await;
    let pool = pool().await;
    f.pending("REDO", false).await;
    user_deleted(&pool, ALICE).await;
    user_deleted(&pool, ALICE).await;
    assert_eq!(sweep(&pool, 64).await, 1);
    user_deleted(&pool, ALICE).await;
    assert_eq!(tombstone(&pool, ALICE).await, Some(true));
    assert_eq!(sweep(&pool, 64).await, 0);
    assert_refused(f.create(ALICE, "REDO", false).await, Status::Forbidden, USER_PURGED);
}

#[tokio::test]
async fn a_create_waits_for_a_sweep_holding_the_users_lock_and_then_sees_the_tombstone() {
    let f = fixture().await;
    let pool = pool().await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(ALICE)
        .execute(&mut *tx)
        .await
        .unwrap();
    sweep_tx(&mut tx, 64).await.unwrap();
    let create = f.create(ALICE, "RACE", false);
    tokio::pin!(create);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut create)
            .await
            .is_err(),
        "the create waits for the lock"
    );
    tx.commit().await.unwrap();
    assert_refused(create.await, Status::Forbidden, USER_PURGED);
    assert_eq!(f.row("RACE").await, None);
}
