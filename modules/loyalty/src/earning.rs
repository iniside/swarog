//! A paid order brings points, and its delivery sets the day they can be used from.

use shippingevents::{Status, StatusChanged};
use sqlx::PgConnection;
use storeevents::{Line, OrderPaid};

use crate::{refunds, settings};

pub(crate) const ORDER_PAID_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "loyalty.order-paid.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const STATUS_CHANGED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "loyalty.shipping-status-changed.v1",
    start: bus::StartPosition::Genesis,
};

const CURRENCY: &str = "PLN";

/// Writes the payment into the order's row, which a delivery or a refund may have opened. No row comes back when the payment was
/// heard before.
const PAID_SQL: &str = "\
INSERT INTO loyalty.orders (order_id, user_id, paid_at, goods_amount, points_per_100_zl, closed_at) \
VALUES ($1, $2, now(), $3, $4, CASE WHEN $2::text IS NULL THEN now() END) \
ON CONFLICT (order_id) DO UPDATE SET user_id = EXCLUDED.user_id, paid_at = EXCLUDED.paid_at, \
       goods_amount = EXCLUDED.goods_amount, points_per_100_zl = EXCLUDED.points_per_100_zl, \
       closed_at = EXCLUDED.closed_at \
 WHERE orders.paid_at IS NULL AND orders.closed_at IS NULL \
RETURNING order_id";

const EARNED_SQL: &str = "\
INSERT INTO loyalty.movements (key, user_id, kind, points, order_id, level_at) \
VALUES ('earned/' || $1, $2, 'earned', $3, $1, now())";

const DELIVERED_SQL: &str = "\
INSERT INTO loyalty.orders (order_id, delivered_at, usable_from) \
VALUES ($1, now(), loyalty.usable_from(now(), $2)) \
ON CONFLICT (order_id) DO UPDATE SET delivered_at = EXCLUDED.delivered_at, usable_from = EXCLUDED.usable_from \
 WHERE orders.delivered_at IS NULL AND orders.closed_at IS NULL";

/// What the lines cost, in grosze.
fn goods_amount(lines: &[Line]) -> Result<i64, bus::Error> {
    let amount: i128 = lines
        .iter()
        .map(|l| i128::from(l.quantity) * i128::from(l.unit_price))
        .sum();
    i64::try_from(amount).map_err(bus::Error::transport)
}

/// The points for `amount` grosze: its whole zł times the rate, rounded down.
pub(crate) fn points_for(amount: i64, points_per_100_zl: i64) -> Result<i64, bus::Error> {
    let points = i128::from(amount / 100) * i128::from(points_per_100_zl) / 100;
    i64::try_from(points).map_err(bus::Error::transport)
}

pub(crate) async fn on_order_paid(conn: &mut PgConnection, e: &OrderPaid) -> Result<(), bus::Error> {
    sqlx::query("SELECT loyalty.lock_user($1)")
        .bind(&e.user_id)
        .execute(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
    let (deleted, year_points): (bool, i64) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM loyalty.purged_users WHERE user_id = $1), loyalty.year_points($1, now())",
    )
    .bind(&e.user_id)
    .fetch_one(&mut *conn)
    .await
    .map_err(bus::Error::transport)?;
    let settings = settings::load(conn).await?;

    let earns = settings.enabled && !deleted && e.company_id.is_none() && e.currency == CURRENCY;
    let earned = match earns {
        true => Some((goods_amount(&e.lines)?, settings.level(year_points).points_per_100_zl)),
        false => None,
    };
    let first: Option<String> = sqlx::query_scalar(PAID_SQL)
        .bind(&e.order_id)
        .bind((!deleted).then_some(&e.user_id))
        .bind(earned.map(|(amount, _)| amount))
        .bind(earned.map(|(_, rate)| rate))
        .fetch_optional(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
    if deleted {
        return refunds::forget(conn, &e.order_id).await;
    }
    let (Some(_), Some((amount, rate))) = (first, earned) else {
        return Ok(());
    };
    let points = points_for(amount, rate)?;
    if points == 0 {
        return Ok(());
    }
    sqlx::query(EARNED_SQL)
        .bind(&e.order_id)
        .bind(&e.user_id)
        .bind(points)
        .execute(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
    refunds::settle(conn, &e.order_id).await
}

/// Followed also while points are switched off: the order may be from before.
pub(crate) async fn on_status_changed(conn: &mut PgConnection, e: &StatusChanged) -> Result<(), bus::Error> {
    if e.status != Status::Delivered {
        return Ok(());
    }
    let settings = settings::load(conn).await?;
    sqlx::query(DELIVERED_SQL)
        .bind(&e.order_id)
        .bind(settings.days_after_delivery)
        .execute(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

#[cfg(test)]
#[path = "earning_tests.rs"]
mod tests;
