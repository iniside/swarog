//! What about an order's refunds needs an operator, and the operator's word that it was dealt with outside the
//! store. That word hides the problem and nothing more: no refund changes its state, and no money is freed.

use opsapi::Error;
use sqlx::PgConnection;

use crate::service::{internal, Service};

/// The most bytes of the note an operator settles a refund problem with.
pub(crate) const MAX_SETTLE_NOTE_BYTES: usize = 500;

/// `problem` is a key of `store.open_refund_problems`: a problem that changes gets another one and is shown again.
pub(crate) const REFUND_PROBLEMS_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.refund_settlements (
	order_id   text        NOT NULL REFERENCES store.orders (id),
	problem    text        NOT NULL,
	operator   text        NOT NULL,
	note       text        NOT NULL CHECK (octet_length(note) BETWEEN 1 AND 500),
	created_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT refund_settlements_pkey PRIMARY KEY (order_id, problem)
);
"#;

pub(crate) const REFUND_PROBLEMS_FUNCTIONS_DDL: &str = r#"
-- The state of the refund of a whole payment that partial refunds must not stand beside, NULL without one. A
-- parked one beside a part the provider made does not count: the provider cannot hold both, and
-- store.queue_refund does not send it again while that part stands.
CREATE OR REPLACE FUNCTION store.standing_whole_refund(p_provider text, p_ref text) RETURNS text
LANGUAGE sql STABLE AS $fn$
	SELECT j.state FROM store.payment_jobs j
	 WHERE j.kind = 'refund' AND j.provider = p_provider AND j.ref = p_ref
	   AND NOT (j.state = 'parked' AND EXISTS (
	           SELECT 1 FROM store.partial_refunds r
	            WHERE r.order_id = j.order_id AND r.provider = j.provider AND r.payment_ref = j.ref AND r.state = 'done'))
$fn$;

CREATE OR REPLACE FUNCTION store.open_refund_problems(p_order text)
RETURNS TABLE (problem text, kind text, amount bigint, currency text, detail text)
LANGUAGE sql STABLE AS $fn$
	WITH o AS (SELECT * FROM store.orders WHERE id = p_order),
	made AS (
		SELECT p.made AS amount FROM store.refunded_in_parts(p_order) p
	),
	found (problem, kind, amount, currency, detail) AS (
		SELECT 'partial:' || r.id || ':' || r.state
		       || CASE WHEN r.state = 'parked' THEN ':' || extract(epoch FROM r.updated_at) ELSE '' END,
		       'part_unclear', r.lines_amount + r.delivery_amount, r.currency, r.last_error
		  FROM store.partial_refunds r, o
		 WHERE r.order_id = o.id AND (r.state = 'parked' OR (r.state = 'sent' AND o.state = 'chargeback'))
		UNION ALL
		SELECT 'job:' || j.id, 'whole_parked', j.amount, j.currency, j.last_error
		  FROM store.payment_jobs j, o
		 WHERE (o.state IN ('paid', 'fulfilled')
		        OR EXISTS (SELECT 1 FROM store.failed_returns f WHERE f.provider = j.provider AND f.payment_ref = j.ref))
		   AND j.kind = 'refund' AND j.provider = o.paid_provider
		   AND j.ref = o.payment_ref AND j.state = 'parked'
		   AND store.standing_whole_refund(j.provider, j.ref) IS NOT NULL
		UNION ALL
		-- Under a key of its own: when the made part fails later, the parked refund is a new problem.
		SELECT 'job:' || j.id || ':rest', 'rest_left', (o.total - made.amount)::bigint, o.currency, j.last_error
		  FROM store.payment_jobs j, o, made
		 WHERE o.state IN ('paid', 'fulfilled') AND j.kind = 'refund' AND j.provider = o.paid_provider
		   AND j.ref = o.payment_ref AND j.state = 'parked'
		   AND store.standing_whole_refund(j.provider, j.ref) IS NULL AND made.amount < o.total
		UNION ALL
		SELECT 'job:' || j.id, 'mismatch_parked', j.amount, j.currency, j.last_error
		  FROM store.payment_mismatches m
		  JOIN store.payment_jobs j ON j.kind = 'refund' AND j.provider = m.provider AND j.ref = m.payment_ref
		 WHERE m.order_id = p_order AND j.state = 'parked'
		UNION ALL
		SELECT 'returned:' || t.provider || ':' || t.payment_ref || ':' || t.outside_amount,
		       'outside', t.outside_amount, o.currency, NULL
		  FROM store.returned_payments t, o
		 WHERE o.state <> 'refunded' AND t.provider = o.paid_provider AND t.payment_ref = o.payment_ref
		   AND t.outside_amount > 0
		UNION ALL
		SELECT 'returned:' || t.provider || ':' || t.payment_ref || ':unclear',
		       'returned_unclear', store.payment_amount(o.id, t.provider), o.currency, t.last_error
		  FROM store.returned_payments t, o
		 WHERE o.state <> 'refunded' AND t.provider = o.paid_provider AND t.payment_ref = o.payment_ref
		   AND t.state = 'unclear'
		UNION ALL
		SELECT 'card:' || c.id || ':refused', 'card_refused', c.amount, c.currency, c.last_error
		  FROM store.order_cards c WHERE c.order_id = p_order AND c.state = 'refused'
		UNION ALL
		-- An older store refunded the order and queued no return for its card: the worker does.
		SELECT 'card:' || c.id || ':kept', 'card_kept', store.card_left(o.id), c.currency, NULL
		  FROM store.order_cards c, o
		 WHERE c.order_id = o.id AND o.state = 'refunded' AND o.paid_provider <> 'giftcards'
		   AND c.state NOT IN ('asking', 'releasing', 'released')
		   AND store.card_left(o.id) > 0
		UNION ALL
		SELECT 'card:' || r.order_card_id || ':return:' || r.part || ':' || r.state,
		       CASE r.state WHEN 'refused' THEN 'card_return_refused' ELSE 'card_return_unclear' END,
		       r.amount, r.currency, r.last_error
		  FROM store.card_returns r WHERE r.order_id = p_order AND r.state IN ('refused', 'unclear')
		UNION ALL
		-- Let go by the store, and not asked about any more: giftcards says that it is spent.
		SELECT 'card:' || c.id || ':not-released', 'card_not_released', c.amount, c.currency, c.last_error
		  FROM store.order_cards c
		 WHERE c.order_id = p_order AND c.state = 'releasing' AND c.next_attempt_at IS NULL
		UNION ALL
		-- Without the share that stays on a gift card. A failed refund is shown until a later one for the same lines was made, or a whole refund is on its way or
		-- done. A parked one does not hide it: the operator may have settled that before this failure.
		SELECT 'partial:' || f.id || ':failed:' || extract(epoch FROM f.updated_at),
		       'part_failed', f.lines_amount + f.delivery_amount - k.lines_amount - k.delivery_amount, f.currency, f.last_error
		  FROM store.partial_refunds f CROSS JOIN LATERAL store.refund_on_card(f.id) k, o
		 WHERE f.order_id = o.id AND f.state = 'failed' AND o.state IN ('paid', 'fulfilled')
		   AND COALESCE(store.standing_whole_refund(o.paid_provider, o.payment_ref), 'parked') = 'parked'
		   AND NOT EXISTS (
		       SELECT 1 FROM store.partial_refunds n
		        WHERE n.order_id = o.id AND n.state = 'done' AND n.created_at > f.updated_at
		          AND NOT EXISTS (
		              SELECT 1 FROM store.partial_refund_lines fl WHERE fl.refund_id = f.id AND NOT EXISTS (
		                     SELECT 1 FROM store.partial_refund_lines nl
		                      WHERE nl.refund_id = n.id AND nl.idx = fl.idx)))
	)
	SELECT f.problem, f.kind, f.amount, f.currency, f.detail FROM found f
	 WHERE NOT EXISTS (SELECT 1 FROM store.refund_settlements s
	                    WHERE s.order_id = p_order AND s.problem = f.problem)
$fn$;

-- One value for everything open at a moment, so that an operator settles only what the form showed.
CREATE OR REPLACE FUNCTION store.refund_problems_seen(p_order text) RETURNS text
LANGUAGE sql STABLE AS $fn$
	SELECT md5(COALESCE(string_agg(p.problem, E'\n' ORDER BY p.problem), '')) FROM store.open_refund_problems(p_order) p
$fn$;

-- Sets or clears `refund_failed` from everything that needs it, and ends a parked refund of a payment that was
-- returned meanwhile. The caller holds the order's lock, also where a refund is parked: without it a parking that
-- commits meanwhile would lose its flag.
CREATE OR REPLACE FUNCTION store.settle_refund_attention(p_order text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $fn$
BEGIN
	UPDATE store.payment_jobs j SET state = 'done', last_error = NULL, updated_at = now()
	 WHERE j.order_id = p_order AND j.kind = 'refund' AND j.state = 'parked'
	   AND NOT EXISTS (SELECT 1 FROM store.payment_mismatches m
	                    WHERE m.provider = j.provider AND m.payment_ref = j.ref)
	   AND NOT EXISTS (SELECT 1 FROM store.failed_returns f WHERE f.provider = j.provider AND f.payment_ref = j.ref)
	   AND NOT EXISTS (SELECT 1 FROM store.orders o
	                    WHERE o.paid_provider = j.provider AND o.payment_ref = j.ref
	                      AND NOT EXISTS (SELECT 1 FROM store.order_reversals v
	                                       WHERE v.order_id = o.id AND v.reason = 'refund'));
	IF EXISTS (SELECT 1 FROM store.open_refund_problems(p_order)) THEN
		INSERT INTO store.order_attention (order_id, reason) VALUES (p_order, 'refund_failed') ON CONFLICT DO NOTHING;
	ELSE
		DELETE FROM store.order_attention a WHERE a.order_id = p_order AND a.reason = 'refund_failed';
	END IF;
END
$fn$;

CREATE OR REPLACE FUNCTION store.settle_refund_problems(p_order text, p_seen text, p_operator text, p_note text)
RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
BEGIN
	PERFORM 1 FROM store.orders o WHERE o.id = p_order FOR NO KEY UPDATE;
	IF NOT FOUND THEN
		RETURN 'no_order';
	END IF;
	IF store.refund_problems_seen(p_order) <> p_seen THEN
		RETURN 'changed';
	END IF;
	INSERT INTO store.refund_settlements (order_id, problem, operator, note)
	SELECT p_order, p.problem, p_operator, p_note FROM store.open_refund_problems(p_order) p
	ON CONFLICT DO NOTHING;
	-- The operator dealt with it another way, so a card that did not answer is not asked for it again.
	UPDATE store.card_returns r
	   SET next_attempt_at = NULL, ended_at = now(), generation = r.generation + 1, updated_at = now()
	 WHERE r.order_id = p_order AND r.state = 'unclear' AND r.next_attempt_at IS NOT NULL;
	PERFORM store.settle_refund_attention(p_order);
	RETURN 'settled';
END
$fn$;
"#;

const OPEN_SQL: &str = "\
SELECT store.refund_problems_seen(o.id), p.kind, p.amount, p.currency, p.detail \
  FROM store.orders o LEFT JOIN LATERAL store.open_refund_problems(o.id) p ON true \
 WHERE o.id = $1 ORDER BY p.problem";

type OpenRow = (String, Option<String>, Option<i64>, Option<String>, Option<String>);

/// One thing about an order's refunds that needs an operator; the amount is minor units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RefundProblem {
    pub(crate) kind: String,
    pub(crate) amount: Option<i64>,
    pub(crate) currency: Option<String>,
    pub(crate) detail: Option<String>,
}

/// The problems open now; `seen` names exactly these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpenProblems {
    pub(crate) seen: String,
    pub(crate) problems: Vec<RefundProblem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettleOutcome {
    Settled,
    /// Other problems are open than the operator saw; nothing was written.
    Changed,
}

/// Brings the order's `refund_failed` in line with what still needs an operator. The caller holds the order's
/// lock.
pub(crate) async fn settle_attention_on(conn: &mut PgConnection, order_id: &str) -> Result<(), Error> {
    sqlx::query("SELECT store.settle_refund_attention($1)")
        .bind(order_id)
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

impl Service {
    pub(crate) async fn open_refund_problems(&self, order_id: &str) -> Result<OpenProblems, Error> {
        let rows: Vec<OpenRow> = sqlx::query_as(OPEN_SQL)
            .bind(order_id)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let Some((seen, ..)) = rows.first().cloned() else {
            return Err(Error::not_found("no such order"));
        };
        let problems = rows
            .into_iter()
            .filter_map(|(_, kind, amount, currency, detail)| {
                Some(RefundProblem {
                    kind: kind?,
                    amount,
                    currency,
                    detail,
                })
            })
            .collect();
        Ok(OpenProblems { seen, problems })
    }

    /// Records that an operator dealt with the problems `seen` names, and clears `refund_failed`.
    pub(crate) async fn settle_refund_problems(
        &self,
        order_id: &str,
        seen: &str,
        operator: &str,
        note: &str,
    ) -> Result<SettleOutcome, Error> {
        if note.is_empty() || note.len() > MAX_SETTLE_NOTE_BYTES {
            return Err(Error::invalid(format!(
                "the note must be 1..={MAX_SETTLE_NOTE_BYTES} bytes"
            )));
        }
        let outcome: String = sqlx::query_scalar("SELECT store.settle_refund_problems($1, $2, $3, $4)")
            .bind(order_id)
            .bind(seen)
            .bind(operator)
            .bind(note)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match outcome.as_str() {
            "settled" => Ok(SettleOutcome::Settled),
            "changed" => Ok(SettleOutcome::Changed),
            "no_order" => Err(Error::not_found("no such order")),
            other => Err(internal(format!("unknown settle outcome {other:?}"))),
        }
    }
}

#[cfg(test)]
#[path = "refund_problems_tests.rs"]
mod tests;
