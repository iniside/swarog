use std::time::Duration;

use sqlx::PgConnection;
use storeevents::{PartialRefundOutcome, RefundReason};
use testdb::test_pool;

use crate::earning::on_order_paid;
use crate::test_support::{
    begin, line, order, part, part_with_extras, part_with_share, pay, points, row, set, uuid, whole,
};
use PartialRefundOutcome::{Failed, Made};

async fn year_points(conn: &mut PgConnection, user: &str) -> i64 {
    sqlx::query_scalar("SELECT loyalty.year_points($1, now())")
        .bind(user)
        .fetch_one(conn)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_whole_refund_and_a_chargeback_take_everything_back_once() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    for reasons in [
        [RefundReason::Refund, RefundReason::Refund, RefundReason::Chargeback],
        [RefundReason::Chargeback, RefundReason::Refund, RefundReason::Chargeback],
    ] {
        let (order, _) = pay(&mut tx, &ann, 199).await;
        for reason in reasons {
            whole(&mut tx, &order, reason).await;
        }
        assert_eq!(points(&mut tx, &order).await, [199, -199]);
        // Final: a part that failed gives nothing back.
        part(&mut tx, &order, "a part", Failed, 5_000).await;
        assert_eq!(points(&mut tx, &order).await, [199, -199]);
    }
}

/// Rounded for the customer over what is given back together, so the parts add up to the whole.
#[tokio::test]
async fn parts_take_back_whole_zl_of_their_sum() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| {
        s.enabled = true;
        s.levels[0].points_per_100_zl = 125;
    })
    .await;
    let ann = uuid(&mut tx).await;
    // 199.99 zł at 1.25: 248 points.
    let paid = order(&mut tx, &ann, vec![line(1, 19_999)]).await;
    on_order_paid(&mut tx, &paid).await.unwrap();
    let id = &paid.order_id;
    for (refund, amount, after) in [
        ("1", 50, vec![248]),
        ("2", 49, vec![248]),
        ("3", 1, vec![248, -1]),
        ("4", 9_900, vec![248, -1, -124]),
        ("5", 9_999, vec![248, -1, -124, -123]),
    ] {
        part(&mut tx, id, refund, Made, amount).await;
        assert_eq!(points(&mut tx, id).await, after, "part {refund}");
    }
    whole(&mut tx, id, RefundReason::Refund).await;
    assert_eq!(points(&mut tx, id).await.iter().sum::<i64>(), 0);
}

/// A part without named pieces can hold the price of the delivery.
#[tokio::test]
async fn more_than_the_goods_leaves_zero_points_and_not_less() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let (order, _) = pay(&mut tx, &ann, 100).await;
    part(&mut tx, &order, "1", Made, 6_000).await;
    part(&mut tx, &order, "2", Made, 5_900).await;
    assert_eq!(points(&mut tx, &order).await, [100, -60, -40]);
    part(&mut tx, &order, "2", Failed, 5_900).await;
    assert_eq!(points(&mut tx, &order).await, [100, -60, -40, 40]);
    part(&mut tx, &order, "3", Made, i64::MAX).await;
    part(&mut tx, &order, "4", Made, i64::MAX).await;
    assert_eq!(points(&mut tx, &order).await, [100, -60, -40, 40, -40]);
}

#[tokio::test]
async fn a_part_made_failed_and_made_again_follows_its_last_outcome() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let (order, _) = pay(&mut tx, &ann, 100).await;
    for outcome in [Failed, Made, Made, Failed, Failed, Made, Made] {
        part(&mut tx, &order, "1", outcome, 5_000).await;
    }
    assert_eq!(points(&mut tx, &order).await, [100, -50, 50, -50]);
    let kinds: Vec<String> = sqlx::query_scalar("SELECT kind FROM loyalty.movements WHERE order_id = $1 ORDER BY id")
        .bind(&order)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    assert_eq!(kinds, ["earned", "taken_back", "given_back", "taken_back"]);
}

#[tokio::test]
async fn the_part_for_extras_takes_no_points_back() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let (order, _) = pay(&mut tx, &ann, 100).await;
    part_with_extras(&mut tx, &order, "wrap", Made, [900, 900], None).await;
    assert_eq!(points(&mut tx, &order).await, [100]);
    for _ in 0..2 {
        part_with_extras(&mut tx, &order, "1", Made, [5_900, 900], Some([3_000, 200])).await;
    }
    assert_eq!(points(&mut tx, &order).await, [100, -50]);
    part_with_extras(&mut tx, &order, "1", Failed, [5_900, 900], Some([3_000, 200])).await;
    assert_eq!(
        points(&mut tx, &order).await,
        [100, -50, 22],
        "28 zł of goods stay on the card"
    );
}

#[tokio::test]
async fn the_share_that_stays_on_a_gift_card_keeps_its_points_taken_back() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let (order, _) = pay(&mut tx, &ann, 100).await;
    for outcome in [Made, Failed, Failed] {
        part_with_share(&mut tx, &order, "1", outcome, 5_000, Some(2_000)).await;
    }
    assert_eq!(points(&mut tx, &order).await, [100, -50, 30]);
    // The rest is given back by a refund of its own, and the first one is made after all.
    part(&mut tx, &order, "2", Made, 3_000).await;
    assert_eq!(points(&mut tx, &order).await, [100, -50, 30, -30]);
    part_with_share(&mut tx, &order, "1", Made, 5_000, Some(2_000)).await;
    assert_eq!(points(&mut tx, &order).await.iter().sum::<i64>(), 20);

    let (delivery, _) = pay(&mut tx, &ann, 100).await;
    part_with_share(&mut tx, &delivery, "1", Failed, 5_000, Some(0)).await;
    assert_eq!(
        points(&mut tx, &delivery).await,
        [100],
        "only the delivery stays on the card"
    );
}

#[tokio::test]
async fn refunds_heard_before_the_payment_count_when_it_comes() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let mut paid = Vec::new();
    for _ in 0..3 {
        paid.push(order(&mut tx, &ann, vec![line(1, 10_000)]).await);
    }
    part(&mut tx, &paid[0].order_id, "1", Made, 3_000).await;
    part(&mut tx, &paid[0].order_id, "2", Made, 1_000).await;
    part(&mut tx, &paid[1].order_id, "1", Made, 3_000).await;
    part(&mut tx, &paid[1].order_id, "1", Failed, 3_000).await;
    whole(&mut tx, &paid[2].order_id, RefundReason::Refund).await;
    for (paid, after) in paid.iter().zip([vec![100, -40], vec![100], vec![100, -100]]) {
        assert!(points(&mut tx, &paid.order_id).await.is_empty());
        for _ in 0..2 {
            on_order_paid(&mut tx, paid).await.unwrap();
        }
        assert_eq!(points(&mut tx, &paid.order_id).await, after);
    }
}

/// Used points do not stop it, nor does the switch; an order that earned nothing has nothing to take.
#[tokio::test]
async fn points_are_taken_back_after_they_were_used_and_while_switched_off() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let (order, _) = pay(&mut tx, &ann, 100).await;
    sqlx::query("UPDATE loyalty.orders SET delivered_at = now(), usable_from = '2026-01-01' WHERE order_id = $1")
        .bind(&order)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO loyalty.movements (key, user_id, kind, points) VALUES ('spent/' || $1, $1, 'spent', -80)")
        .bind(&ann)
        .execute(&mut *tx)
        .await
        .unwrap();
    set(&mut tx, |s| s.enabled = false).await;
    part(&mut tx, &order, "1", Made, 5_000).await;
    whole(&mut tx, &order, RefundReason::Chargeback).await;
    let balance: i64 = sqlx::query_scalar("SELECT sum(points)::bigint FROM loyalty.movements WHERE user_id = $1")
        .bind(&ann)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(balance, -80);

    let (unearned, _) = pay(&mut tx, &ann, 100).await;
    whole(&mut tx, &unearned, RefundReason::Refund).await;
    assert!(points(&mut tx, &unearned).await.is_empty());
}

#[tokio::test]
async fn a_later_order_keeps_its_rate_and_a_taking_back_counts_at_the_date_of_its_order() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let (first, _) = pay(&mut tx, &ann, 1_000).await;
    let (second, brought) = pay(&mut tx, &ann, 100).await;
    assert_eq!(brought, [125]);
    whole(&mut tx, &first, RefundReason::Refund).await;
    assert_eq!(points(&mut tx, &second).await, [125]);
    assert_eq!(row(&mut tx, &second).await.2, Some(125));
    part(&mut tx, &second, "1", Made, 5_000).await;
    assert_eq!(points(&mut tx, &second).await, [125, -62], "at the rate of the order");
    assert_eq!(year_points(&mut tx, &ann).await, 63);
    assert_eq!(pay(&mut tx, &ann, 100).await.1, [100], "the level fell");

    let bob = uuid(&mut tx).await;
    let (old, _) = pay(&mut tx, &bob, 500).await;
    sqlx::query("UPDATE loyalty.movements SET level_at = now() - interval '13 months' WHERE order_id = $1")
        .bind(&old)
        .execute(&mut *tx)
        .await
        .unwrap();
    pay(&mut tx, &bob, 70).await;
    whole(&mut tx, &old, RefundReason::Refund).await;
    assert_eq!(year_points(&mut tx, &bob).await, 70);
}

/// The payment waits for the row the refund opened and then sees the refund.
#[tokio::test]
async fn a_payment_and_a_refund_at_once_do_not_miss_each_other() {
    let Some(mut payment) = begin().await else { return };
    let Some(mut refund) = begin().await else { return };
    let ann = uuid(&mut refund).await;
    let paid = order(&mut refund, &ann, vec![line(1, 10_000)]).await;
    part(&mut refund, &paid.order_id, "1", Made, 3_000).await;
    set(&mut payment, |s| s.enabled = true).await;
    let (heard, ()) = tokio::join!(on_order_paid(&mut payment, &paid), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        refund.commit().await.unwrap();
    });
    heard.unwrap();
    assert_eq!(points(&mut payment, &paid.order_id).await, [100, -30]);
    payment.rollback().await.unwrap();

    let Some(pool) = test_pool().await else { return };
    for table in ["partial_refunds", "orders"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM loyalty.{table} WHERE order_id = $1"
        )))
        .bind(&paid.order_id)
        .execute(&pool)
        .await
        .unwrap();
    }
}
