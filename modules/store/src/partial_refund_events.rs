use bus::{AnyTx, Bus};
use opsapi::Error;
use sqlx::PgConnection;
use storeevents::{PartialRefundOutcome, PartialRefundSettled, RefundedPieces, PARTIAL_REFUND_SETTLED};

use crate::service::internal;

const SETTLED_SQL: &str = "\
SELECT r.id, r.request_key, r.order_id, o.user_id, r.state, r.currency, r.lines_amount, r.delivery_amount, \
       ARRAY(SELECT l.idx FROM store.partial_refund_lines l WHERE l.refund_id = r.id ORDER BY l.idx), \
       ARRAY(SELECT l.quantity FROM store.partial_refund_lines l WHERE l.refund_id = r.id ORDER BY l.idx) \
  FROM store.partial_refunds r JOIN store.orders o ON o.id = r.order_id \
 WHERE r.id = ANY ($1) ORDER BY r.created_at, r.id";

type SettledRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    i64,
    i64,
    Vec<i32>,
    Vec<i64>,
);

/// Emits `store.partial_refund_settled` for refunds that became `done` or `failed` in the caller's transaction.
/// The caller took the order's lock before that transaction's first write, so the events of one refund are
/// logged in the order of its states.
pub(crate) async fn tell_settled_on(bus: &Bus, conn: &mut PgConnection, refund_ids: &[String]) -> Result<(), Error> {
    let rows: Vec<SettledRow> = sqlx::query_as(SETTLED_SQL)
        .bind(refund_ids)
        .fetch_all(&mut *conn)
        .await
        .map_err(internal)?;
    for (refund_id, key, order_id, user_id, state, currency, lines_amount, delivery_amount, idx, quantity) in rows {
        let outcome = match state.as_str() {
            "done" => PartialRefundOutcome::Made,
            "failed" => PartialRefundOutcome::Failed,
            other => return Err(internal(format!("a partial refund in state {other:?} has no outcome"))),
        };
        let settled = PartialRefundSettled {
            refund_id,
            key,
            order_id,
            user_id,
            outcome,
            currency,
            lines_amount,
            delivery_amount,
            lines: idx
                .into_iter()
                .zip(quantity)
                .map(|(idx, quantity)| RefundedPieces {
                    index: idx as u32,
                    quantity,
                })
                .collect(),
        };
        bus.emit_tx(AnyTx::new(&mut *conn), &PARTIAL_REFUND_SETTLED, &settled)
            .await
            .map_err(internal)?;
    }
    Ok(())
}
