//! Partial refunds: asked for under a key and kept within what the order paid. `store.request_partial_refund_with_extras`
//! decides under the order's lock; `store.queue_refund` (`refunds.rs`) refuses a whole refund beside one.
//! `partial_refund_worker.rs` sends them and records the provider's word.

use std::collections::BTreeSet;

use bus::Bus;
use opsapi::Error;
use sqlx::{PgConnection, PgExecutor};
use storeapi::{RefundRefusal, MAX_CART_LINES, MAX_IDEMPOTENCY_KEY_BYTES};

use crate::partial_refund_events::tell_settled_on;
use crate::service::{internal, Service};

#[path = "refund_extras.rs"]
pub(crate) mod extras;

/// `id` is the refund's id at the provider. `pending` was never sent, `sent` may have reached the provider,
/// `parked` waits for an operator with its outcome unknown. Only `failed` gives its money and pieces back, but for what
/// is on a gift card by then (`card_shares.rs`).
pub(crate) const PARTIAL_REFUND_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.partial_refunds (
	id              text        CONSTRAINT partial_refunds_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	request_key     text        NOT NULL CONSTRAINT partial_refunds_request_key_key UNIQUE,
	order_id        text        NOT NULL REFERENCES store.orders (id),
	provider        text        NOT NULL,
	payment_ref     text        NOT NULL,
	lines_amount    bigint      NOT NULL CHECK (lines_amount >= 0),
	delivery_amount bigint      NOT NULL CHECK (delivery_amount >= 0),
	currency        text        NOT NULL,
	state           text        NOT NULL DEFAULT 'pending'
		CHECK (state IN ('pending', 'sent', 'done', 'failed', 'parked')),
	provider_ref    text,
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CHECK (lines_amount + delivery_amount > 0)
);

CREATE TABLE IF NOT EXISTS store.partial_refund_lines (
	refund_id text    NOT NULL REFERENCES store.partial_refunds (id),
	idx       integer NOT NULL,
	quantity  bigint  NOT NULL CHECK (quantity > 0),
	CONSTRAINT partial_refund_lines_pkey PRIMARY KEY (refund_id, idx)
);

CREATE TABLE IF NOT EXISTS store.partial_refund_refusals (
	request_key     text        CONSTRAINT partial_refund_refusals_pkey PRIMARY KEY,
	order_id        text        NOT NULL REFERENCES store.orders (id),
	idx             integer[]   NOT NULL,
	quantity        bigint[]    NOT NULL,
	lines_amount    bigint      NOT NULL,
	delivery_amount bigint      NOT NULL,
	reason          text        NOT NULL,
	created_at      timestamptz NOT NULL DEFAULT now()
);
"#;

pub(crate) const ORDER_INDEX: &str = "store.partial_refunds_order_idx";
pub(crate) const ORDER_INDEX_DDL: &str = "CREATE INDEX partial_refunds_order_idx ON store.partial_refunds (order_id)";

pub(crate) const DUE_INDEX: &str = "store.partial_refunds_due_idx";
pub(crate) const DUE_INDEX_DDL: &str =
    "CREATE INDEX partial_refunds_due_idx ON store.partial_refunds (next_attempt_at) \
                                        WHERE state IN ('pending', 'sent')";

pub(crate) const PARTIAL_REFUND_FUNCTIONS_DDL: &str = r#"
-- p_extras_amount is the part of p_lines_amount for extras, or NULL from a caller that does not say it.
CREATE OR REPLACE FUNCTION store.request_partial_refund_with_extras(
	p_order text, p_key text, p_idx integer[], p_quantity bigint[], p_lines_amount bigint, p_delivery_amount bigint,
	p_extras_amount bigint,
	OUT outcome text, OUT refund_id text, OUT refund_state text
)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_order store.orders%ROWTYPE;
	v_old   store.partial_refunds%ROWTYPE;
	v_no    store.partial_refund_refusals%ROWTYPE;
	v_spent numeric;
	v_delivery_spent numeric;
	v_goods  numeric;
	v_extras_left numeric;
	v_extras bigint;
BEGIN
	-- The checks are statements of their own after the lock: one statement would check on a snapshot older than it.
	SELECT o.* INTO v_order FROM store.orders o WHERE o.id = p_order FOR NO KEY UPDATE;
	IF NOT FOUND THEN
		outcome := 'no_order';
		RETURN;
	END IF;

	-- A key is unique over two tables, and another order's request is not behind this order's lock.
	PERFORM pg_advisory_xact_lock(hashtextextended('store.partial_refund:' || p_key, 0));
	SELECT r.* INTO v_old FROM store.partial_refunds r WHERE r.request_key = p_key;
	IF FOUND THEN
		IF v_old.order_id = p_order AND v_old.lines_amount = p_lines_amount
		   AND v_old.delivery_amount = p_delivery_amount
		   AND (SELECT x.extras_amount FROM store.partial_refund_extras x WHERE x.refund_id = v_old.id AND x.said)
		       IS NOT DISTINCT FROM p_extras_amount
		   AND ARRAY(SELECT l.idx FROM store.partial_refund_lines l WHERE l.refund_id = v_old.id ORDER BY l.idx) = p_idx
		   AND ARRAY(SELECT l.quantity FROM store.partial_refund_lines l WHERE l.refund_id = v_old.id ORDER BY l.idx) = p_quantity
		THEN
			outcome := 'asked';
			refund_id := v_old.id;
			refund_state := v_old.state;
		ELSE
			outcome := 'key_used';
		END IF;
		RETURN;
	END IF;

	SELECT n.* INTO v_no FROM store.partial_refund_refusals n WHERE n.request_key = p_key;
	IF FOUND THEN
		outcome := CASE WHEN v_no.order_id = p_order AND v_no.idx = p_idx AND v_no.quantity = p_quantity
		                 AND v_no.lines_amount = p_lines_amount AND v_no.delivery_amount = p_delivery_amount
		                 AND (SELECT x.extras_amount FROM store.partial_refund_refusal_extras x WHERE x.request_key = p_key)
		                     IS NOT DISTINCT FROM p_extras_amount
		                THEN v_no.reason ELSE 'key_used' END;
		RETURN;
	END IF;

	<<checks>>
	BEGIN
		IF v_order.state = 'chargeback' THEN
			outcome := 'charged_back';
			EXIT checks;
		END IF;
		IF v_order.state = 'refunded' THEN
			outcome := 'whole';
			EXIT checks;
		END IF;
		IF v_order.state NOT IN ('paid', 'fulfilled') THEN
			outcome := 'not_paid';
			EXIT checks;
		END IF;
		IF store.standing_whole_refund(v_order.paid_provider, v_order.payment_ref) IS NOT NULL THEN
			outcome := 'whole';
			EXIT checks;
		END IF;

		IF EXISTS (SELECT 1 FROM unnest(p_idx) AS u(i)
		            WHERE NOT EXISTS (SELECT 1 FROM store.order_lines l WHERE l.order_id = p_order AND l.idx = u.i)) THEN
			outcome := 'no_line';
			RETURN;
		END IF;
		IF EXISTS (SELECT 1 FROM unnest(p_idx, p_quantity) AS u(i, qty)
		             JOIN store.order_lines l ON l.order_id = p_order AND l.idx = u.i
		            WHERE u.qty > l.quantity - COALESCE((
		                  SELECT sum(rl.quantity) FROM store.partial_refund_lines rl
		                    JOIN store.partial_refunds r ON r.id = rl.refund_id
		                   WHERE r.order_id = p_order AND r.state <> 'failed' AND rl.idx = u.i), 0)) THEN
			outcome := 'quantity';
			EXIT checks;
		END IF;

		SELECT f.goods_left, f.extras_left INTO v_goods, v_extras_left FROM store.left_of_lines(p_order) f;
		IF cardinality(p_idx) > 0 THEN
			SELECT sum(l.unit_price * u.qty), LEAST(v_extras_left, sum(u.qty * COALESCE((
			       SELECT sum(x.price) FROM store.order_line_extras x WHERE x.order_id = p_order AND x.idx = u.i), 0)))
			  INTO v_goods, v_extras_left
			  FROM unnest(p_idx, p_quantity) AS u(i, qty) JOIN store.order_lines l ON l.order_id = p_order AND l.idx = u.i;
		END IF;
		IF p_extras_amount > v_extras_left THEN
			outcome := 'extras_amount';
			EXIT checks;
		END IF;
		v_extras := COALESCE(p_extras_amount, LEAST(GREATEST(p_lines_amount - v_goods, 0), v_extras_left));
		IF cardinality(p_idx) > 0 AND p_lines_amount - v_extras > v_goods THEN
			outcome := 'lines_amount';
			EXIT checks;
		END IF;

		SELECT p.taken, p.taken_delivery INTO v_spent, v_delivery_spent FROM store.refunded_in_parts(p_order) p;
		IF p_delivery_amount > 0 AND v_delivery_spent + p_delivery_amount > COALESCE(
		       (SELECT d.price FROM store.order_deliveries d WHERE d.order_id = p_order), 0) THEN
			outcome := 'delivery_amount';
			EXIT checks;
		END IF;
		IF v_spent + p_lines_amount + p_delivery_amount > v_order.total THEN
			outcome := 'amount';
			EXIT checks;
		END IF;

		INSERT INTO store.partial_refunds AS r
		       (request_key, order_id, provider, payment_ref, lines_amount, delivery_amount, currency)
		VALUES (p_key, p_order, v_order.paid_provider, v_order.payment_ref, p_lines_amount, p_delivery_amount, v_order.currency)
		RETURNING r.id, r.state INTO refund_id, refund_state;
		INSERT INTO store.partial_refund_lines (refund_id, idx, quantity)
		SELECT request_partial_refund_with_extras.refund_id, u.i, u.qty FROM unnest(p_idx, p_quantity) AS u(i, qty);
		IF v_extras > 0 OR p_extras_amount IS NOT NULL THEN
			INSERT INTO store.partial_refund_extras (refund_id, extras_amount, said)
			VALUES (request_partial_refund_with_extras.refund_id, v_extras, p_extras_amount IS NOT NULL);
		END IF;
		PERFORM store.plan_card_share(request_partial_refund_with_extras.refund_id);
		outcome := 'asked';
		RETURN;
	END checks;

	-- An earlier attempt of this request may still be on its way: the key keeps it refused when the limits free up.
	INSERT INTO store.partial_refund_refusals (request_key, order_id, idx, quantity, lines_amount, delivery_amount, reason)
	VALUES (p_key, p_order, p_idx, p_quantity, p_lines_amount, p_delivery_amount, outcome);
	IF p_extras_amount IS NOT NULL THEN
		INSERT INTO store.partial_refund_refusal_extras (request_key, extras_amount) VALUES (p_key, p_extras_amount);
	END IF;
END
$fn$;

CREATE OR REPLACE FUNCTION store.request_partial_refund(
	p_order text, p_key text, p_idx integer[], p_quantity bigint[], p_lines_amount bigint, p_delivery_amount bigint,
	OUT outcome text, OUT refund_id text, OUT refund_state text
)
LANGUAGE sql VOLATILE AS $fn$
	SELECT r.outcome, r.refund_id, r.refund_state
	  FROM store.request_partial_refund_with_extras(p_order, p_key, p_idx, p_quantity, p_lines_amount, p_delivery_amount, NULL) r
$fn$;
"#;

const REQUEST_SQL: &str = "\
SELECT outcome, refund_id, refund_state FROM store.request_partial_refund_with_extras($1, $2, $3, $4, $5, $6, $7)";

const STOP_FOR_CHARGEBACK_SQL: &str = "\
UPDATE store.partial_refunds SET state = 'failed', generation = generation + 1, updated_at = now(), \
       last_error = 'the payment was charged back before this refund was sent' \
 WHERE order_id = $1 AND state = 'pending' RETURNING id";

/// Pieces of one order line, named by its index in the order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RefundLine {
    pub(crate) idx: i32,
    pub(crate) quantity: i64,
}

/// Amounts are minor units of the order's currency. With no `lines`, `lines_amount` is bound only by what is
/// left of the payment. `extras_amount` is the part of `lines_amount` for extras; without it the goods come first.
#[derive(Clone, Debug)]
pub(crate) struct PartialRefundRequest {
    pub(crate) order_id: String,
    pub(crate) key: String,
    pub(crate) lines: Vec<RefundLine>,
    pub(crate) lines_amount: i64,
    pub(crate) delivery_amount: i64,
    pub(crate) extras_amount: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PartialRefundState {
    Pending,
    Sent,
    Done,
    Failed,
    Parked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PartialRefund {
    pub(crate) id: String,
    pub(crate) state: PartialRefundState,
}

pub(crate) fn parse_state(s: &str) -> Result<PartialRefundState, Error> {
    Ok(match s {
        "pending" => PartialRefundState::Pending,
        "sent" => PartialRefundState::Sent,
        "done" => PartialRefundState::Done,
        "failed" => PartialRefundState::Failed,
        "parked" => PartialRefundState::Parked,
        other => return Err(internal(format!("unknown partial refund state {other:?}"))),
    })
}

/// The refusal behind an outcome of `store.request_partial_refund_with_extras`, and its words.
pub(crate) fn parse_refusal(outcome: &str) -> Result<(RefundRefusal, &'static str), Error> {
    Ok(match outcome {
        "key_used" => (RefundRefusal::KeyUsed, "the refund key was used for another request"),
        "charged_back" => (
            RefundRefusal::ChargedBack,
            "the payment was charged back; nothing more is refunded",
        ),
        "not_paid" => (RefundRefusal::NotPaid, "only a paid order is refunded"),
        "whole" => (
            RefundRefusal::WholeRefund,
            "a refund of the whole payment was already requested",
        ),
        "no_line" => (RefundRefusal::NoSuchLine, "the order has no such line"),
        "quantity" => (RefundRefusal::Quantity, "more pieces of a line than are left to refund"),
        "lines_amount" => (
            RefundRefusal::LinesAmount,
            "the amount is above the price of the refunded pieces",
        ),
        "extras_amount" => (
            RefundRefusal::LinesAmount,
            "the amount for extras is above what is left of them",
        ),
        "delivery_amount" => (
            RefundRefusal::DeliveryAmount,
            "the amount is above what is left of the delivery price",
        ),
        "amount" => (RefundRefusal::Amount, "the amount is above what is left of the payment"),
        other => return Err(internal(format!("unknown partial refund outcome {other:?}"))),
    })
}

/// Why no refund came of a request.
#[derive(Clone, Debug)]
pub(crate) enum NotAsked {
    UnknownOrder,
    /// The store decided. The refusal is kept in the caller's transaction, so the caller commits it.
    Refused {
        reason: RefundRefusal,
        words: String,
    },
    /// The request may have been taken.
    Unclear(Error),
}

fn refused(reason: RefundRefusal, words: impl Into<String>) -> NotAsked {
    NotAsked::Refused {
        reason,
        words: words.into(),
    }
}

impl From<NotAsked> for Error {
    fn from(e: NotAsked) -> Error {
        match e {
            NotAsked::UnknownOrder => Error::not_found("no such order"),
            NotAsked::Refused {
                reason: RefundRefusal::Malformed | RefundRefusal::NoSuchLine,
                words,
            } => Error::invalid(words),
            NotAsked::Refused { words, .. } => Error::conflict(words),
            NotAsked::Unclear(e) => e,
        }
    }
}

fn check_request(r: &PartialRefundRequest) -> Result<(), NotAsked> {
    let malformed = |words: String| Err(refused(RefundRefusal::Malformed, words));
    if r.key.is_empty() || r.key.len() > MAX_IDEMPOTENCY_KEY_BYTES {
        return malformed(format!("the refund key must be 1..={MAX_IDEMPOTENCY_KEY_BYTES} bytes"));
    }
    if r.lines.len() > MAX_CART_LINES {
        return malformed(format!("a refund names at most {MAX_CART_LINES} lines"));
    }
    if r.lines.iter().any(|l| l.quantity < 1) {
        return malformed("a refunded line needs a quantity of at least 1".into());
    }
    if r.lines.iter().map(|l| l.idx).collect::<BTreeSet<_>>().len() != r.lines.len() {
        return malformed("a refund names each line once".into());
    }
    if r.lines_amount < 0 || r.delivery_amount < 0 || (r.lines_amount == 0 && r.delivery_amount == 0) {
        return malformed("a refund needs an amount above zero".into());
    }
    if r.extras_amount.is_some_and(|e| e < 0 || e > r.lines_amount) {
        return malformed("the amount for extras is a part of the amount for the lines".into());
    }
    Ok(())
}

/// Asks for a partial refund in the caller's transaction and takes the order's lock. The same key with the
/// same content answers the same refund, whatever became of it, or the same refusal.
pub(crate) async fn request_partial_refund_on(
    conn: impl PgExecutor<'_>,
    request: &PartialRefundRequest,
) -> Result<PartialRefund, NotAsked> {
    check_request(request)?;
    let mut lines: Vec<&RefundLine> = request.lines.iter().collect();
    lines.sort_by_key(|l| l.idx);
    let (outcome, id, state): (String, Option<String>, Option<String>) = sqlx::query_as(REQUEST_SQL)
        .bind(&request.order_id)
        .bind(&request.key)
        .bind(lines.iter().map(|l| l.idx).collect::<Vec<_>>())
        .bind(lines.iter().map(|l| l.quantity).collect::<Vec<_>>())
        .bind(request.lines_amount)
        .bind(request.delivery_amount)
        .bind(request.extras_amount)
        .fetch_one(conn)
        .await
        .map_err(|e| NotAsked::Unclear(internal(e)))?;
    match (outcome.as_str(), id, state) {
        ("asked", Some(id), Some(state)) => {
            let state = parse_state(&state).map_err(NotAsked::Unclear)?;
            Ok(PartialRefund { id, state })
        }
        ("no_order", ..) => Err(NotAsked::UnknownOrder),
        (other, ..) => {
            let (reason, words) = parse_refusal(other).map_err(NotAsked::Unclear)?;
            Err(refused(reason, words))
        }
    }
}

/// Fails the order's partial refunds that were never sent. The caller holds the order's lock and settles its
/// attention.
pub(crate) async fn stop_for_chargeback_on(bus: &Bus, conn: &mut PgConnection, order_id: &str) -> Result<(), Error> {
    let stopped: Vec<String> = sqlx::query_scalar(STOP_FOR_CHARGEBACK_SQL)
        .bind(order_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(internal)?;
    if stopped.is_empty() {
        return Ok(());
    }
    tell_settled_on(bus, conn, &stopped).await
}

impl Service {
    pub(crate) async fn request_partial_refund(
        &self,
        request: &PartialRefundRequest,
    ) -> Result<PartialRefund, NotAsked> {
        request_partial_refund_on(&self.pool, request).await
    }
}
