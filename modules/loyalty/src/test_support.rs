use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use storeevents::{
    CardShare, Delivery, Line, OrderPaid, OrderRefunded, PartialRefundOutcome, PartialRefundSettled, RefundReason,
};
use testdb::test_pool;

use crate::earning::on_order_paid;
use crate::refunds::{on_order_refunded, on_partial_refund_settled};
use crate::settings::{self, Settings};

/// Everything happens in one transaction that is never committed: the settings are shared by all tests.
pub(crate) async fn begin() -> Option<Transaction<'static, Postgres>> {
    let pool = test_pool().await?;
    crate::schema::ddl(&pool).run().await.unwrap();
    Some(pool.begin().await.unwrap())
}

/// An empty database with the tables of the module and of the event plane, dropped after the test.
pub(crate) async fn on_own_database(test: impl AsyncFnOnce(PgPool)) {
    let Some(shared) = test_pool().await else { return };
    let database: String = sqlx::query_scalar("SELECT 'loyalty_test_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&shared)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(&shared)
        .await
        .unwrap();
    let dsn = testdb::dsn();
    let options = dsn.parse::<sqlx::postgres::PgConnectOptions>().unwrap();
    let own = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options.database(&database))
        .await
        .unwrap();
    asyncevents::Plane::new(own.clone(), dsn)
        .unwrap()
        .migrate()
        .await
        .unwrap();
    crate::schema::ddl(&own).run().await.unwrap();
    test(own.clone()).await;
    own.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(&shared)
        .await
        .unwrap();
}

pub(crate) async fn set(conn: &mut PgConnection, change: impl FnOnce(&mut Settings)) {
    let mut settings = settings::load(conn).await.unwrap();
    change(&mut settings);
    store(conn, &serde_json::to_value(settings).unwrap()).await;
}

pub(crate) async fn store(conn: &mut PgConnection, value: &serde_json::Value) {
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

pub(crate) async fn uuid(conn: &mut PgConnection) -> String {
    sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(conn)
        .await
        .unwrap()
}

pub(crate) fn line(quantity: i64, unit_price: i64) -> Line {
    Line {
        index: 0,
        product_id: "a product".into(),
        kind: "physical".into(),
        source: "erp".into(),
        external_ref: "SKU-1".into(),
        quantity,
        unit_price,
        extras: Vec::new(),
    }
}

pub(crate) async fn order(conn: &mut PgConnection, user: &str, lines: Vec<Line>) -> OrderPaid {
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
pub(crate) async fn pay(conn: &mut PgConnection, user: &str, zl: i64) -> (String, Vec<i64>) {
    let paid = order(conn, user, vec![line(1, zl * 100)]).await;
    on_order_paid(conn, &paid).await.unwrap();
    let points = points(conn, &paid.order_id).await;
    (paid.order_id, points)
}

pub(crate) async fn points(conn: &mut PgConnection, order: &str) -> Vec<i64> {
    sqlx::query_scalar("SELECT points FROM loyalty.movements WHERE order_id = $1 ORDER BY id")
        .bind(order)
        .fetch_all(conn)
        .await
        .unwrap()
}

/// The person, the amount, the rate, whether it is paid and whether it is closed.
pub(crate) async fn row(
    conn: &mut PgConnection,
    order: &str,
) -> (Option<String>, Option<i64>, Option<i64>, bool, bool) {
    sqlx::query_as(
        "SELECT user_id, goods_amount, points_per_100_zl, paid_at IS NOT NULL, closed_at IS NOT NULL \
           FROM loyalty.orders WHERE order_id = $1",
    )
    .bind(order)
    .fetch_one(conn)
    .await
    .unwrap()
}

pub(crate) async fn whole(conn: &mut PgConnection, order: &str, reason: RefundReason) {
    let e = OrderRefunded {
        order_id: order.into(),
        reason,
        lines: Vec::new(),
    };
    on_order_refunded(conn, &e).await.unwrap();
}

/// A partial refund, told apart by `name` within its order.
pub(crate) async fn part(conn: &mut PgConnection, order: &str, name: &str, outcome: PartialRefundOutcome, amount: i64) {
    part_with_extras(conn, order, name, outcome, [amount, 0], None).await;
}

/// The same with the share of its lines on a gift card.
pub(crate) async fn part_with_share(
    conn: &mut PgConnection,
    order: &str,
    name: &str,
    outcome: PartialRefundOutcome,
    amount: i64,
    on_card: Option<i64>,
) {
    let on_card = on_card.map(|amount| [amount, 0]);
    part_with_extras(conn, order, name, outcome, [amount, 0], on_card).await;
}

/// The same, each amount with its part for extras.
pub(crate) async fn part_with_extras(
    conn: &mut PgConnection,
    order: &str,
    name: &str,
    outcome: PartialRefundOutcome,
    [amount, extras]: [i64; 2],
    on_card: Option<[i64; 2]>,
) {
    let part = |extras: i64| (extras > 0).then_some(extras);
    let e = PartialRefundSettled {
        refund_id: format!("{order}/{name}"),
        key: name.into(),
        order_id: order.into(),
        user_id: "somebody".into(),
        outcome,
        currency: "PLN".into(),
        lines_amount: amount,
        delivery_amount: 0,
        lines: Vec::new(),
        card_share: on_card.map(|[lines_amount, extras]| CardShare {
            lines_amount,
            delivery_amount: 7,
            extras_amount: part(extras),
        }),
        extras_amount: part(extras),
    };
    on_partial_refund_settled(conn, &e).await.unwrap();
}
