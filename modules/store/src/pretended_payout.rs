//! What the store hands over to a pretended payout: the payments and refunds of its own pretended checkout that its copy of
//! the payouts shows in none. `payments` pays each out once, so a repeat, or one before the copy is here, pays nothing twice.

use std::time::Duration;

use opsapi::Error;
use paymentsapi::{Handed, HandedKind, MAX_HANDED};

use crate::fake::PAYMENT_PREFIX;
use crate::service::{internal, Service};

/// Under what the portal waits for a button.
const PRETEND_LIMIT: Duration = Duration::from_secs(8);

/// A chargeback is not handed over; the payment it took back is.
const TO_HAND_OVER_SQL: &str = "\
SELECT h.refund_ref IS NOT NULL, h.payment_ref, h.refund_ref, h.amount, h.currency FROM ( \
  SELECT $1 || s.id AS payment_ref, NULL::text AS refund_ref, s.amount, s.currency, s.created_at \
    FROM store.fake_sessions s WHERE s.state IN ('paid', 'refunded', 'chargeback') \
  UNION ALL \
  SELECT $1 || s.id, r.reversal_ref, s.amount, s.currency, r.created_at \
    FROM store.fake_refunds r JOIN store.fake_sessions s ON s.id = r.session_id WHERE r.reversal_ref IS NOT NULL \
  UNION ALL \
  SELECT $1 || p.session_id, p.id, p.amount, p.currency, p.created_at \
    FROM store.fake_partial_refunds p WHERE p.state = 'made' \
) h \
 WHERE h.amount > 0 \
   AND NOT EXISTS (SELECT 1 FROM store.payout_lines l \
                    WHERE l.paid_provider = 'fake' AND l.paid_ref = h.payment_ref \
                      AND l.kind = CASE WHEN h.refund_ref IS NULL THEN 'payment' ELSE 'refund' END \
                      AND l.refund_ref IS NOT DISTINCT FROM h.refund_ref) \
 ORDER BY h.created_at, h.payment_ref, h.refund_ref NULLS FIRST LIMIT $2 OFFSET $3";

pub(crate) struct PretendedPayouts {
    pub(crate) made: usize,
    /// More may be left than one request takes.
    pub(crate) full: bool,
}

impl Service {
    async fn to_hand_over(&self, after: usize) -> Result<Vec<Handed>, Error> {
        let rows: Vec<(bool, String, Option<String>, i64, String)> = sqlx::query_as(TO_HAND_OVER_SQL)
            .bind(PAYMENT_PREFIX)
            .bind(MAX_HANDED as i64)
            .bind(after as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let handed = |(refund, payment_ref, refund_ref, amount, currency)| Handed {
            kind: if refund {
                HandedKind::Refund
            } else {
                HandedKind::Payment
            },
            payment_ref,
            refund_ref,
            amount,
            currency,
        };
        Ok(rows.into_iter().map(handed).collect())
    }

    /// Has `payments` make pretended payouts. An error can come after they were made. A payout that stays unread leaves its
    /// payments among the oldest, so a full page that brings nothing new is followed by the next.
    pub(crate) async fn pretend_payout(&self, stray: bool) -> Result<PretendedPayouts, Error> {
        let payouts = self
            .payouts
            .get()
            .ok_or_else(|| Error::unavailable("payments is not connected"))?;
        let pages = async {
            let mut after = 0;
            loop {
                let handed = self.to_hand_over(after).await?;
                let full = handed.len() == MAX_HANDED;
                let made = payouts.pretend(handed, stray).await?.len();
                if made > 0 || !full {
                    return Ok(PretendedPayouts { made, full });
                }
                after += MAX_HANDED;
            }
        };
        tokio::time::timeout(PRETEND_LIMIT, pages)
            .await
            .unwrap_or_else(|_| Err(Error::unavailable("payments gave no answer in time")))
    }
}
