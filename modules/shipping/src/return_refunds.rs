//! The refund of a received return: the operator's press and store's word on how it ended. The press only stores
//! what to ask for; `return_refund_worker` asks store.

use opsapi::Error;
use sqlx::PgConnection;
use storeevents::{PartialRefundOutcome, PartialRefundSettled};

use crate::returns_operator::{Moved, SeenReturn};
use crate::service::{internal, Service};

pub(crate) const REFUND_SETTLED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "shipping.partial-refund-settled.v1",
    start: bus::StartPosition::Genesis,
};

const PRESS_SQL: &str = "SELECT outcome, now_changes, user_gone FROM shipping.press_refund($1, $2, $3, $4, $5, $6)";

const SETTLE_SQL: &str = "SELECT shipping.settle_return_refund($1, $2, $3, $4, $5, $6)";

const KEEP_SHARE_SQL: &str = "\
INSERT INTO shipping.return_refund_card_shares (return_id, press, lines_amount, delivery_amount) \
SELECT x.return_id, x.press, $3, $4 FROM shipping.return_refunds x JOIN shipping.returns r ON r.id = x.return_id \
 WHERE x.request_key = $1 AND r.order_id = $2 \
ON CONFLICT (return_id, press) DO UPDATE \
   SET lines_amount = EXCLUDED.lines_amount, delivery_amount = EXCLUDED.delivery_amount";

/// The state a return must be in for its refund to be asked for.
pub(crate) const REFUNDABLE: &str = "received";

/// What an operator gives back, in minor units of the order's currency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RefundAmounts {
    pub(crate) lines: i64,
    pub(crate) delivery: i64,
}

impl Service {
    /// Stores the refund with the return and moves it to "refund asked for", in one transaction. `text` is what the
    /// customer reads, checked by `checked_text`; an amount below the worth of the lines needs one.
    pub(crate) async fn press_refund(
        &self,
        seen: &SeenReturn<'_>,
        amounts: RefundAmounts,
        operator: &str,
        text: Option<&str>,
    ) -> Result<Moved, Error> {
        if seen.state != REFUNDABLE {
            return Err(Error::conflict(format!(
                "a return that is {} cannot be refunded",
                seen.state
            )));
        }
        let (outcome, changes, user_gone): (String, Option<i32>, Option<bool>) = sqlx::query_as(PRESS_SQL)
            .bind(seen.id)
            .bind(seen.changes)
            .bind(operator)
            .bind(amounts.lines)
            .bind(amounts.delivery)
            .bind(text)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match outcome.as_str() {
            "amount" => Err(Error::invalid(
                "the amount must be above zero and at most what the return and its delivery cost",
            )),
            _ => Moved::parse(&outcome, changes, user_gone),
        }
    }

    pub(crate) async fn on_refund_settled(
        &self,
        conn: &mut PgConnection,
        e: &PartialRefundSettled,
    ) -> Result<(), bus::Error> {
        let moved: Option<String> = sqlx::query_scalar(SETTLE_SQL)
            .bind(&e.key)
            .bind(&e.order_id)
            .bind(&e.refund_id)
            .bind(e.outcome == PartialRefundOutcome::Made)
            .bind(e.lines_amount)
            .bind(e.delivery_amount)
            .fetch_one(&mut *conn)
            .await
            .map_err(bus::Error::transport)?;
        if let Some(share) = &e.card_share {
            sqlx::query(KEEP_SHARE_SQL)
                .bind(&e.key)
                .bind(&e.order_id)
                .bind(share.lines_amount)
                .bind(share.delivery_amount)
                .execute(&mut *conn)
                .await
                .map_err(bus::Error::transport)?;
        }
        // `settle_return_refund` took the user's lock for a refund it knows.
        self.queue_refund_mail(&mut *conn, &e.key, &e.order_id)
            .await
            .map_err(bus::Error::transport)?;
        if moved.as_deref() == Some("refunded") {
            tracing::info!(order_id = %e.order_id, key = %e.key, "shipping: a return was refunded");
        }
        Ok(())
    }
}
