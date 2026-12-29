use loyaltyapi::{HistoryPage, MovementKind, MyPoints, OrderAnswer, OrderPoints, Standing, WaitingPoints};
use opsapi::Status;
use sqlx::PgConnection;
use storeevents::{PartialRefundOutcome, RefundReason};

use super::{my_history, my_points, order_points};
use crate::earning::on_order_paid;
use crate::settings::Settings;
use crate::test_support::{begin, line, order, part, pay, set, store, uuid, whole};

async fn standing(conn: &mut PgConnection, user: &str) -> Standing {
    my_points(conn, user).await.unwrap().standing.expect("points are on")
}

async fn brings(conn: &mut PgConnection, user: &str, order: &str) -> Option<OrderPoints> {
    order_points(conn, user, order).await.unwrap().points
}

/// The order's points can be used from `days` after today.
async fn usable_in(conn: &mut PgConnection, order: &str, days: i32) -> String {
    sqlx::query_scalar(
        "UPDATE loyalty.orders SET delivered_at = now(), usable_from = (now() AT TIME ZONE 'UTC')::date + $2 \
          WHERE order_id = $1 RETURNING usable_from::text",
    )
    .bind(order)
    .bind(days)
    .fetch_one(conn)
    .await
    .unwrap()
}

/// A movement that belongs to no order.
async fn moved(conn: &mut PgConnection, user: &str, kind: &str, points: i64) {
    sqlx::query(
        "INSERT INTO loyalty.movements (key, user_id, kind, points) VALUES (gen_random_uuid()::text, $1, $2, $3)",
    )
    .bind(user)
    .bind(kind)
    .bind(points)
    .execute(conn)
    .await
    .unwrap();
}

async fn ledger(conn: &mut PgConnection, user: &str) -> i64 {
    sqlx::query_scalar("SELECT COALESCE(sum(points), 0)::bigint FROM loyalty.movements WHERE user_id = $1")
        .bind(user)
        .fetch_one(conn)
        .await
        .unwrap()
}

fn waits(points: i64, day: Option<&String>) -> WaitingPoints {
    WaitingPoints {
        points,
        usable_from: day.cloned(),
    }
}

#[tokio::test]
async fn a_person_without_points_has_zeros_and_the_way_to_the_second_level() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| {
        *s = Settings {
            enabled: true,
            ..Settings::start()
        }
    })
    .await;
    let ann = uuid(&mut tx).await;
    let expected = Standing {
        balance: 0,
        waiting: Vec::new(),
        days_after_delivery: 30,
        levels: Settings::start().levels,
        level: 0,
        year_points: 0,
        to_next_level: Some(1_000),
    };
    assert_eq!(standing(&mut tx, &ann).await, expected);
    assert_eq!(
        my_history(&mut tx, &ann, None, 10).await.unwrap(),
        HistoryPage::default()
    );
}

#[tokio::test]
async fn waiting_points_are_told_by_day_and_make_the_ledger_with_the_balance() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let (ann, bob) = (uuid(&mut tx).await, uuid(&mut tx).await);
    let mut orders = Vec::new();
    for zl in [100, 20, 3, 40, 500, 60] {
        orders.push(pay(&mut tx, &ann, zl).await.0);
    }
    pay(&mut tx, &bob, 7_000).await;
    let today = usable_in(&mut tx, &orders[0], 0).await;
    let later = usable_in(&mut tx, &orders[1], 9).await;
    let tomorrow = usable_in(&mut tx, &orders[2], 1).await;
    usable_in(&mut tx, &orders[3], 9).await;
    // All of it is given back, so no entry of zero points is left of its day.
    usable_in(&mut tx, &orders[4], 5).await;
    whole(&mut tx, &orders[4], RefundReason::Refund).await;
    part(&mut tx, &orders[5], "a", PartialRefundOutcome::Made, 1_000).await;
    moved(&mut tx, &ann, "correction", 5).await;
    moved(&mut tx, &ann, "spent", -30).await;

    let now = standing(&mut tx, &ann).await;
    assert_eq!(now.balance, 75);
    let waiting = [waits(3, Some(&tomorrow)), waits(60, Some(&later)), waits(50, None)];
    assert_eq!(now.waiting, waiting);
    let waiting: i64 = now.waiting.iter().map(|w| w.points).sum();
    assert_eq!(now.balance + waiting, ledger(&mut tx, &ann).await);
    assert_eq!(now.year_points, 213, "neither the correction nor the spending");

    let first = brings(&mut tx, &ann, &orders[0]).await.unwrap();
    assert_eq!((first.usable, first.usable_from), (true, Some(today)));
}

#[tokio::test]
async fn points_taken_back_after_they_were_used_leave_the_balance_below_zero() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let (used, _) = pay(&mut tx, &ann, 600).await;
    let (waiting, _) = pay(&mut tx, &ann, 50).await;
    usable_in(&mut tx, &used, 0).await;
    moved(&mut tx, &ann, "spent", -500).await;
    whole(&mut tx, &used, RefundReason::Refund).await;
    let now = standing(&mut tx, &ann).await;
    assert_eq!((now.balance, now.year_points, now.level), (-500, 50, 0));
    assert_eq!(now.waiting, [waits(50, None)], "waiting points do not hide it");
    assert_eq!(brings(&mut tx, &ann, &waiting).await.unwrap().points, 50);
}

#[tokio::test]
async fn the_level_and_the_way_to_the_next_follow_the_points_of_the_year() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| {
        *s = Settings {
            enabled: true,
            ..Settings::start()
        }
    })
    .await;
    let ann = uuid(&mut tx).await;
    // The rates of the levels make 1600 zł of the second one 2000 points.
    for (zl, level, year, next) in [
        (999, 0, 999, Some(1)),
        (1, 1, 1_000, Some(2_000)),
        (1_600, 2, 3_000, None),
    ] {
        pay(&mut tx, &ann, zl).await;
        let now = standing(&mut tx, &ann).await;
        assert_eq!((now.level, now.year_points, now.to_next_level), (level, year, next));
    }
}

#[tokio::test]
async fn the_history_comes_in_pages_and_holds_only_the_persons_own() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let (ann, bob) = (uuid(&mut tx).await, uuid(&mut tx).await);
    let (paid, _) = pay(&mut tx, &ann, 100).await;
    pay(&mut tx, &bob, 7).await;
    part(&mut tx, &paid, "a", PartialRefundOutcome::Made, 1_000).await;
    part(&mut tx, &paid, "a", PartialRefundOutcome::Failed, 1_000).await;
    moved(&mut tx, &ann, "a kind of later", 5).await;

    let first = my_history(&mut tx, &ann, None, 2).await.unwrap();
    let shown = |page: &HistoryPage| -> Vec<(MovementKind, i64, Option<String>)> {
        page.items
            .iter()
            .map(|m| (m.kind, m.points, m.order_id.clone()))
            .collect()
    };
    let of = Some(paid.clone());
    assert_eq!(
        shown(&first),
        [
            (MovementKind::Other, 5, None),
            (MovementKind::GivenBack, 10, of.clone())
        ]
    );
    let at: bool = sqlx::query_scalar("SELECT $1::text::timestamptz = now()")
        .bind(&first.items[0].at)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(at && first.items[0].at.ends_with('Z'), "{}", first.items[0].at);

    // The next page stays the same when something is added meanwhile, and a full last page has no cursor.
    moved(&mut tx, &ann, "correction", 1).await;
    let before = super::decode_cursor(&first.next_cursor).unwrap();
    assert_eq!(before, first.items[1].id.parse().ok());
    let last = my_history(&mut tx, &ann, before, 2).await.unwrap();
    assert_eq!(
        shown(&last),
        [
            (MovementKind::TakenBack, -10, of.clone()),
            (MovementKind::Earned, 100, of)
        ]
    );
    assert_eq!(last.next_cursor, "");
    let others = my_history(&mut tx, &bob, before, 2).await.unwrap();
    assert!(others.items.iter().all(|m| m.points == 7), "{others:?}");
}

#[test]
fn a_page_has_a_limit() {
    for (asked, given) in [(0, 50), (1, 1), (100, 100), (101, 100), (i64::MAX, 100)] {
        assert_eq!(super::page_limit(asked).unwrap(), given);
    }
}

#[tokio::test]
async fn an_order_tells_what_it_brings_and_what_was_taken_back() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let (paid, _) = pay(&mut tx, &ann, 100).await;
    let days = standing(&mut tx, &ann).await.days_after_delivery;
    let mut expected = OrderPoints {
        points: 100,
        taken_back: 0,
        usable: false,
        usable_from: None,
        days_after_delivery: days,
    };
    assert_eq!(brings(&mut tx, &ann, &paid).await.as_ref(), Some(&expected));
    part(&mut tx, &paid, "a", PartialRefundOutcome::Made, 1_000).await;
    part(&mut tx, &paid, "b", PartialRefundOutcome::Made, 2_000).await;
    part(&mut tx, &paid, "a", PartialRefundOutcome::Failed, 1_000).await;
    expected.usable_from = Some(usable_in(&mut tx, &paid, 1).await);
    (expected.points, expected.taken_back) = (80, 20);
    assert_eq!(brings(&mut tx, &ann, &paid).await.as_ref(), Some(&expected));
    whole(&mut tx, &paid, RefundReason::Refund).await;
    (expected.points, expected.taken_back) = (0, 100);
    assert_eq!(brings(&mut tx, &ann, &paid).await, Some(expected));
}

#[tokio::test]
async fn an_order_of_somebody_else_an_unknown_one_and_one_that_earns_nothing_are_told_alike() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let (ann, bob) = (uuid(&mut tx).await, uuid(&mut tx).await);
    let (of_bob, _) = pay(&mut tx, &bob, 100).await;
    let (small, brought) = pay(&mut tx, &ann, 0).await;
    assert!(brought.is_empty());
    let mut company = order(&mut tx, &ann, vec![line(1, 50_000)]).await;
    company.company_id = Some("a company".into());
    on_order_paid(&mut tx, &company).await.unwrap();
    // Delivered, and the payment is not heard of yet.
    let early = uuid(&mut tx).await;
    sqlx::query("INSERT INTO loyalty.orders (order_id, delivered_at, usable_from) VALUES ($1, now(), now()::date)")
        .bind(&early)
        .execute(&mut *tx)
        .await
        .unwrap();
    let unknown = uuid(&mut tx).await;
    for order in [&of_bob, &small, &company.order_id, &early, &unknown] {
        assert_eq!(brings(&mut tx, &ann, order).await, None);
    }
    assert!(brings(&mut tx, &bob, &of_bob).await.is_some());
}

#[tokio::test]
async fn switched_off_nothing_is_told_and_broken_settings_are_an_error() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let (paid, _) = pay(&mut tx, &ann, 100).await;
    set(&mut tx, |s| s.enabled = false).await;
    assert_eq!(my_points(&mut tx, &ann).await.unwrap(), MyPoints { standing: None });
    assert_eq!(
        my_history(&mut tx, &ann, None, 10).await.unwrap(),
        HistoryPage::default()
    );
    assert_eq!(
        order_points(&mut tx, &ann, &paid).await.unwrap(),
        OrderAnswer { points: None }
    );

    store(&mut tx, &serde_json::json!({"enabled": false})).await;
    assert_eq!(my_points(&mut tx, &ann).await.unwrap_err().status, Status::Internal);
    assert_eq!(
        my_history(&mut tx, &ann, None, 10).await.unwrap_err().status,
        Status::Internal
    );
    assert_eq!(
        order_points(&mut tx, &ann, &paid).await.unwrap_err().status,
        Status::Internal
    );
}
