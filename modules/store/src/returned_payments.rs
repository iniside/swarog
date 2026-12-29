//! A payment the provider reports as wholly returned although it held partial refunds of the order. The parts can
//! add up to the whole and fail later, so the report alone never runs the whole refund: the provider is asked for
//! every refund of the payment, the store's own are recorded, and the money returned outside them is kept for an
//! operator. Only when that money covers the whole payment and its refund was asked for does the order move.

use opsapi::Error;
use sqlx::PgConnection;
use storeevents::RefundReason;

use crate::orders::LOCK_ORDER_PRODUCTS_SQL;
use crate::partial_refund_worker::{lock_order_on, looked_up, record_standing_on, take_back_on, REFUND_LEASE};
use crate::payments::{made_once, ProviderRefund, RefundStanding, VerifiedReversal};
use crate::refund_problems::settle_attention_on;
use crate::refunds::{backoff_secs, in_lane, Lane, MAX_JOB_ATTEMPTS};
use crate::service::{internal, Service};

/// `open` waits for the lookup, `unclear` failed it often enough to be shown and is still retried, `settled` has
/// its answer in `outside_amount`, in minor units of the payment's currency.
pub(crate) const RETURNED_PAYMENTS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.returned_payments (
	provider        text        NOT NULL,
	payment_ref     text        NOT NULL,
	order_id        text        NOT NULL REFERENCES store.orders (id),
	reversal_ref    text        NOT NULL,
	state           text        NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'unclear', 'settled')),
	outside_amount  bigint      NOT NULL DEFAULT 0 CHECK (outside_amount >= 0),
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT returned_payments_pkey PRIMARY KEY (provider, payment_ref)
);
"#;

/// A failed refund counts when the provider had accepted it. One without `provider_ref` is `failed` only once it
/// was surely not made, so it took no part in what the provider reports.
const NOTE_SQL: &str = "\
INSERT INTO store.returned_payments (provider, payment_ref, order_id, reversal_ref) \
SELECT $1, $2, $3, $4 WHERE EXISTS ( \
  SELECT 1 FROM store.partial_refunds \
   WHERE order_id = $3 AND provider = $1 AND payment_ref = $2 \
     AND (state <> 'failed' OR provider_ref IS NOT NULL)) \
ON CONFLICT (provider, payment_ref) DO UPDATE SET state = 'open', attempts = 0, \
       generation = returned_payments.generation + 1, next_attempt_at = now(), updated_at = now()";

/// Whether `$4`, returned outside the store's partial refunds, is the whole refund somebody asked for.
const WHOLE_RETURNED_SQL: &str = "\
SELECT EXISTS (SELECT 1 FROM store.orders o WHERE o.id = $3 AND store.payment_amount(o.id, $1) <= $4) \
   AND EXISTS (SELECT 1 FROM store.payment_jobs WHERE kind = 'refund' AND provider = $1 AND ref = $2) \
   AND NOT EXISTS (SELECT 1 FROM store.partial_refunds \
                    WHERE order_id = $3 AND provider = $1 AND payment_ref = $2 AND state <> 'failed')";

const CLAIM_SQL: &str = concat!(
    "WITH due AS ( \
       SELECT provider, payment_ref FROM store.returned_payments \
        WHERE state <> 'settled' AND next_attempt_at <= now() AND ",
    in_lane!("provider"),
    " ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
     ) \
     UPDATE store.returned_payments t SET attempts = t.attempts + 1, generation = t.generation + 1, \
            next_attempt_at = now() + make_interval(secs => $1) \
       FROM due WHERE t.provider = due.provider AND t.payment_ref = due.payment_ref \
     RETURNING t.provider, t.payment_ref, t.order_id, t.reversal_ref, t.attempts, t.generation, \
               ARRAY(SELECT r.id FROM store.partial_refunds r WHERE r.order_id = t.order_id AND r.state = 'failed')"
);

const SETTLE_SQL: &str = "\
UPDATE store.returned_payments SET state = 'settled', outside_amount = $4, last_error = NULL, updated_at = now() \
 WHERE provider = $1 AND payment_ref = $2 AND generation = $3";

const RETRY_SQL: &str = "\
UPDATE store.returned_payments SET state = CASE WHEN $4 THEN 'unclear' ELSE state END, last_error = $5, \
       next_attempt_at = now() + make_interval(secs => $6), updated_at = now() \
 WHERE provider = $1 AND payment_ref = $2 AND generation = $3";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReturnedPayment {
    provider: String,
    payment_ref: String,
    pub(crate) order_id: String,
    reversal_ref: String,
    attempts: i32,
    generation: i32,
    /// The store's refunds that had failed before the provider was asked.
    failed: Vec<String>,
}

type ReturnedTuple = (String, String, String, String, i32, i32, Vec<String>);

/// Whether a report that the whole payment was returned leaves the order as it is. `outside` is what a lookup just
/// found returned outside the store's partial refunds; without one the report is kept for the worker when the
/// provider held such a refund. The caller holds the order's lock.
pub(crate) async fn in_parts_on(
    conn: &mut PgConnection,
    fact: &VerifiedReversal,
    outside: Option<i64>,
) -> Result<bool, Error> {
    let Some(outside) = outside else {
        return note_returned_on(conn, fact).await;
    };
    let whole: bool = sqlx::query_scalar(WHOLE_RETURNED_SQL)
        .bind(&fact.provider)
        .bind(&fact.payment_ref)
        .bind(&fact.order_id)
        .bind(outside)
        .fetch_one(conn)
        .await
        .map_err(internal)?;
    Ok(!whole)
}

async fn note_returned_on(conn: &mut PgConnection, fact: &VerifiedReversal) -> Result<bool, Error> {
    let noted = sqlx::query(NOTE_SQL)
        .bind(&fact.provider)
        .bind(&fact.payment_ref)
        .bind(&fact.order_id)
        .bind(&fact.reversal_ref)
        .execute(conn)
        .await
        .map_err(internal)?
        .rows_affected();
    Ok(noted == 1)
}

impl Service {
    /// Asks for the refunds of each due payment of the lane and records the answer, until none is due or `max` ran.
    pub(crate) async fn drain_returned_payments_of(&self, lane: Lane, max: usize) -> Result<usize, Error> {
        let mut ran = 0;
        while ran < max {
            let Some(returned) = self.claim_returned_payment_of(lane).await? else {
                break;
            };
            let answer = match self.holder(&returned.provider) {
                None => Err(format!("payment provider {:?} is not registered", returned.provider)),
                Some(provider) => looked_up(provider.list_refunds(&returned.payment_ref)).await,
            };
            self.record_returned_payment(&returned, answer).await?;
            ran += 1;
        }
        Ok(ran)
    }

    pub(crate) async fn claim_returned_payment_of(&self, lane: Lane) -> Result<Option<ReturnedPayment>, Error> {
        let row: Option<ReturnedTuple> = sqlx::query_as(CLAIM_SQL)
            .bind(REFUND_LEASE.as_secs_f64())
            .bind(lane.is_charges())
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(row.map(
            |(provider, payment_ref, order_id, reversal_ref, attempts, generation, failed)| ReturnedPayment {
                provider,
                payment_ref,
                order_id,
                reversal_ref,
                attempts,
                generation,
                failed,
            },
        ))
    }

    pub(crate) async fn record_returned_payment(
        &self,
        returned: &ReturnedPayment,
        answer: Result<Vec<ProviderRefund>, String>,
    ) -> Result<(), Error> {
        let answer = match answer {
            Ok(refunds) => {
                self.record_listed(&returned.order_id, &returned.failed, &refunds)
                    .await?
            }
            Err(m) => Err(m),
        };
        let mut tx = self.pool.begin().await.map_err(internal)?;
        // The order's products are locked before the order, as every reversal does.
        sqlx::query(LOCK_ORDER_PRODUCTS_SQL)
            .bind(&returned.order_id)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        lock_order_on(&mut tx, &returned.order_id).await?;
        match answer {
            Ok(outside) => {
                let settled = sqlx::query(SETTLE_SQL)
                    .bind(&returned.provider)
                    .bind(&returned.payment_ref)
                    .bind(returned.generation)
                    .bind(outside)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?
                    .rows_affected()
                    == 1;
                if settled {
                    let fact = VerifiedReversal {
                        order_id: returned.order_id.clone(),
                        provider: returned.provider.clone(),
                        payment_ref: returned.payment_ref.clone(),
                        reversal_ref: returned.reversal_ref.clone(),
                        reason: RefundReason::Refund,
                    };
                    self.apply_looked_up_on(&mut tx, &fact, Some(outside)).await?;
                }
            }
            Err(m) => {
                tracing::warn!(order_id = %returned.order_id, error = %m, "store: listing a payment's refunds failed; retrying");
                sqlx::query(RETRY_SQL)
                    .bind(&returned.provider)
                    .bind(&returned.payment_ref)
                    .bind(returned.generation)
                    .bind(returned.attempts >= MAX_JOB_ATTEMPTS)
                    .bind(&m)
                    .bind(backoff_secs(returned.attempts))
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
            }
        }
        settle_attention_on(&mut tx, &returned.order_id).await?;
        tx.commit().await.map_err(internal)
    }

    /// Records what the listing says of the store's own refunds; the money returned outside them. The transaction
    /// takes the order's lock first: locking the products before it would number the transaction too early, and the
    /// events of one refund would reach consumers out of order. `failed` are the store's refunds that had failed before
    /// the provider was asked.
    pub(crate) async fn record_listed(
        &self,
        order_id: &str,
        failed: &[String],
        refunds: &[ProviderRefund],
    ) -> Result<Result<i64, String>, Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        lock_order_on(&mut tx, order_id).await?;
        let ours: Vec<String> = sqlx::query_scalar("SELECT id FROM store.partial_refunds WHERE order_id = $1")
            .bind(order_id)
            .fetch_all(&mut *tx)
            .await
            .map_err(internal)?;
        let is_ours = |held: &ProviderRefund| held.refund_id.as_ref().is_some_and(|id| ours.contains(id));
        // Only the store's ids are unique: other refunds may share whatever stands in that place.
        if let Err(m) = made_once(refunds.iter().filter(|held| is_ours(held))) {
            return Ok(Err(m));
        }
        let standing: Vec<String> = refunds
            .iter()
            .filter(|held| held.stands() && is_ours(held))
            .filter_map(|held| held.refund_id.clone())
            .collect();
        let mut outside: i64 = 0;
        for held in refunds {
            match held.refund_id.as_ref().filter(|id| ours.contains(id)) {
                // The same id also failed once; the refund that stands speaks for it.
                Some(id) if !held.stands() && standing.contains(id) => {}
                Some(id) => record_standing_on(&self.bus, &mut tx, order_id, id, held).await?,
                None if matches!(held.standing, RefundStanding::Failed(_)) => {}
                None => outside = outside.saturating_add(held.amount.max(0)),
            }
        }
        let back: Vec<String> = standing.into_iter().filter(|id| failed.contains(id)).collect();
        take_back_on(&mut tx, &back).await?;
        settle_attention_on(&mut tx, order_id).await?;
        tx.commit().await.map_err(internal)?;
        Ok(Ok(outside))
    }
}
