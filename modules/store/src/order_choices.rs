//! What a customer decides about an order with a problem: to wait for missing stock or take the whole money back,
//! and to have a mismatched payment of an unpaid order returned. Both decide under the order's lock and refund
//! only through `store.queue_refund`.

use opsapi::Error;
use storeapi::{MismatchState, MismatchedPayment, ProblemAnswer, ProblemChoice, ProblemRefusal, StockDecision};

use crate::refunds::paid_with_card;
use crate::service::{internal, Service};

/// `mismatch_returns` keeps a mismatched payment past its `payment_mismatches` row, which goes with the refund.
/// `asked_at` is the customer's request, NULL for a payment the customer did not ask back.
pub(crate) const ORDER_CHOICES_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.stock_choices (
	order_id  text        CONSTRAINT stock_choices_pkey PRIMARY KEY REFERENCES store.orders (id),
	choice    text        NOT NULL CHECK (choice IN ('wait', 'refund')),
	chosen_at timestamptz NOT NULL,
	revision  bigint      NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS store.mismatch_returns (
	provider    text        NOT NULL,
	payment_ref text        NOT NULL,
	order_id    text        NOT NULL REFERENCES store.orders (id),
	amount      bigint      NOT NULL,
	currency    text        NOT NULL,
	received_at timestamptz NOT NULL,
	asked_at    timestamptz,
	CONSTRAINT mismatch_returns_pkey PRIMARY KEY (provider, payment_ref)
);
"#;

/// In both `choose_*` functions what is checked is read after the lock, in statements of their own: a snapshot
/// older than it misses what its holder committed.
pub(crate) const ORDER_CHOICES_FUNCTIONS_DDL: &str = r#"
-- What each choice for a paid order short of stock would be answered: NULL when it would be newly taken.
CREATE OR REPLACE FUNCTION store.stock_choice_answers(p_order text) RETURNS TABLE (choice text, answer text)
LANGUAGE sql STABLE AS $fn$
	SELECT k.choice,
	       CASE WHEN c.choice = k.choice THEN 'accepted'
	            WHEN c.choice = 'refund' THEN 'refund_chosen'
	            WHEN o.state = 'chargeback' THEN 'charged_back'
	            WHEN o.state = 'refunded' THEN 'refund_begun'
	            WHEN o.state = 'fulfilled' THEN 'fulfilled'
	            WHEN o.state <> 'paid' THEN 'not_paid'
	            WHEN NOT EXISTS (SELECT 1 FROM store.order_attention a
	                              WHERE a.order_id = o.id AND a.reason = 'out_of_stock') THEN 'not_short'
	            WHEN EXISTS (SELECT 1 FROM store.payment_jobs j
	                          WHERE j.kind = 'refund' AND j.provider = o.paid_provider AND j.ref = o.payment_ref)
	              OR EXISTS (SELECT 1 FROM store.partial_refunds r WHERE r.order_id = o.id AND r.state <> 'failed')
	              OR EXISTS (SELECT 1 FROM store.returned_payments t
	                          WHERE t.provider = o.paid_provider AND t.payment_ref = o.payment_ref
	                            AND (t.state <> 'settled' OR t.outside_amount > 0)) THEN 'refund_begun'
	            WHEN k.choice = 'refund' AND store.card_part(o.id) IS NOT NULL THEN 'gift_card' END
	  FROM store.orders o
	 CROSS JOIN (VALUES ('wait'::text), ('refund'::text)) k (choice)
	  LEFT JOIN store.stock_choices c ON c.order_id = o.id
	 WHERE o.id = p_order
$fn$;

CREATE OR REPLACE FUNCTION store.choose_for_short_order(p_order text, p_user text, p_choice text) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_order  store.orders%ROWTYPE;
	v_answer text;
	v_queued text;
BEGIN
	SELECT o.* INTO v_order FROM store.orders o WHERE o.id = p_order AND o.user_id = p_user FOR NO KEY UPDATE;
	IF NOT FOUND THEN
		RETURN 'no_order';
	END IF;

	SELECT s.answer INTO v_answer FROM store.stock_choice_answers(p_order) s WHERE s.choice = p_choice;
	IF v_answer IS NOT NULL THEN
		RETURN v_answer;
	END IF;

	IF p_choice = 'refund' THEN
		v_queued := store.queue_refund(v_order.paid_provider, v_order.payment_ref, false);
		IF v_queued <> 'queued' THEN
			RAISE EXCEPTION 'the refund of order % was not queued: %', p_order, v_queued;
		END IF;
	END IF;
	INSERT INTO store.stock_choices AS c (order_id, choice, chosen_at) VALUES (p_order, p_choice, clock_timestamp())
	ON CONFLICT (order_id) DO UPDATE SET choice = excluded.choice, chosen_at = excluded.chosen_at,
	       revision = c.revision + 1;
	RETURN 'accepted';
END
$fn$;

CREATE OR REPLACE FUNCTION store.choose_mismatch_return(p_order text, p_user text) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_state   text;
	v_unpaid  boolean;
	v_payment store.payment_mismatches%ROWTYPE;
	v_queued  text;
BEGIN
	SELECT o.state INTO v_state FROM store.orders o WHERE o.id = p_order AND o.user_id = p_user FOR NO KEY UPDATE;
	IF NOT FOUND THEN
		RETURN 'no_order';
	END IF;
	v_unpaid := v_state IN ('pending', 'cancelled');

	IF v_unpaid THEN
		FOR v_payment IN
			SELECT m.* FROM store.payment_mismatches m
			 WHERE m.order_id = p_order AND NOT EXISTS (
			       SELECT 1 FROM store.mismatch_returns r
			        WHERE r.provider = m.provider AND r.payment_ref = m.payment_ref AND r.asked_at IS NOT NULL)
		LOOP
			v_queued := store.queue_refund(v_payment.provider, v_payment.payment_ref, false);
			IF v_queued NOT IN ('queued', 'standing') THEN
				RAISE EXCEPTION 'the refund of a mismatched payment of order % was not queued: %', p_order, v_queued;
			END IF;
			INSERT INTO store.mismatch_returns (provider, payment_ref, order_id, amount, currency, received_at, asked_at)
			VALUES (v_payment.provider, v_payment.payment_ref, p_order, v_payment.amount, v_payment.currency,
			        v_payment.created_at, clock_timestamp())
			ON CONFLICT (provider, payment_ref) DO UPDATE SET asked_at = excluded.asked_at;
		END LOOP;
	END IF;

	IF EXISTS (SELECT 1 FROM store.mismatch_returns r WHERE r.order_id = p_order AND r.asked_at IS NOT NULL) THEN
		RETURN 'accepted';
	END IF;
	RETURN CASE WHEN v_unpaid THEN 'no_mismatch' ELSE 'already_paid' END;
END
$fn$;

-- An operator's refund, or an older store, leaves only the job of a payment that was given back.
CREATE OR REPLACE FUNCTION store.mismatched_payments(p_order text)
RETURNS TABLE (provider text, payment_ref text, amount bigint, currency text, received_at timestamptz, state text)
LANGUAGE sql STABLE AS $fn$
	SELECT k.provider, k.payment_ref, k.amount, k.currency, k.received_at,
	       CASE WHEN j.state = 'done' OR NOT k.held THEN 'returned'
	            WHEN j.id IS NOT NULL THEN 'asked' ELSE 'held' END
	  FROM (SELECT m.provider, m.payment_ref, m.amount, m.currency, m.created_at AS received_at, true AS held
	          FROM store.payment_mismatches m WHERE m.order_id = p_order
	        UNION ALL
	        SELECT r.provider, r.payment_ref, r.amount, r.currency, r.received_at, false
	          FROM store.mismatch_returns r
	         WHERE r.order_id = p_order AND NOT EXISTS (
	               SELECT 1 FROM store.payment_mismatches m
	                WHERE m.provider = r.provider AND m.payment_ref = r.payment_ref)
	        UNION ALL
	        SELECT g.provider, g.ref, g.amount, g.currency, g.created_at, false
	          FROM store.payment_jobs g JOIN store.orders o ON o.id = g.order_id
	         WHERE g.order_id = p_order AND g.kind = 'refund' AND g.amount IS NOT NULL AND g.currency IS NOT NULL
	           AND (g.provider, g.ref) IS DISTINCT FROM (o.paid_provider, o.payment_ref)
	           AND NOT EXISTS (SELECT 1 FROM store.payment_mismatches m
	                            WHERE m.provider = g.provider AND m.payment_ref = g.ref)
	           AND NOT EXISTS (SELECT 1 FROM store.mismatch_returns r
	                            WHERE r.provider = g.provider AND r.payment_ref = g.ref)) k
	  LEFT JOIN store.payment_jobs j ON j.kind = 'refund' AND j.provider = k.provider AND j.ref = k.payment_ref
$fn$;
"#;

const CHOOSE_FOR_SHORT_SQL: &str = "SELECT store.choose_for_short_order($1, $2, $3)";
const CHOOSE_MISMATCH_RETURN_SQL: &str = "SELECT store.choose_mismatch_return($1, $2)";

pub(crate) fn parse_decision(s: &str) -> Result<StockDecision, Error> {
    Ok(match s {
        "wait" => StockDecision::Wait,
        "refund" => StockDecision::Refund,
        other => return Err(internal(format!("unknown stock choice {other:?}"))),
    })
}

/// The rows of `store.mismatched_payments`, read as one array per column.
pub(crate) fn mismatched(
    amounts: Vec<i64>,
    currencies: Vec<String>,
    states: Vec<String>,
) -> Result<Vec<MismatchedPayment>, Error> {
    let rows = amounts.into_iter().zip(currencies).zip(states);
    rows.map(|((amount, currency), state)| {
        let state = match state.as_str() {
            "held" => MismatchState::Held,
            "asked" => MismatchState::Asked,
            "returned" => MismatchState::Returned,
            other => return Err(internal(format!("unknown mismatch state {other:?}"))),
        };
        Ok(MismatchedPayment {
            amount,
            currency,
            state,
        })
    })
    .collect()
}

fn parse_refusal(outcome: &str) -> Result<ProblemRefusal, Error> {
    Ok(match outcome {
        "not_paid" => ProblemRefusal::NotPaid,
        "fulfilled" => ProblemRefusal::Fulfilled,
        "charged_back" => ProblemRefusal::ChargedBack,
        "not_short" => ProblemRefusal::NotShort,
        "refund_chosen" => ProblemRefusal::RefundChosen,
        "refund_begun" => ProblemRefusal::RefundBegun,
        "no_mismatch" => ProblemRefusal::NoMismatch,
        "already_paid" => ProblemRefusal::AlreadyPaid,
        other => return Err(internal(format!("unknown outcome of a choice {other:?}"))),
    })
}

impl Service {
    pub(crate) async fn choose_on_problem(
        &self,
        user_id: &str,
        order_id: &str,
        choice: ProblemChoice,
    ) -> Result<ProblemAnswer, Error> {
        let call = match choice {
            ProblemChoice::Wait => sqlx::query_scalar(CHOOSE_FOR_SHORT_SQL)
                .bind(order_id)
                .bind(user_id)
                .bind("wait"),
            ProblemChoice::Refund => sqlx::query_scalar(CHOOSE_FOR_SHORT_SQL)
                .bind(order_id)
                .bind(user_id)
                .bind("refund"),
            ProblemChoice::ReturnMismatched => sqlx::query_scalar(CHOOSE_MISMATCH_RETURN_SQL)
                .bind(order_id)
                .bind(user_id),
        };
        let outcome: String = call.fetch_one(&self.pool).await.map_err(internal)?;
        match outcome.as_str() {
            "accepted" => {
                let order = self.load_order(order_id).await?;
                let order = order.ok_or_else(|| internal(format!("order {order_id} vanished")))?;
                Ok(ProblemAnswer::Accepted(Box::new(order)))
            }
            "no_order" => Ok(ProblemAnswer::UnknownOrder),
            "gift_card" => Err(paid_with_card()),
            other => Ok(ProblemAnswer::Refused(parse_refusal(other)?)),
        }
    }
}

#[cfg(test)]
#[path = "order_choices_tests.rs"]
mod tests;
