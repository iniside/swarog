use std::time::Duration;

use bus::AnyTx;
use opsapi::Error;
use sqlx::PgConnection;
use storeevents::RefundReason;

use crate::card_returns::queue_card_return_on;
use crate::order_cards::BY_CARD;
use crate::order_read::event_lines_on;
use crate::orders::{VerifiedPayment, LOCK_ORDER_PRODUCTS_SQL};
use crate::partial_refund_worker::lock_order_on;
use crate::partial_refunds::stop_for_chargeback_on;
use crate::payments::{PaymentProvider, PaymentStatus, ProviderError, RefundRequest, StatusQuery, VerifiedReversal};
use crate::recurring_charges::CHARGED;
use crate::refund_problems::settle_attention_on;
use crate::returned_payments::in_parts_on;
use crate::service::{internal, Service};

/// Hours an `out_of_stock` paid order waits before the store requests its refund; unset or
/// empty is off. An order whose customer chose to wait is left out.
pub const AUTO_REFUND_AFTER_ENV: &str = "STORE_AUTO_REFUND_AFTER";

pub(crate) const JOB_LEASE: Duration = Duration::from_secs(60);

/// Whose refunds a pass works on. The charges of `payments` and the gift cards have passes of their own, so a module that does
/// not answer delays no refund of another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    Providers,
    Charges,
    GiftCards,
}

/// Whether a row of `provider` is in the lane whose [`Lane::word`] is `$2`.
macro_rules! in_lane {
    ($provider:literal) => {
        concat!(
            "CASE WHEN ",
            $provider,
            " IN ('payments', 'giftcards') THEN ",
            $provider,
            " ELSE 'providers' END = $2"
        )
    };
}

pub(crate) use in_lane;

impl Lane {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Lane::Providers => "providers",
            Lane::Charges => CHARGED,
            Lane::GiftCards => BY_CARD,
        }
    }
}

pub(crate) const MAX_JOB_ATTEMPTS: i32 = 8;

const BACKOFF_MAX_SECS: f64 = 300.0;

pub(crate) fn auto_refund_after(value: Option<&str>) -> anyhow::Result<Option<Duration>> {
    let Some(raw) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    match raw.parse::<u64>() {
        Ok(hours) if hours > 0 => Ok(Some(Duration::from_secs(hours * 3600))),
        _ => Err(anyhow::anyhow!(
            "{AUTO_REFUND_AFTER_ENV} must be a positive whole number of hours, got {raw:?}"
        )),
    }
}

pub(crate) fn backoff_secs(attempts: i32) -> f64 {
    let exp = attempts.clamp(1, 16) as u32 - 1;
    f64::from(2u32.pow(exp)).min(BACKOFF_MAX_SECS)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReversalOutcome {
    Reversed,
    Unchanged,
    NotThisPayment,
    Deferred,
    /// The provider held partial refunds of the order: only a lookup of them says what was returned, and the order
    /// did not move.
    InParts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClaimedJob {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) order_id: String,
    pub(crate) provider: String,
    pub(crate) reference: String,
    pub(crate) amount: Option<i64>,
    pub(crate) currency: Option<String>,
    pub(crate) attempts: i32,
    pub(crate) generation: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobOutcome {
    Done,
    Verified(VerifiedReversal),
    Paid(VerifiedPayment),
    Retry(String),
    InFlight(String),
    Park(String),
}

const CLAIM_JOB_SQL: &str = concat!(
    "WITH due AS ( \
       SELECT id FROM store.payment_jobs WHERE state = 'pending' AND next_attempt_at <= now() AND ",
    in_lane!("provider"),
    " ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
     ) \
     UPDATE store.payment_jobs j SET attempts = j.attempts + 1, generation = j.generation + 1, \
            next_attempt_at = now() + make_interval(secs => $1), updated_at = now() \
       FROM due WHERE j.id = due.id \
     RETURNING j.id, j.kind, j.order_id, j.provider, j.ref, j.amount, j.currency, j.attempts, j.generation"
);

const FINISH_JOB_SQL: &str = "\
UPDATE store.payment_jobs SET state = $3, last_error = $4, \
       next_attempt_at = CASE WHEN $3 = 'pending' THEN now() + make_interval(secs => $5) ELSE next_attempt_at END, \
       updated_at = now() \
 WHERE id = $1 AND generation = $2";

/// Every request for a whole refund, first or repeated, goes through `store.queue_refund`: it takes the order's
/// lock and refuses while a partial refund of that payment stands. The lock is `NO KEY` because parking a job
/// holds the job's row while its attention row takes a key share of the order.
pub(crate) const REFUND_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.queue_refund(p_provider text, p_ref text, p_requeue boolean) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_order    text;
	v_state    text;
	v_own      boolean;
	v_amount   bigint;
	v_currency text;
	v_partial  text;
BEGIN
	SELECT p.order_id INTO v_order FROM (
		SELECT o.id AS order_id, 0 AS pick FROM store.orders o
		 WHERE o.paid_provider = p_provider AND o.payment_ref = p_ref AND o.state IN ('paid', 'fulfilled')
		UNION ALL
		SELECT m.order_id, 1 FROM store.payment_mismatches m
		 WHERE m.provider = p_provider AND m.payment_ref = p_ref
		UNION ALL
		-- Of a refunded order, whose refund failed after it was made.
		SELECT f.order_id, 2 FROM store.failed_returns f
		 WHERE f.provider = p_provider AND f.payment_ref = p_ref
	) p ORDER BY p.pick LIMIT 1;

	-- What is checked is read after the lock, in statements of their own: a snapshot older than it misses the
	-- partial refund its holder committed.
	SELECT o.state, COALESCE(o.paid_provider = p_provider AND o.payment_ref = p_ref, false), o.currency
	  INTO v_state, v_own, v_currency
	  FROM store.orders o WHERE o.id = v_order FOR NO KEY UPDATE;
	IF NOT FOUND THEN
		RETURN 'unknown';
	END IF;
	IF NOT v_own OR v_state NOT IN ('paid', 'fulfilled') THEN
		SELECT k.amount, k.currency INTO v_amount, v_currency FROM (
			SELECT m.order_id, m.amount, m.currency FROM store.payment_mismatches m
			 WHERE m.provider = p_provider AND m.payment_ref = p_ref
			UNION ALL
			SELECT f.order_id, f.amount, f.currency FROM store.failed_returns f
			 WHERE f.provider = p_provider AND f.payment_ref = p_ref
		) k WHERE k.order_id = v_order LIMIT 1;
		IF NOT FOUND THEN
			RETURN 'unknown';
		END IF;
	ELSE
		-- What a gift card paid beside it goes back once this is made: store.queue_card_return.
		v_amount := store.payment_amount(v_order, p_provider);
	END IF;

	IF v_own THEN
		SELECT CASE WHEN bool_or(r.state <> 'done') THEN 'partial_open' ELSE 'partial_made' END INTO v_partial
		  FROM store.partial_refunds r WHERE r.order_id = v_order AND r.state <> 'failed' HAVING count(*) > 0;
		IF FOUND THEN
			RETURN v_partial;
		END IF;
	END IF;

	INSERT INTO store.payment_jobs (kind, order_id, provider, ref, amount, currency)
	VALUES ('refund', v_order, p_provider, p_ref, v_amount, v_currency)
	ON CONFLICT (kind, provider, ref) DO UPDATE SET state = 'pending', attempts = 0, id = gen_random_uuid()::text,
	       next_attempt_at = now(), updated_at = now()
	 WHERE payment_jobs.state = 'parked' AND p_requeue;
	RETURN CASE WHEN FOUND THEN 'queued' ELSE 'standing' END;
END
$fn$;

-- Called only by an older store process: it knows no choice of the customer.
CREATE OR REPLACE FUNCTION store.queue_auto_refunds(p_after_seconds double precision) RETURNS bigint
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_payment record;
	v_queued  bigint := 0;
BEGIN
	-- An order somebody works on now is left to the next run, so the delivery's transaction never waits for one.
	FOR v_payment IN
		SELECT o.paid_provider, o.payment_ref
		  FROM store.orders o JOIN store.order_attention a ON a.order_id = o.id AND a.reason = 'out_of_stock'
		 WHERE o.state = 'paid' AND o.paid_provider IS NOT NULL AND o.payment_ref IS NOT NULL
		   AND a.since <= now() - make_interval(secs => p_after_seconds)
		 FOR NO KEY UPDATE OF o SKIP LOCKED
	LOOP
		IF store.queue_refund(v_payment.paid_provider, v_payment.payment_ref, false) = 'queued' THEN
			v_queued := v_queued + 1;
		END IF;
	END LOOP;
	RETURN v_queued;
END
$fn$;

CREATE OR REPLACE FUNCTION store.queue_auto_refunds_unless_waiting(p_after_seconds double precision) RETURNS bigint
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_order  record;
	v_queued bigint := 0;
BEGIN
	-- An order somebody works on now is left to the next run, so the delivery's transaction never waits for one.
	FOR v_order IN
		SELECT o.id, o.paid_provider, o.payment_ref
		  FROM store.orders o JOIN store.order_attention a ON a.order_id = o.id AND a.reason = 'out_of_stock'
		 WHERE o.state = 'paid' AND o.paid_provider IS NOT NULL AND o.payment_ref IS NOT NULL
		   AND a.since <= now() - make_interval(secs => p_after_seconds)
		 ORDER BY a.since, o.id
		 FOR NO KEY UPDATE OF o SKIP LOCKED
	LOOP
		-- A statement of its own under the order's lock: the snapshot of the loop's query may be older than a
		-- choice committed before that lock.
		IF EXISTS (SELECT 1 FROM store.stock_choices c WHERE c.order_id = v_order.id AND c.choice = 'wait') THEN
			CONTINUE;
		END IF;
		IF store.queue_refund(v_order.paid_provider, v_order.payment_ref, false) = 'queued' THEN
			v_queued := v_queued + 1;
		END IF;
	END LOOP;
	RETURN v_queued;
END
$fn$;
"#;

const DEFER_REVERSAL_SQL: &str = "\
WITH known AS ( \
  SELECT 1 FROM store.payment_mismatches WHERE provider = $1 AND payment_ref = $2 \
  UNION ALL \
  SELECT 1 FROM store.payment_jobs WHERE kind = 'refund' AND provider = $1 AND ref = $2 \
), deferred AS ( \
  INSERT INTO store.early_reversals (provider, payment_ref, reason, order_id, reversal_ref) \
  SELECT $1, $2, $3, $4, $5 WHERE NOT EXISTS (SELECT 1 FROM known) \
  ON CONFLICT DO NOTHING \
) \
SELECT EXISTS (SELECT 1 FROM known)";

const CLEAR_MISMATCH_SQL: &str = "\
WITH given_again AS ( \
  DELETE FROM store.failed_returns WHERE provider = $1 AND payment_ref = $2 \
), cleared AS ( \
  DELETE FROM store.payment_mismatches WHERE provider = $1 AND payment_ref = $2 \
  RETURNING order_id, amount, currency, created_at \
), kept AS ( \
  INSERT INTO store.mismatch_returns (provider, payment_ref, order_id, amount, currency, received_at) \
  SELECT $1, $2, c.order_id, c.amount, c.currency, c.created_at FROM cleared c \
  ON CONFLICT DO NOTHING \
), unflagged AS ( \
  DELETE FROM store.order_attention a USING cleared c \
   WHERE a.order_id = c.order_id AND a.reason = 'payment_mismatch' \
     AND NOT EXISTS (SELECT 1 FROM store.payment_mismatches m \
                      WHERE m.order_id = c.order_id AND NOT (m.provider = $1 AND m.payment_ref = $2)) \
) \
SELECT EXISTS (SELECT 1 FROM cleared)";

pub(crate) async fn request_auto_refunds_on(
    conn: &mut PgConnection,
    after: Option<Duration>,
) -> Result<u64, sqlx::Error> {
    let Some(after) = after else {
        return Ok(0);
    };
    let queued: i64 = sqlx::query_scalar("SELECT store.queue_auto_refunds_unless_waiting($1)")
        .bind(after.as_secs_f64())
        .fetch_one(conn)
        .await?;
    Ok(queued.unsigned_abs())
}

type JobRow = (
    String,
    String,
    String,
    String,
    String,
    Option<i64>,
    Option<String>,
    i32,
    i32,
);

async fn expire_checkout(provider: &dyn PaymentProvider, job: &ClaimedJob) -> JobOutcome {
    // Only this session's answer: an order's earlier session, paid with a mismatch, says nothing about it.
    let status = || provider.session_status(&job.order_id, &job.reference);
    let closed = |answer: Result<PaymentStatus, ProviderError>| match answer {
        Ok(PaymentStatus::Expired) => Ok(JobOutcome::Done),
        Ok(PaymentStatus::Paid(p)) => Ok(JobOutcome::Paid(p)),
        Ok(PaymentStatus::Reversed(r)) => Ok(JobOutcome::Verified(r)),
        Ok(PaymentStatus::Open) => Err("the provider has not confirmed the session closed yet".to_owned()),
        Err(e) => Err(e.to_string()),
    };
    if let Ok(outcome) = closed(status().await) {
        return outcome;
    }
    let expired = provider.expire_checkout(&job.reference).await;
    match closed(status().await) {
        Ok(outcome) => outcome,
        Err(m) => JobOutcome::InFlight(expired.err().map_or(m, |e| e.to_string())),
    }
}

/// Refused for now, not for good.
pub(crate) fn paid_with_card() -> Error {
    Error::conflict("a gift card paid the order or a part of it; the shop cannot refund a part of such an order yet")
}

impl Service {
    /// Queues a refund of the order's payment; a parked refund is queued again. The order
    /// moves only when the provider's answer is verified.
    pub async fn request_refund(&self, order_id: &str) -> Result<(), Error> {
        let state: Option<(String, Option<String>, Option<String>)> =
            sqlx::query_as("SELECT state, paid_provider, payment_ref FROM store.orders WHERE id = $1")
                .bind(order_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(internal)?;
        match state {
            None => Err(Error::not_found("no such order")),
            Some((s, Some(provider), Some(payment_ref))) if s == "paid" || s == "fulfilled" => {
                self.request_refund_payment(&provider, &payment_ref).await
            }
            Some(_) => Err(Error::conflict("only a paid order is refunded")),
        }
    }

    /// Queues a refund of one payment: the paid payment of a paid order, or a payment kept as
    /// `payment_mismatch`. A parked refund is queued again; a payment refunded in part is refused.
    pub async fn request_refund_payment(&self, provider: &str, payment_ref: &str) -> Result<(), Error> {
        let outcome: String = sqlx::query_scalar("SELECT store.queue_refund($1, $2, true)")
            .bind(provider)
            .bind(payment_ref)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match outcome.as_str() {
            "queued" | "standing" => Ok(()),
            "unknown" => Err(Error::not_found("no refundable payment with that reference")),
            "partial_open" => Err(Error::conflict(
                "a partial refund of this order is not finished; the whole payment cannot be refunded",
            )),
            "partial_made" => Err(Error::conflict(
                "part of this order was already refunded; refund the rest as a partial refund",
            )),
            other => Err(internal(format!("unknown refund outcome {other:?}"))),
        }
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "only the tests run the auto-refund pass directly; the reconcile sweep calls request_auto_refunds_on"
        )
    )]
    pub(crate) async fn request_auto_refunds_after(&self, after: Option<Duration>) -> Result<u64, Error> {
        let mut conn = self.pool.acquire().await.map_err(internal)?;
        request_auto_refunds_on(&mut conn, after).await.map_err(internal)
    }

    /// Runs due payment jobs of the lane, one claimed row at a time, until none is due or `max` ran.
    pub(crate) async fn drain_payment_jobs_of(&self, lane: Lane, max: usize) -> Result<usize, Error> {
        let mut ran = 0;
        while ran < max {
            let Some(job) = self.claim_job_of(lane).await? else {
                break;
            };
            let outcome = self.attempt_job(&job).await;
            self.record_job(&job, outcome).await?;
            ran += 1;
        }
        Ok(ran)
    }

    pub(crate) async fn claim_job_of(&self, lane: Lane) -> Result<Option<ClaimedJob>, Error> {
        let row: Option<JobRow> = sqlx::query_as(CLAIM_JOB_SQL)
            .bind(JOB_LEASE.as_secs_f64())
            .bind(lane.word())
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(row.map(
            |(id, kind, order_id, provider, reference, amount, currency, attempts, generation)| ClaimedJob {
                id,
                kind,
                order_id,
                provider,
                reference,
                amount,
                currency,
                attempts,
                generation,
            },
        ))
    }

    pub(crate) async fn attempt_job(&self, job: &ClaimedJob) -> JobOutcome {
        let Some(provider) = self.holder(&job.provider) else {
            let m = format!("payment provider {:?} is not registered", job.provider);
            return if job.kind == "expire_checkout" {
                JobOutcome::InFlight(m)
            } else {
                JobOutcome::Retry(m)
            };
        };
        let failed = |e: ProviderError| match e {
            ProviderError::Rejected(m) => JobOutcome::Park(m),
            ProviderError::Unavailable(m) => JobOutcome::Retry(m),
        };
        match job.kind.as_str() {
            "expire_checkout" => expire_checkout(provider.as_ref(), job).await,
            "refund" => {
                let (Some(amount), Some(currency)) = (job.amount, job.currency.clone()) else {
                    return JobOutcome::Park("a refund job without its amount".into());
                };
                let request = RefundRequest {
                    order_id: job.order_id.clone(),
                    payment_ref: job.reference.clone(),
                    amount,
                    currency,
                    idempotency_key: job.id.clone(),
                };
                if provider.refunds_at_once() {
                    return match provider.refund(&request).await {
                        Ok(reversal_ref) => JobOutcome::Verified(VerifiedReversal {
                            order_id: request.order_id,
                            provider: job.provider.clone(),
                            payment_ref: request.payment_ref,
                            reversal_ref,
                            reason: RefundReason::Refund,
                        }),
                        Err(e) => failed(e),
                    };
                }
                let query = StatusQuery {
                    order_id: job.order_id.clone(),
                    payment_ref: Some(job.reference.clone()),
                };
                match provider.status(&query).await {
                    Ok(PaymentStatus::Reversed(r)) if r.payment_ref == job.reference => {
                        return JobOutcome::Verified(r);
                    }
                    Ok(_) => {}
                    Err(e) => return failed(e),
                }
                if let Err(e) = provider.refund(&request).await {
                    return failed(e);
                }
                match provider.status(&query).await {
                    Ok(PaymentStatus::Reversed(r)) if r.payment_ref == job.reference => JobOutcome::Verified(r),
                    Ok(_) => JobOutcome::InFlight("the provider has not confirmed the refund yet".into()),
                    Err(e) => JobOutcome::InFlight(e.to_string()),
                }
            }
            other => JobOutcome::Park(format!("unknown payment job kind {other:?}")),
        }
    }

    pub(crate) async fn record_job(&self, job: &ClaimedJob, outcome: JobOutcome) -> Result<(), Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let outcome = match outcome {
            JobOutcome::Retry(m) if job.attempts >= MAX_JOB_ATTEMPTS => JobOutcome::Park(m),
            other => other,
        };
        let (state, error) = match &outcome {
            JobOutcome::Verified(r) => match self.apply_reversal_on(&mut tx, r).await? {
                // The lookup this started may find that the money did not go back, so the request stays open.
                ReversalOutcome::InParts if job.kind == "refund" => (
                    if job.attempts >= MAX_JOB_ATTEMPTS {
                        "parked"
                    } else {
                        "pending"
                    },
                    Some("the provider reports the payment as returned; its refunds do not show it yet".to_owned()),
                ),
                _ => ("done", None),
            },
            JobOutcome::Paid(p) => {
                self.mark_paid_on(&mut tx, p).await?;
                ("done", None)
            }
            JobOutcome::Done => ("done", None),
            JobOutcome::Retry(m) | JobOutcome::InFlight(m) => ("pending", Some(m.clone())),
            JobOutcome::Park(m) => ("parked", Some(m.clone())),
        };
        if state == "parked" && job.kind == "refund" {
            // Taken before the job's row, as `store.queue_refund` does, and excludes `settle_refund_attention`.
            lock_order_on(&mut tx, &job.order_id).await?;
        }
        let won = sqlx::query(FINISH_JOB_SQL)
            .bind(&job.id)
            .bind(job.generation)
            .bind(state)
            .bind(error.as_deref())
            .bind(backoff_secs(job.attempts))
            .execute(&mut *tx)
            .await
            .map_err(internal)?
            .rows_affected()
            == 1;
        if won && state == "parked" && job.kind == "refund" {
            settle_attention_on(&mut tx, &job.order_id).await?;
        }
        tx.commit().await.map_err(internal)
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the tests' one-transaction wrapper; production calls apply_reversal_on"
        )
    )]
    pub async fn apply_reversal(&self, fact: &VerifiedReversal) -> Result<ReversalOutcome, Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let outcome = self.apply_reversal_on(&mut tx, fact).await?;
        tx.commit().await.map_err(internal)?;
        Ok(outcome)
    }

    /// Applies a provider's report of a whole payment, from an event or a status answer.
    pub async fn apply_reversal_on(
        &self,
        conn: &mut PgConnection,
        fact: &VerifiedReversal,
    ) -> Result<ReversalOutcome, Error> {
        self.apply_looked_up_on(conn, fact, None).await
    }

    /// The one refund and chargeback transition of a whole payment: emits `store.order_refunded` at most once per
    /// `(order, reason)` and releases the order's committed lines. `outside` is what a lookup of the payment's
    /// refunds, recorded in the transaction before this one, found returned outside the store's partial refunds.
    pub(crate) async fn apply_looked_up_on(
        &self,
        conn: &mut PgConnection,
        fact: &VerifiedReversal,
        outside: Option<i64>,
    ) -> Result<ReversalOutcome, Error> {
        sqlx::query(LOCK_ORDER_PRODUCTS_SQL)
            .bind(&fact.order_id)
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        let row: Option<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT source, state, paid_provider, payment_ref FROM store.orders WHERE id = $1 FOR UPDATE",
        )
        .bind(&fact.order_id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(internal)?;
        let Some((source, state, provider, payment_ref)) = row else {
            return Err(Error::not_found("no such order"));
        };
        if matches!(fact.reason, RefundReason::Refund) {
            let cleared: bool = sqlx::query_scalar(CLEAR_MISMATCH_SQL)
                .bind(&fact.provider)
                .bind(&fact.payment_ref)
                .fetch_one(&mut *conn)
                .await
                .map_err(internal)?;
            if cleared {
                settle_attention_on(conn, &fact.order_id).await?;
                return Ok(ReversalOutcome::NotThisPayment);
            }
        }
        let reason = match fact.reason {
            RefundReason::Refund => "refund",
            RefundReason::Chargeback => "chargeback",
        };
        if !matches!(state.as_str(), "paid" | "fulfilled" | "refunded" | "chargeback") {
            let mismatch: bool = sqlx::query_scalar(DEFER_REVERSAL_SQL)
                .bind(&fact.provider)
                .bind(&fact.payment_ref)
                .bind(reason)
                .bind(&fact.order_id)
                .bind(&fact.reversal_ref)
                .fetch_one(&mut *conn)
                .await
                .map_err(internal)?;
            return Ok(if mismatch {
                ReversalOutcome::NotThisPayment
            } else {
                ReversalOutcome::Deferred
            });
        }
        if provider.as_deref() != Some(fact.provider.as_str())
            || payment_ref.as_deref() != Some(fact.payment_ref.as_str())
        {
            return Ok(ReversalOutcome::NotThisPayment);
        }
        if matches!(fact.reason, RefundReason::Refund)
            && state != "refunded"
            && in_parts_on(conn, fact, outside).await?
        {
            return Ok(ReversalOutcome::InParts);
        }
        let inserted = sqlx::query(
            "INSERT INTO store.order_reversals (order_id, reason, provider, reversal_ref) \
             VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        )
        .bind(&fact.order_id)
        .bind(reason)
        .bind(&fact.provider)
        .bind(&fact.reversal_ref)
        .execute(&mut *conn)
        .await
        .map_err(internal)?
        .rows_affected();
        if inserted == 0 {
            return Ok(ReversalOutcome::Unchanged);
        }
        let next = match (fact.reason, state.as_str()) {
            (RefundReason::Refund, "chargeback") => "chargeback",
            (RefundReason::Refund, _) => "refunded",
            (RefundReason::Chargeback, _) => "chargeback",
        };
        sqlx::query("UPDATE store.orders SET state = $2, updated_at = now() WHERE id = $1")
            .bind(&fact.order_id)
            .bind(next)
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        sqlx::query("UPDATE store.order_lines SET committed = false WHERE order_id = $1 AND committed")
            .bind(&fact.order_id)
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        sqlx::query("DELETE FROM store.order_attention WHERE order_id = $1 AND reason = 'out_of_stock'")
            .bind(&fact.order_id)
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        match fact.reason {
            RefundReason::Refund => queue_card_return_on(conn, &fact.order_id).await?,
            RefundReason::Chargeback => stop_for_chargeback_on(&self.bus, conn, &fact.order_id).await?,
        }
        settle_attention_on(conn, &fact.order_id).await?;
        let refunded = storeevents::OrderRefunded {
            order_id: fact.order_id.clone(),
            reason: fact.reason,
            lines: event_lines_on(conn, &fact.order_id, &source).await?,
        };
        self.bus
            .emit_tx(AnyTx::new(&mut *conn), &storeevents::ORDER_REFUNDED, &refunded)
            .await
            .map_err(internal)?;
        Ok(ReversalOutcome::Reversed)
    }
}
