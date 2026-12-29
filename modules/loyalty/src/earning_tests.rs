use shippingevents::{Status, StatusChanged};
use sqlx::{PgConnection, Postgres, Transaction};
use storeevents::{Delivery, Line, OrderPaid};
use testdb::test_pool;

use super::{on_order_paid, on_status_changed, points_for};
use crate::settings::{self, Settings};

/// Everything happens in one transaction that is never committed: the settings are shared by all tests.
async fn begin() -> Option<Transaction<'static, Postgres>> {
    let pool = test_pool().await?;
    crate::schema::ddl(&pool).run().await.unwrap();
    Some(pool.begin().await.unwrap())
}

async fn set(conn: &mut PgConnection, change: impl FnOnce(&mut Settings)) {
    let mut settings = settings::load(conn).await.unwrap();
    change(&mut settings);
    store(conn, &serde_json::to_value(settings).unwrap()).await;
}

async fn store(conn: &mut PgConnection, value: &serde_json::Value) {
    sqlx::query(
        "INSERT INTO loyalty.settings (name, value, updated_by) VALUES ($1, $2::jsonb, 'test') \
         ON CONFLICT (name) DO UPDATE SET value = EXCLUDED.value, version = settings.version + 1",
    )
    .bind(settings::NAME)
    .bind(value.to_string())
    .execute(conn)
    .await
    .unwrap();
}

async fn uuid(conn: &mut PgConnection) -> String {
    sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(conn)
        .await
        .unwrap()
}

fn line(quantity: i64, unit_price: i64) -> Line {
    Line {
        index: 0,
        product_id: "a product".into(),
        kind: "physical".into(),
        source: "erp".into(),
        external_ref: "SKU-1".into(),
        quantity,
        unit_price,
    }
}

async fn order(conn: &mut PgConnection, user: &str, lines: Vec<Line>) -> OrderPaid {
    let goods: i64 = lines.iter().map(|l| l.quantity * l.unit_price).sum();
    OrderPaid {
        order_id: uuid(conn).await,
        user_id: user.into(),
        currency: "PLN".into(),
        total: goods + 1_900,
        lines,
        delivery: Some(Delivery {
            key: "courier".into(),
            title: "Kurier".into(),
            price: 1_900,
            erp_ref: None,
        }),
        company_id: None,
    }
}

/// An order of `zl` zł is paid; its points.
async fn pay(conn: &mut PgConnection, user: &str, zl: i64) -> (String, Vec<i64>) {
    let paid = order(conn, user, vec![line(1, zl * 100)]).await;
    on_order_paid(conn, &paid).await.unwrap();
    let points = points(conn, &paid.order_id).await;
    (paid.order_id, points)
}

async fn points(conn: &mut PgConnection, order: &str) -> Vec<i64> {
    sqlx::query_scalar("SELECT points FROM loyalty.movements WHERE order_id = $1 ORDER BY id")
        .bind(order)
        .fetch_all(conn)
        .await
        .unwrap()
}

/// The person, the amount, the rate, whether it is paid and whether it is closed.
async fn row(conn: &mut PgConnection, order: &str) -> (Option<String>, Option<i64>, Option<i64>, bool, bool) {
    sqlx::query_as(
        "SELECT user_id, goods_amount, points_per_100_zl, paid_at IS NOT NULL, closed_at IS NOT NULL \
           FROM loyalty.orders WHERE order_id = $1",
    )
    .bind(order)
    .fetch_one(conn)
    .await
    .unwrap()
}

async fn news(conn: &mut PgConnection, order: &str, status: Status) {
    let e = StatusChanged {
        order_id: order.into(),
        user_id: "somebody".into(),
        status,
        tracking: String::new(),
    };
    on_status_changed(conn, &e).await.unwrap();
}

/// How many days after the delivery the points can be used; `None` before the delivery.
async fn waits(conn: &mut PgConnection, order: &str) -> Option<i32> {
    sqlx::query_scalar(
        "SELECT usable_from - (delivered_at AT TIME ZONE 'UTC')::date FROM loyalty.orders WHERE order_id = $1",
    )
    .bind(order)
    .fetch_one(conn)
    .await
    .unwrap()
}

#[test]
fn points_are_for_whole_zl_and_rounded_down() {
    for (amount, rate, points) in [
        (99, 100, 0),
        (100, 100, 1),
        (19_999, 100, 199),
        (19_999, 125, 248),
        (300, 150, 4),
        (100, 50, 0),
        (100_000, 0, 0),
    ] {
        assert_eq!(points_for(amount, rate).unwrap(), points, "{amount} at {rate}");
    }
}

/// A guest is a user like any other, so the event tells nothing of it.
#[tokio::test]
async fn a_paid_order_earns_once_for_its_lines_together_without_the_delivery() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let guest = uuid(&mut tx).await;
    // 2 * 10.60 + 5.90 = 27.10 zł; line by line it would be 26.
    let paid = order(&mut tx, &guest, vec![line(2, 1_060), line(1, 590)]).await;
    for _ in 0..2 {
        on_order_paid(&mut tx, &paid).await.unwrap();
    }
    assert_eq!(points(&mut tx, &paid.order_id).await, [27]);
    let kept = row(&mut tx, &paid.order_id).await;
    assert_eq!(kept, (Some(guest.clone()), Some(2_710), Some(100), true, false));

    let small = order(&mut tx, &guest, vec![line(1, 99)]).await;
    on_order_paid(&mut tx, &small).await.unwrap();
    assert!(points(&mut tx, &small.order_id).await.is_empty());
}

#[tokio::test]
async fn a_company_another_currency_and_a_deleted_account_leave_a_row_that_earns_nothing() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let mut company = order(&mut tx, &ann, vec![line(1, 50_000)]).await;
    company.company_id = Some("a company".into());
    let mut euro = order(&mut tx, &ann, vec![line(1, 50_000)]).await;
    euro.currency = "EUR".into();
    for paid in [&company, &euro] {
        on_order_paid(&mut tx, paid).await.unwrap();
        assert!(points(&mut tx, &paid.order_id).await.is_empty());
        let kept = row(&mut tx, &paid.order_id).await;
        assert_eq!(kept, (Some(ann.clone()), None, None, true, false));
    }

    crate::purge::purge_user(&mut tx, &ann).await.unwrap();
    let late = order(&mut tx, &ann, vec![line(1, 50_000)]).await;
    let delivered = order(&mut tx, &ann, vec![line(1, 50_000)]).await;
    news(&mut tx, &delivered.order_id, Status::Delivered).await;
    for paid in [&late, &delivered] {
        on_order_paid(&mut tx, paid).await.unwrap();
        assert!(points(&mut tx, &paid.order_id).await.is_empty());
        assert_eq!(row(&mut tx, &paid.order_id).await, (None, None, None, true, true));
    }
}

/// The level is what the person had before the order, and an older order keeps its rate.
#[tokio::test]
async fn each_level_has_its_rate_and_only_the_last_12_months_count() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let (first, brought) = pay(&mut tx, &ann, 999).await;
    assert_eq!(brought, [999]);
    assert_eq!(pay(&mut tx, &ann, 1).await.1, [1], "999 points are the first level");
    assert_eq!(pay(&mut tx, &ann, 1_599).await.1, [1_998], "1000 are the second");
    assert_eq!(pay(&mut tx, &ann, 2).await.1, [2], "2998 are still the second");
    assert_eq!(pay(&mut tx, &ann, 100).await.1, [150], "3000 are the third");
    assert_eq!(row(&mut tx, &first).await.2, Some(100));
    let bob = uuid(&mut tx).await;
    assert_eq!(pay(&mut tx, &bob, 100).await.1, [100], "the points of another person");

    // Neither counts towards a level: a correction, and points from 12 months ago to the second.
    sqlx::query(
        "INSERT INTO loyalty.movements (key, user_id, kind, points, reason, made_by) \
         VALUES ('correction/' || $1, $1, 'correction', 5000, 'a gift', 'an operator')",
    )
    .bind(&bob)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(pay(&mut tx, &bob, 900).await.1, [900]);
    for (ago, rate) in [("12 months", 100), ("12 months -1 second", 125)] {
        sqlx::query(
            "UPDATE loyalty.movements SET level_at = ((now() AT TIME ZONE 'UTC') - $2::interval) AT TIME ZONE 'UTC' \
              WHERE user_id = $1 AND kind = 'earned'",
        )
        .bind(&bob)
        .bind(ago)
        .execute(&mut *tx)
        .await
        .unwrap();
        let (order, _) = pay(&mut tx, &bob, 0).await;
        assert_eq!(row(&mut tx, &order).await.2, Some(rate), "{ago}");
    }
}

#[tokio::test]
async fn points_wait_for_the_delivery_and_the_days_of_that_moment() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| s.enabled = true).await;
    let ann = uuid(&mut tx).await;
    let (sent, _) = pay(&mut tx, &ann, 10).await;
    for status in [Status::Awaiting, Status::Shipped, Status::Cancelled] {
        news(&mut tx, &sent, status).await;
    }
    assert_eq!(waits(&mut tx, &sent).await, None);
    news(&mut tx, &sent, Status::Delivered).await;
    assert_eq!(waits(&mut tx, &sent).await, Some(31));

    // Heard before the payment, with other days, and while points are switched off.
    set(&mut tx, |s| s.days_after_delivery = 0).await;
    let early = order(&mut tx, &ann, vec![line(1, 1_000)]).await;
    news(&mut tx, &early.order_id, Status::Delivered).await;
    assert_eq!(row(&mut tx, &early.order_id).await, (None, None, None, false, false));
    set(&mut tx, |s| s.days_after_delivery = 7).await;
    on_order_paid(&mut tx, &early).await.unwrap();
    assert_eq!(points(&mut tx, &early.order_id).await, [10]);
    for order in [&sent, &early.order_id] {
        news(&mut tx, order, Status::Delivered).await;
    }
    assert_eq!(waits(&mut tx, &early.order_id).await, Some(0));
    assert_eq!(waits(&mut tx, &sent).await, Some(31), "the day is kept");

    let (last, _) = pay(&mut tx, &ann, 10).await;
    set(&mut tx, |s| s.enabled = false).await;
    news(&mut tx, &last, Status::Delivered).await;
    assert_eq!(waits(&mut tx, &last).await, Some(8));
}

/// The day is of UTC, whatever the zone of the session.
#[tokio::test]
async fn points_are_usable_when_the_last_day_has_ended_in_utc() {
    let Some(mut tx) = begin().await else { return };
    sqlx::query("SET LOCAL timezone = 'Pacific/Auckland'")
        .execute(&mut *tx)
        .await
        .unwrap();
    for (delivered, days, at, usable) in [
        ("2026-03-01 23:59:59Z", 30, "2026-03-31 23:59:59Z", false),
        ("2026-03-01 23:59:59Z", 30, "2026-04-01 00:00:00Z", true),
        ("2026-03-01 00:00:00Z", 1, "2026-03-02 23:59:59Z", false),
        ("2026-03-01 00:00:00Z", 1, "2026-03-03 00:00:00Z", true),
        ("2026-03-01 23:59:59Z", 0, "2026-03-01 23:59:59Z", true),
    ] {
        let answer: bool = sqlx::query_scalar(
            "SELECT loyalty.is_usable(loyalty.usable_from($1::text::timestamptz, $2), $3::text::timestamptz)",
        )
        .bind(delivered)
        .bind(i64::from(days))
        .bind(at)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(answer, usable, "{delivered} and {days} days, at {at}");
    }
    let waiting: bool = sqlx::query_scalar("SELECT loyalty.is_usable(NULL, now())")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(!waiting, "not delivered");
}

#[tokio::test]
async fn an_order_heard_while_switched_off_earns_nothing_later_either() {
    let Some(mut tx) = begin().await else { return };
    set(&mut tx, |s| *s = Settings::start()).await;
    let ann = uuid(&mut tx).await;
    let old = order(&mut tx, &ann, vec![line(1, 200_000)]).await;
    on_order_paid(&mut tx, &old).await.unwrap();
    set(&mut tx, |s| s.enabled = true).await;
    on_order_paid(&mut tx, &old).await.unwrap();
    assert!(points(&mut tx, &old.order_id).await.is_empty());
    assert_eq!(
        row(&mut tx, &old.order_id).await,
        (Some(ann.clone()), None, None, true, false)
    );
    assert_eq!(pay(&mut tx, &ann, 100).await.1, [100]);
}

/// Without the lock two orders paid at once would both take the rate from before the other.
#[tokio::test]
async fn a_payment_waits_for_the_lock_of_the_person() {
    let Some(mut other) = begin().await else { return };
    let Some(mut tx) = begin().await else { return };
    let ann = uuid(&mut tx).await;
    sqlx::query("SELECT loyalty.lock_user($1)")
        .bind(&ann)
        .execute(&mut *other)
        .await
        .unwrap();
    let paid = order(&mut tx, &ann, vec![line(1, 1_000)]).await;
    sqlx::query("SET LOCAL lock_timeout = '200ms'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(on_order_paid(&mut tx, &paid).await.is_err());
}

#[tokio::test]
async fn settings_that_make_no_sense_stop_the_order_and_are_not_switched_off() {
    let Some(mut tx) = begin().await else { return };
    assert_eq!(Settings::start().check(), Ok(()));
    let ann = uuid(&mut tx).await;
    let paid = order(&mut tx, &ann, vec![line(1, 1_000)]).await;
    let broken: [fn(&mut Settings); 6] = [
        |s| s.days_after_delivery = -1,
        |s| s.days_after_delivery = i64::MAX,
        |s| s.levels.clear(),
        |s| s.levels[0].from_points = 1,
        |s| s.levels[2].from_points = 1_000,
        |s| s.levels[1].points_per_100_zl = -1,
    ];
    for spoil in broken {
        let mut settings = Settings::start();
        spoil(&mut settings);
        store(&mut tx, &serde_json::to_value(&settings).unwrap()).await;
        assert!(on_order_paid(&mut tx, &paid).await.is_err(), "{settings:?}");
    }
    let kept: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM loyalty.orders WHERE order_id = $1)")
        .bind(&paid.order_id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(!kept);
}
