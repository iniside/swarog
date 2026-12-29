use shippingevents::{Status, StatusChanged};
use sqlx::PgConnection;
use storeevents::{PartialRefundOutcome::Made, RefundReason::Refund};
use testdb::test_pool;

use super::{clear_points, purge_user};
use crate::earning::{on_order_paid, on_status_changed};
use crate::test_support::{begin, line, order, part, pay, points, row, set, uuid, whole};

/// The mark waits for a writer that holds the account's lock and is there once, however often the event comes.
#[tokio::test]
async fn a_deleted_account_is_marked_once_and_under_its_lock() {
    let Some(pool) = test_pool().await else { return };
    for _ in 0..2 {
        crate::schema::ddl(&pool).run().await.unwrap();
    }
    let user: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&pool)
        .await
        .unwrap();

    let mut writer = pool.begin().await.unwrap();
    sqlx::query("SELECT loyalty.lock_user($1)")
        .bind(&user)
        .execute(&mut *writer)
        .await
        .unwrap();
    let mut deletion = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL lock_timeout = '200ms'")
        .execute(&mut *deletion)
        .await
        .unwrap();
    assert!(purge_user(&mut deletion, &user).await.is_err(), "the lock is held");
    deletion.rollback().await.unwrap();
    writer.commit().await.unwrap();

    for _ in 0..2 {
        let mut deletion = pool.begin().await.unwrap();
        purge_user(&mut deletion, &user).await.unwrap();
        deletion.commit().await.unwrap();
    }
    let marks: i64 = sqlx::query_scalar("SELECT count(*) FROM loyalty.purged_users WHERE user_id = $1")
        .bind(&user)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(marks, 1);
}

const CLOSED: (Option<String>, Option<i64>, Option<i64>, bool, bool) = (None, None, None, true, true);

async fn parts(conn: &mut PgConnection, order: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM loyalty.partial_refunds WHERE order_id = $1")
        .bind(order)
        .fetch_one(conn)
        .await
        .unwrap()
}

async fn movements_of(conn: &mut PgConnection, user: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM loyalty.movements WHERE user_id = $1")
        .bind(user)
        .fetch_one(conn)
        .await
        .unwrap()
}

/// With the mark planted by the older subscription first, and without it.
#[tokio::test]
async fn a_deletion_clears_the_points_and_later_news_find_the_order_closed() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let bob = uuid(&mut tx).await;
    let (other, _) = pay(&mut tx, &bob, 10).await;
    part(&mut tx, &other, "1", Made, 500).await;
    for marked_before in [true, false] {
        let ann = uuid(&mut tx).await;
        let (id, _) = pay(&mut tx, &ann, 100).await;
        part(&mut tx, &id, "1", Made, 3_000).await;
        if marked_before {
            purge_user(&mut tx, &ann).await.unwrap();
        }
        for _ in 0..2 {
            clear_points(&mut tx, &ann).await.unwrap();
        }
        part(&mut tx, &id, "1", Made, 3_000).await;
        part(&mut tx, &id, "2", Made, 3_000).await;
        whole(&mut tx, &id, Refund).await;
        let delivered = StatusChanged {
            order_id: id.clone(),
            user_id: ann.clone(),
            status: Status::Delivered,
            tracking: String::new(),
        };
        on_status_changed(&mut tx, &delivered).await.unwrap();
        assert_eq!(row(&mut tx, &id).await, CLOSED);
        assert_eq!(parts(&mut tx, &id).await, 0);
        assert_eq!(movements_of(&mut tx, &ann).await, 0);
        // The clearing alone leaves the mark as well.
        assert_eq!(pay(&mut tx, &ann, 100).await.1, [0; 0]);
    }
    assert_eq!(points(&mut tx, &other).await, [10, -5]);
    assert_eq!(parts(&mut tx, &other).await, 1);
}

#[tokio::test]
async fn a_payment_after_the_deletion_closes_the_order_a_refund_opened() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let paid = order(&mut tx, &ann, vec![line(1, 10_000)]).await;
    part(&mut tx, &paid.order_id, "1", Made, 3_000).await;
    whole(&mut tx, &paid.order_id, Refund).await;
    clear_points(&mut tx, &ann).await.unwrap();
    assert_eq!(parts(&mut tx, &paid.order_id).await, 1, "nobody knows yet whose it is");
    on_order_paid(&mut tx, &paid).await.unwrap();
    assert_eq!(row(&mut tx, &paid.order_id).await, CLOSED);
    assert_eq!(parts(&mut tx, &paid.order_id).await, 0);
    assert_eq!(movements_of(&mut tx, &ann).await, 0);
}

/// The deletion waits for a refund that holds the order and then deletes what it wrote.
#[tokio::test]
async fn a_deletion_and_a_refund_at_once_leave_nothing() {
    let Some(pool) = test_pool().await else { return };
    crate::schema::ddl(&pool).run().await.unwrap();
    let mut setup = pool.begin().await.unwrap();
    let (ann, id) = (uuid(&mut setup).await, uuid(&mut setup).await);
    // Not by a payment: that needs the settings, which all tests share.
    sqlx::query(
        "INSERT INTO loyalty.orders (order_id, user_id, paid_at, goods_amount, points_per_100_zl) \
         VALUES ($1, $2, now(), 10000, 100)",
    )
    .bind(&id)
    .bind(&ann)
    .execute(&mut *setup)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO loyalty.movements (key, user_id, kind, points, order_id, level_at) \
         VALUES ('earned/' || $1, $2, 'earned', 100, $1, now())",
    )
    .bind(&id)
    .bind(&ann)
    .execute(&mut *setup)
    .await
    .unwrap();
    setup.commit().await.unwrap();

    let Some(mut refund) = begin().await else { return };
    let Some(mut deletion) = begin().await else { return };
    part(&mut refund, &id, "1", Made, 3_000).await;
    assert_eq!(points(&mut refund, &id).await, [100, -30]);
    let (cleared, ()) = tokio::join!(clear_points(&mut deletion, &ann), async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        refund.commit().await.unwrap();
    });
    cleared.unwrap();
    assert_eq!(movements_of(&mut deletion, &ann).await, 0);
    assert_eq!(parts(&mut deletion, &id).await, 0);
    assert_eq!(row(&mut deletion, &id).await, CLOSED);
    sqlx::query("DELETE FROM loyalty.orders WHERE order_id = $1")
        .bind(&id)
        .execute(&mut *deletion)
        .await
        .unwrap();
    deletion.commit().await.unwrap();
}
