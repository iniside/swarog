use sqlx::PgConnection;
use storeevents::Line;

use crate::adapter::OrderLine;
use crate::extras;

pub(crate) const ORDER_PAID_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "erp.order-paid.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const ORDER_REFUNDED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "erp.order-refunded.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "erp.user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

/// The product source store gives products this module feeds.
pub(crate) const SOURCE: &str = "erp";

fn sold_by_erp(lines: &[Line]) -> impl Iterator<Item = &Line> {
    lines.iter().filter(|l| l.source == SOURCE)
}

fn erp_lines(lines: &[Line]) -> Vec<OrderLine> {
    sold_by_erp(lines)
        .map(|l| OrderLine {
            external_ref: l.external_ref.clone(),
            quantity: l.quantity,
            unit_price: l.unit_price,
            description: None,
        })
        .collect()
}

// The delivery and the extras are kept apart from `lines`: the sync waits for the stock level of every product in `lines`.
const PAID_SQL: &str = "\
WITH job AS ( \
  INSERT INTO erp.order_jobs (order_id, user_id, currency, total, lines) VALUES ($1, $2, $3, $4, $5::jsonb) \
  ON CONFLICT (order_id) DO UPDATE SET user_id = EXCLUDED.user_id, currency = EXCLUDED.currency, \
         total = EXCLUDED.total, lines = EXCLUDED.lines, updated_at = now() \
   WHERE order_jobs.lines IS NULL \
  RETURNING order_id \
), company AS ( \
  INSERT INTO erp.order_job_companies (order_id, company_id) SELECT order_id, $9 FROM job WHERE $9::text IS NOT NULL \
), extras AS ( \
  INSERT INTO erp.order_job_extras (order_id, place, line_index, extra_key, quantity, unit_price, erp_ref, has_text) \
  SELECT job.order_id, e.place, e.line_index, e.extra_key, e.quantity, e.unit_price, e.erp_ref, e.has_text \
    FROM job, jsonb_to_recordset($10::jsonb) AS e(place integer, line_index bigint, extra_key text, quantity bigint, \
                                                  unit_price bigint, erp_ref text, has_text boolean) \
) \
INSERT INTO erp.order_job_deliveries (order_id, method_key, price, erp_ref) \
SELECT order_id, $6, $7, $8 FROM job WHERE $6::text IS NOT NULL";

const REFUNDED_SQL: &str = "\
INSERT INTO erp.order_jobs (order_id, refunded_at) VALUES ($1, now()) \
ON CONFLICT (order_id) DO UPDATE SET refunded_at = EXCLUDED.refunded_at, \
       state = CASE WHEN order_jobs.state IN ('confirmed', 'parked') THEN 'pending' ELSE order_jobs.state END, \
       next_attempt_at = CASE WHEN order_jobs.state IN ('confirmed', 'parked') THEN now() \
                              ELSE order_jobs.next_attempt_at END, \
       updated_at = now() \
 WHERE order_jobs.refunded_at IS NULL";

pub(crate) async fn on_order_paid(conn: &mut PgConnection, e: &storeevents::OrderPaid) -> Result<(), bus::Error> {
    let lines = erp_lines(&e.lines);
    if lines.is_empty() {
        return Ok(());
    }
    let lines = serde_json::to_string(&lines).map_err(bus::Error::from)?;
    let extras = extras::of_lines(sold_by_erp(&e.lines));
    let extras = serde_json::to_string(&extras).map_err(bus::Error::from)?;
    sqlx::query(PAID_SQL)
        .bind(&e.order_id)
        .bind(&e.user_id)
        .bind(&e.currency)
        .bind(e.total)
        .bind(lines)
        .bind(e.delivery.as_ref().map(|d| &d.key))
        .bind(e.delivery.as_ref().map(|d| d.price))
        .bind(e.delivery.as_ref().and_then(|d| d.erp_ref.as_ref()))
        .bind(e.company_id.as_ref())
        .bind(extras)
        .execute(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

pub(crate) async fn on_order_refunded(
    conn: &mut PgConnection,
    e: &storeevents::OrderRefunded,
) -> Result<(), bus::Error> {
    if erp_lines(&e.lines).is_empty() {
        return Ok(());
    }
    sqlx::query(REFUNDED_SQL)
        .bind(&e.order_id)
        .execute(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

pub(crate) async fn plant_purged_user(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("INSERT INTO erp.purged_users (user_id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(user_id)
        .execute(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}
