//! Money given back takes the points of its part of the order back.
//!
//! Every news of a refund is kept first, and `settle` then brings the order's movements to what the kept news say, so
//! repeated or reordered news end in the same points.

use bus::Error;
use sqlx::PgConnection;
use storeevents::{OrderRefunded, PartialRefundOutcome, PartialRefundSettled};

use crate::earning::points_for;

pub(crate) const ORDER_REFUNDED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "loyalty.order-refunded.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const PARTIAL_REFUND_SETTLED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "loyalty.partial-refund-settled.v1",
    start: bus::StartPosition::Genesis,
};

/// Opens or locks the order's row. No row comes back for a closed one.
const WHOLE_SQL: &str = "\
INSERT INTO loyalty.orders (order_id, given_back_at) VALUES ($1, now()) \
ON CONFLICT (order_id) DO UPDATE SET given_back_at = COALESCE(orders.given_back_at, EXCLUDED.given_back_at) \
 WHERE orders.closed_at IS NULL \
RETURNING order_id";

/// As [`WHOLE_SQL`], and changes nothing.
const OPEN_SQL: &str = "\
INSERT INTO loyalty.orders (order_id) VALUES ($1) \
ON CONFLICT (order_id) DO UPDATE SET order_id = EXCLUDED.order_id \
 WHERE orders.closed_at IS NULL \
RETURNING order_id";

const PART_SQL: &str = "\
INSERT INTO loyalty.partial_refunds (refund_id, order_id, made, lines_amount) VALUES ($1, $2, $3, $4) \
ON CONFLICT (refund_id) DO UPDATE SET made = EXCLUDED.made, lines_amount = EXCLUDED.lines_amount, updated_at = now()";

/// What the order earned, its rate, the amount given back now (never more than the goods), the points it has left and
/// how many movements it has. No row for an order that earned nothing or is not paid yet.
const STATE_SQL: &str = "\
SELECT e.points, o.points_per_100_zl, \
       CASE WHEN o.given_back_at IS NOT NULL THEN o.goods_amount \
            ELSE LEAST(o.goods_amount, (SELECT COALESCE(sum(r.lines_amount), 0) FROM loyalty.partial_refunds r \
                                         WHERE r.order_id = o.order_id AND r.made AND r.lines_amount > 0))::bigint END, \
       (SELECT sum(m.points)::bigint FROM loyalty.movements m WHERE m.order_id = o.order_id), \
       (SELECT count(*) FROM loyalty.movements m WHERE m.order_id = o.order_id) \
  FROM loyalty.orders o JOIN loyalty.movements e ON e.key = 'earned/' || o.order_id \
 WHERE o.order_id = $1";

const CHANGE_SQL: &str = "\
INSERT INTO loyalty.movements (key, user_id, kind, points, order_id, level_at) \
SELECT $2 || '/' || $1 || '/' || $3::bigint, user_id, $2, $4, $1, level_at \
  FROM loyalty.movements WHERE key = 'earned/' || $1";

pub(crate) async fn on_order_refunded(conn: &mut PgConnection, e: &OrderRefunded) -> Result<(), Error> {
    if open(conn, WHOLE_SQL, &e.order_id).await? {
        settle(conn, &e.order_id).await?;
    }
    Ok(())
}

pub(crate) async fn on_partial_refund_settled(conn: &mut PgConnection, e: &PartialRefundSettled) -> Result<(), Error> {
    if !open(conn, OPEN_SQL, &e.order_id).await? {
        return Ok(());
    }
    let given_back = goods_given_back(e);
    sqlx::query(PART_SQL)
        .bind(&e.refund_id)
        .bind(&e.order_id)
        .bind(given_back.is_some())
        .bind(given_back.unwrap_or(e.lines_amount))
        .execute(&mut *conn)
        .await
        .map_err(Error::transport)?;
    settle(conn, &e.order_id).await
}

/// What of the goods the customer has back; `None` when nothing. Extras earned no points. Of a failed refund it is the share on
/// a gift card.
fn goods_given_back(e: &PartialRefundSettled) -> Option<i64> {
    match e.outcome {
        PartialRefundOutcome::Made => Some(e.lines_amount - e.extras_amount.unwrap_or(0)),
        PartialRefundOutcome::Failed => {
            let share = e.card_share.as_ref();
            share.map(|share| share.lines_amount - share.extras_amount.unwrap_or(0))
        }
    }
}

async fn open(conn: &mut PgConnection, sql: &'static str, order_id: &str) -> Result<bool, Error> {
    let opened: Option<String> = sqlx::query_scalar(sql)
        .bind(order_id)
        .fetch_optional(conn)
        .await
        .map_err(Error::transport)?;
    Ok(opened.is_some())
}

/// Adds the movement that is missing between the points the order has and those it should have. The caller holds the
/// order's row from an earlier statement: one that waited for the row would not see what the other writer added.
pub(crate) async fn settle(conn: &mut PgConnection, order_id: &str) -> Result<(), Error> {
    let state: Option<(i64, i64, i64, i64, i64)> = sqlx::query_as(STATE_SQL)
        .bind(order_id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(Error::transport)?;
    let Some((earned, rate, given_back, left, movements)) = state else {
        return Ok(());
    };
    let change = earned - points_for(given_back, rate)? - left;
    if change == 0 {
        return Ok(());
    }
    sqlx::query(CHANGE_SQL)
        .bind(order_id)
        .bind(if change < 0 { "taken_back" } else { "given_back" })
        .bind(movements)
        .bind(change)
        .execute(conn)
        .await
        .map_err(Error::transport)?;
    Ok(())
}

/// Drops the parts kept for an order of a deleted account.
pub(crate) async fn forget(conn: &mut PgConnection, order_id: &str) -> Result<(), Error> {
    sqlx::query("DELETE FROM loyalty.partial_refunds WHERE order_id = $1")
        .bind(order_id)
        .execute(conn)
        .await
        .map_err(Error::transport)?;
    Ok(())
}

#[cfg(test)]
#[path = "refunds_tests.rs"]
mod tests;
