//! What the providers paid out, copied from the module `payments` line by line, each line beside the order it is of. An
//! event only makes a payout due; a worker asks how it stands and takes one page of its lines per transaction. Nothing here
//! moves money or changes an order.

use std::sync::Arc;

use opsapi::Error;
use paymentsapi::{Payout, PayoutLinePage, PayoutLinesAnswer, Payouts, MAX_PAYOUT_LINES};
use sqlx::PgConnection;

use crate::recurring_charges::answer;
use crate::refunds::{backoff_secs, JOB_LEASE};
use crate::service::{internal, Service};

pub(crate) const PAYOUT_CHANGED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "store.payments-payout-changed.v1",
    start: bus::StartPosition::Genesis,
};

/// `payouts`: `id` is the id at `payments`; what stands between `provider` and `failed_at` is its last answer, NULL before
/// the first one. All lines are here once `copied_at` is set, so a payout is complete when that is set and `state` is
/// `closed`; one that fails later keeps its lines. `place` is where the next page starts. Nothing is to be asked while
/// `next_attempt_at` is null. `created_at` is when the store first heard of it.
///
/// `payout_lines`: `idx` is the order `payments` gives them in. `paid_provider` and `paid_ref` name the payment as
/// `store.orders` does: `payments` and the charge's key for a charge of the store, else the provider and its reference.
/// `not_ours`: of a charge another module asked for. `difference` is NULL when there is none; without one and without an
/// `order_id` the line needs no order. `checked_at` is the last time it was matched.
///
/// The words have no closed list, as a constraint of a table that is there cannot be widened. `order_id` has no foreign
/// key: its check would wait for, and hold up, whoever works on the order.
pub(crate) const PAYOUTS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.payouts (
	id              text        CONSTRAINT payouts_pkey PRIMARY KEY,
	provider        text        NOT NULL,
	reference       text,
	currency        text,
	net             bigint,
	arrives_on      date,
	state           text,
	reason          text,
	detail          text,
	closed_at       timestamptz,
	failed_at       timestamptz,
	place           bigint,
	copied_at       timestamptz,
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS store.payout_lines (
	payout_id     text        NOT NULL REFERENCES store.payouts (id),
	line_ref      text        NOT NULL,
	idx           bigint      NOT NULL,
	kind          text        NOT NULL,
	provider_kind text        NOT NULL,
	amount        bigint      NOT NULL,
	fee           bigint      NOT NULL,
	net           bigint      NOT NULL,
	own_amount    bigint,
	own_currency  text,
	payment_ref   text,
	refund_ref    text,
	charge_id     text,
	charge_caller text,
	charge_key    text,
	made_at       timestamptz NOT NULL,
	paid_provider text,
	paid_ref      text,
	not_ours      boolean     NOT NULL DEFAULT false,
	order_id      text,
	difference    text,
	checked_at    timestamptz NOT NULL DEFAULT now(),
	created_at    timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT payout_lines_pkey PRIMARY KEY (payout_id, line_ref),
	CONSTRAINT payout_lines_idx_key UNIQUE (payout_id, idx)
);
"#;

pub(crate) const PAYOUTS_FUNCTIONS_DDL: &str = r#"
-- Finds the orders of the lines (p_payouts[i], p_lines[i]) and what does not fit. A line that is matched without a
-- difference, or is not ours, stays as it is.
-- `no_order`: nobody here knows the payment. `mismatch`: a payment that did not pay its order. `amount`: another amount or
-- currency than here. `unknown_refund`: no refund here explains it.
CREATE OR REPLACE FUNCTION store.match_payout_lines(p_payouts text[], p_lines text[]) RETURNS void
LANGUAGE sql VOLATILE AS $fn$
	UPDATE store.payout_lines l SET order_id = f.order_id, difference = f.difference, checked_at = now()
	  FROM (
		SELECT a.payout_id, a.line_ref, paid.order_id,
		       CASE
		       WHEN a.kind = 'fee' OR (a.kind = 'other' AND a.paid_ref IS NULL) THEN NULL
		       WHEN paid.order_id IS NULL THEN 'no_order'
		       WHEN a.kind IN ('refund', 'refund_failed') THEN
		            CASE
		            WHEN part.amount IS NOT NULL THEN
		                 CASE WHEN (a.own_amount, a.own_currency) IS DISTINCT FROM (part.amount, part.currency)
		                      THEN 'amount' END
		            -- A whole refund can be made in several pieces, and only the last one's reference is kept.
		            WHEN paid.whole_back THEN
		                 CASE WHEN a.own_currency = paid.currency AND a.own_amount <= paid.worth
		                      THEN NULL ELSE 'amount' END
		            ELSE 'unknown_refund'
		            END
		       WHEN paid.mismatched THEN 'mismatch'
		       WHEN a.kind = 'payment' AND (a.own_amount, a.own_currency) IS DISTINCT FROM (paid.worth, paid.currency)
		       THEN 'amount'
		       END AS difference
		  FROM unnest(p_payouts, p_lines) AS u(payout_id, line_ref)
		  JOIN store.payout_lines a ON a.payout_id = u.payout_id AND a.line_ref = u.line_ref
		  LEFT JOIN LATERAL (
			SELECT * FROM (
				-- `worth` is what the payment of the order was worth.
				SELECT 0 AS pick, o.id AS order_id, store.payment_amount(o.id, o.paid_provider) AS worth, o.currency, false AS mismatched,
				       EXISTS (SELECT 1 FROM store.order_reversals v
				                WHERE v.order_id = o.id AND v.reason = 'refund') AS whole_back
				  FROM store.orders o WHERE o.paid_provider = a.paid_provider AND o.payment_ref = a.paid_ref
				UNION ALL
				SELECT 1, r.order_id, r.amount, r.currency, true, true
				  FROM store.mismatch_returns r WHERE r.provider = a.paid_provider AND r.payment_ref = a.paid_ref
				UNION ALL
				SELECT 2, m.order_id, m.amount, m.currency, true, false
				  FROM store.payment_mismatches m WHERE m.provider = a.paid_provider AND m.payment_ref = a.paid_ref
			) known ORDER BY known.pick LIMIT 1
		  ) paid ON true
		  LEFT JOIN LATERAL (
			SELECT r.lines_amount + r.delivery_amount AS amount, r.currency FROM store.partial_refunds r
			 WHERE r.order_id = paid.order_id AND r.provider = a.paid_provider AND r.payment_ref = a.paid_ref
			   AND r.provider_ref = a.refund_ref
			 LIMIT 1
		  ) part ON true
		 WHERE NOT a.not_ours AND (a.order_id IS NULL OR a.difference IS NOT NULL)
	  ) f
	 WHERE l.payout_id = f.payout_id AND l.line_ref = f.line_ref
$fn$;

-- Keeps one page of the lines of a payout, as `payments` gave it, and matches them; a line that is here stays. Whether all
-- lines here now add up to the net of the payout. The caller holds the row of the payout.
CREATE OR REPLACE FUNCTION store.keep_payout_lines(p_payout text, p_lines jsonb) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_refs text[];
BEGIN
	WITH kept AS (
		INSERT INTO store.payout_lines (payout_id, line_ref, idx, kind, provider_kind, amount, fee, net, own_amount,
		       own_currency, payment_ref, refund_ref, charge_id, charge_caller, charge_key, made_at, not_ours,
		       paid_provider, paid_ref)
		SELECT p.id, l.reference, n.at + COALESCE((SELECT max(h.idx) FROM store.payout_lines h WHERE h.payout_id = p.id), 0),
		       l.kind, l.provider_kind, l.amount, l.fee, l.net, l.own_amount, l.own_currency, l.payment_ref, l.refund_ref,
		       l.charge ->> 'id', l.charge ->> 'caller', l.charge ->> 'key', l.made_at, c.is_charge AND NOT c.ours,
		       CASE WHEN c.ours THEN 'payments' WHEN NOT c.is_charge THEN p.provider END,
		       CASE WHEN c.ours THEN l.charge ->> 'key' WHEN NOT c.is_charge THEN l.payment_ref END
		  FROM store.payouts p
		 CROSS JOIN jsonb_array_elements(p_lines) WITH ORDINALITY AS n(line, at)
		 CROSS JOIN LATERAL jsonb_to_record(n.line) AS l(reference text, kind text, provider_kind text, amount bigint,
		       fee bigint, net bigint, own_amount bigint, own_currency text, payment_ref text, refund_ref text,
		       charge jsonb, made_at timestamptz)
		 CROSS JOIN LATERAL (SELECT l.charge IS NOT NULL AS is_charge,
		                            COALESCE(l.charge ->> 'caller' = 'store', false) AS ours) c
		 WHERE p.id = p_payout
		ON CONFLICT (payout_id, line_ref) DO NOTHING RETURNING line_ref
	)
	SELECT array_agg(k.line_ref) INTO v_refs FROM kept k;
	IF v_refs IS NOT NULL THEN
		PERFORM store.match_payout_lines(array_fill(p_payout, ARRAY[cardinality(v_refs)]), v_refs);
	END IF;
	RETURN (SELECT p.net = COALESCE((SELECT sum(l.net) FROM store.payout_lines l WHERE l.payout_id = p.id), 0)
	          FROM store.payouts p WHERE p.id = p_payout);
END
$fn$;
"#;

/// A later generation, so a pass that asked before the change does not end the row's turn.
const HEARD_SQL: &str = "\
INSERT INTO store.payouts AS p (id, provider) VALUES ($1, $2) \
ON CONFLICT (id) DO UPDATE SET generation = p.generation + 1, attempts = 0, next_attempt_at = now()";

const CLAIM_SQL: &str = "\
WITH due AS ( \
  SELECT id FROM store.payouts WHERE next_attempt_at <= now() \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE store.payouts p SET attempts = p.attempts + 1, generation = p.generation + 1, \
       next_attempt_at = now() + make_interval(secs => $1) \
  FROM due WHERE p.id = due.id \
RETURNING p.id, p.place, p.copied_at IS NOT NULL AS copied, p.attempts, p.generation";

const TOLD_SQL: &str = "\
UPDATE store.payouts p \
   SET provider = t.provider, reference = t.reference, currency = t.currency, net = t.net, arrives_on = t.arrives_on, \
       state = t.state, reason = t.reason, detail = t.detail, closed_at = t.closed_at, failed_at = t.failed_at \
  FROM jsonb_to_record($3::jsonb) AS t(provider text, reference text, currency text, net bigint, arrives_on date, \
       state text, reason text, detail text, closed_at timestamptz, failed_at timestamptz) \
 WHERE p.id = $1 AND p.generation = $2";

/// Ends the pass of the claim; without `$5` nothing more is to be asked. A page that is followed by another takes back only
/// its own attempt, so the pauses also grow for a payout of several pages that never adds up.
const MOVE_SQL: &str = "\
UPDATE store.payouts \
   SET place = $3, copied_at = CASE WHEN $4 THEN now() ELSE copied_at END, \
       next_attempt_at = now() + make_interval(secs => $5), last_error = $6, \
       attempts = CASE WHEN $6::text IS NOT NULL THEN attempts WHEN $5::float8 IS NULL THEN 0 ELSE attempts - 1 END, updated_at = now() \
 WHERE id = $1 AND generation = $2";

#[derive(sqlx::FromRow)]
pub(crate) struct ClaimedPayout {
    id: String,
    place: Option<i64>,
    copied: bool,
    attempts: i32,
    generation: i32,
}

/// How a payout stands at `payments`, with the next page of its lines when it gives them out and not all are here.
pub(crate) struct Told {
    payout: Payout,
    page: Option<PayoutLinePage>,
}

/// Has the payout looked at soon; how it stands is asked for, never taken from the event.
pub(crate) async fn heard(conn: &mut PgConnection, payout_id: &str, provider: &str) -> Result<(), bus::Error> {
    sqlx::query(HEARD_SQL)
        .bind(payout_id)
        .bind(provider)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

impl Service {
    /// Called once, before the first request.
    pub(crate) fn connect_payouts(&self, payouts: Arc<dyn Payouts>) {
        let _ = self.payouts.set(payouts);
    }

    /// Asks about the due payouts, one page of one payout at a time. An error ends only the turn of its own payout, which
    /// is due again after its lease.
    pub(crate) async fn drain_payouts(&self, max: usize) -> Result<usize, Error> {
        for ran in 0..max {
            let Some(claimed) = self.claim_payout().await? else {
                return Ok(ran);
            };
            // No transaction spans the question.
            let told = self.ask_payout(&claimed).await;
            if let Err(e) = self.record_payout(&claimed, told).await {
                tracing::warn!(payout_id = %claimed.id, error = %e.msg, "store: a payout was not recorded; asking again");
            }
        }
        Ok(max)
    }

    pub(crate) async fn claim_payout(&self) -> Result<Option<ClaimedPayout>, Error> {
        sqlx::query_as(CLAIM_SQL)
            .bind(JOB_LEASE.as_secs_f64())
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)
    }

    pub(crate) async fn ask_payout(&self, claimed: &ClaimedPayout) -> Result<Told, Error> {
        let payouts = self
            .payouts
            .get()
            .ok_or_else(|| Error::unavailable("payments is not connected"))?;
        let payout = answer(payouts.payout(claimed.id.clone()))
            .await?
            .ok_or_else(|| Error::unavailable("payments knows no such payout"))?;
        if payout.closed_at.is_none() || claimed.copied {
            return Ok(Told { payout, page: None });
        }
        let asked = payouts.payout_lines(claimed.id.clone(), claimed.place, MAX_PAYOUT_LINES);
        match answer(asked).await? {
            PayoutLinesAnswer::Lines(page) if page.next.is_some() && page.next <= claimed.place => {
                Err(Error::unavailable("payments gives the same lines again"))
            }
            PayoutLinesAnswer::Lines(page) => Ok(Told {
                payout,
                page: Some(page),
            }),
            PayoutLinesAnswer::NotClosed | PayoutLinesAnswer::NoSuchPayout => {
                Err(Error::unavailable("payments gives no lines of a payout it has closed"))
            }
        }
    }

    pub(crate) async fn record_payout(&self, claimed: &ClaimedPayout, told: Result<Told, Error>) -> Result<(), Error> {
        let pause = Some(backoff_secs(claimed.attempts));
        // No page of its lines is to follow.
        let all_told = matches!(&told, Ok(Told { page, .. }) if page.as_ref().is_none_or(|p| p.next.is_none()));
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let (place, copied, after_secs, error) = match told {
            Err(e) => {
                tracing::warn!(payout_id = %claimed.id, error = %e.msg, "store: a payout has no answer; asking again");
                (claimed.place, false, pause, Some(e.msg))
            }
            Ok(Told { payout, page }) => {
                let held = sqlx::query(TOLD_SQL)
                    .bind(&claimed.id)
                    .bind(claimed.generation)
                    .bind(serde_json::to_string(&payout).map_err(internal)?)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
                if held.rows_affected() == 0 {
                    return Ok(());
                }
                match page {
                    None => (claimed.place, false, None, None),
                    Some(page) => {
                        let adds_up: bool = sqlx::query_scalar("SELECT store.keep_payout_lines($1, $2::jsonb)")
                            .bind(&claimed.id)
                            .bind(serde_json::to_string(&page.lines).map_err(internal)?)
                            .fetch_one(&mut *tx)
                            .await
                            .map_err(internal)?;
                        match page.next {
                            Some(next) => (Some(next), false, Some(0.0), None),
                            None if adds_up => (None, true, None, None),
                            None => {
                                tracing::warn!(payout_id = %claimed.id, "store: the lines of a payout do not add up");
                                let why = "the lines do not add up to the net of the payout".to_owned();
                                (None, false, pause, Some(why))
                            }
                        }
                    }
                }
            }
        };
        if all_told {
            sqlx::query("SELECT store.settle_payout_missing($1)")
                .bind(&claimed.id)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
        }
        sqlx::query(MOVE_SQL)
            .bind(&claimed.id)
            .bind(claimed.generation)
            .bind(place)
            .bind(copied)
            .bind(after_secs)
            .bind(error)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }
}

#[cfg(test)]
#[path = "payouts_tests.rs"]
pub(crate) mod tests;
