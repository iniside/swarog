//! Partial refunds: asked for under a key and kept within what the order paid. `store.request_partial_refund`
//! decides under the order's lock; `store.queue_refund` (`refunds.rs`) refuses a whole refund beside one.
//! `partial_refund_worker.rs` sends them and records the provider's word.

use std::collections::BTreeSet;

use opsapi::Error;
use sqlx::PgConnection;
use storeapi::{MAX_CART_LINES, MAX_IDEMPOTENCY_KEY_BYTES};

use crate::service::{internal, Service};

/// `id` is the refund's id at the provider. `pending` was never sent, `sent` may have reached the provider,
/// `parked` waits for an operator with its outcome unknown. Only `failed` gives its money and pieces back.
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
"#;

pub(crate) const PARTIAL_REFUND_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.request_partial_refund(
	p_order text, p_key text, p_idx integer[], p_quantity bigint[], p_lines_amount bigint, p_delivery_amount bigint,
	OUT outcome text, OUT refund_id text, OUT refund_state text
)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_order store.orders%ROWTYPE;
	v_old   store.partial_refunds%ROWTYPE;
	v_spent numeric;
	v_delivery_spent numeric;
BEGIN
	-- The checks are statements of their own after the lock: one statement would check on a snapshot older than it.
	SELECT o.* INTO v_order FROM store.orders o WHERE o.id = p_order FOR NO KEY UPDATE;
	IF NOT FOUND THEN
		outcome := 'no_order';
		RETURN;
	END IF;

	SELECT r.* INTO v_old FROM store.partial_refunds r WHERE r.request_key = p_key;
	IF FOUND THEN
		IF v_old.order_id = p_order AND v_old.lines_amount = p_lines_amount
		   AND v_old.delivery_amount = p_delivery_amount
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

	IF v_order.state = 'chargeback' THEN
		outcome := 'charged_back';
		RETURN;
	END IF;
	IF v_order.state NOT IN ('paid', 'fulfilled') THEN
		outcome := 'not_paid';
		RETURN;
	END IF;
	IF EXISTS (SELECT 1 FROM store.payment_jobs j
	            WHERE j.kind = 'refund' AND j.provider = v_order.paid_provider AND j.ref = v_order.payment_ref) THEN
		outcome := 'whole';
		RETURN;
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
		RETURN;
	END IF;
	IF cardinality(p_idx) > 0 AND p_lines_amount > (
	       SELECT sum(l.unit_price * u.qty) FROM unnest(p_idx, p_quantity) AS u(i, qty)
	         JOIN store.order_lines l ON l.order_id = p_order AND l.idx = u.i) THEN
		outcome := 'lines_amount';
		RETURN;
	END IF;

	SELECT COALESCE(sum(r.lines_amount::numeric + r.delivery_amount), 0), COALESCE(sum(r.delivery_amount), 0)
	  INTO v_spent, v_delivery_spent
	  FROM store.partial_refunds r WHERE r.order_id = p_order AND r.state <> 'failed';
	IF p_delivery_amount > 0 AND v_delivery_spent + p_delivery_amount > COALESCE(
	       (SELECT d.price FROM store.order_deliveries d WHERE d.order_id = p_order), 0) THEN
		outcome := 'delivery_amount';
		RETURN;
	END IF;
	IF v_spent + p_lines_amount + p_delivery_amount > v_order.total THEN
		outcome := 'amount';
		RETURN;
	END IF;

	INSERT INTO store.partial_refunds AS r
	       (request_key, order_id, provider, payment_ref, lines_amount, delivery_amount, currency)
	VALUES (p_key, p_order, v_order.paid_provider, v_order.payment_ref, p_lines_amount, p_delivery_amount, v_order.currency)
	ON CONFLICT (request_key) DO NOTHING
	RETURNING r.id, r.state INTO refund_id, refund_state;
	-- The same key was taken for another order meanwhile; for this one the lock excludes it.
	IF NOT FOUND THEN
		outcome := 'key_used';
		RETURN;
	END IF;
	INSERT INTO store.partial_refund_lines (refund_id, idx, quantity)
	SELECT request_partial_refund.refund_id, u.i, u.qty FROM unnest(p_idx, p_quantity) AS u(i, qty);
	outcome := 'asked';
END
$fn$;

-- Sets or clears `refund_failed` from everything that needs it. The caller holds the order's lock, also where a
-- refund is parked: without it a parking that commits meanwhile would lose its flag.
CREATE OR REPLACE FUNCTION store.settle_refund_attention(p_order text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_order store.orders%ROWTYPE;
BEGIN
	SELECT o.* INTO v_order FROM store.orders o WHERE o.id = p_order;
	IF EXISTS (SELECT 1 FROM store.partial_refunds r
	            WHERE r.order_id = p_order
	              AND (r.state = 'parked' OR (r.state = 'sent' AND v_order.state = 'chargeback')))
	   OR (v_order.state IN ('paid', 'fulfilled') AND EXISTS (
	           SELECT 1 FROM store.payment_jobs j
	            WHERE j.kind = 'refund' AND j.provider = v_order.paid_provider AND j.ref = v_order.payment_ref
	              AND j.state = 'parked'))
	   OR EXISTS (SELECT 1 FROM store.payment_mismatches m
	                JOIN store.payment_jobs j ON j.kind = 'refund' AND j.provider = m.provider AND j.ref = m.payment_ref
	               WHERE m.order_id = p_order AND j.state = 'parked')
	   OR (v_order.state <> 'refunded' AND EXISTS (
	           SELECT 1 FROM store.returned_payments t
	            WHERE t.provider = v_order.paid_provider AND t.payment_ref = v_order.payment_ref
	              AND (t.outside_amount > 0 OR t.state = 'unclear')))
	   -- A failed refund is shown until a later one for the same lines was made, or a whole refund was asked for.
	   OR (v_order.state IN ('paid', 'fulfilled')
	       AND NOT EXISTS (SELECT 1 FROM store.payment_jobs j
	                        WHERE j.kind = 'refund' AND j.provider = v_order.paid_provider AND j.ref = v_order.payment_ref)
	       AND EXISTS (
	           SELECT 1 FROM store.partial_refunds f
	            WHERE f.order_id = p_order AND f.state = 'failed' AND NOT EXISTS (
	                  SELECT 1 FROM store.partial_refunds n
	                   WHERE n.order_id = p_order AND n.state = 'done' AND n.created_at > f.updated_at
	                     AND NOT EXISTS (
	                         SELECT 1 FROM store.partial_refund_lines fl WHERE fl.refund_id = f.id AND NOT EXISTS (
	                                SELECT 1 FROM store.partial_refund_lines nl
	                                 WHERE nl.refund_id = n.id AND nl.idx = fl.idx)))))
	THEN
		INSERT INTO store.order_attention (order_id, reason) VALUES (p_order, 'refund_failed') ON CONFLICT DO NOTHING;
	ELSE
		DELETE FROM store.order_attention a WHERE a.order_id = p_order AND a.reason = 'refund_failed';
	END IF;
END
$fn$;
"#;

const REQUEST_SQL: &str =
    "SELECT outcome, refund_id, refund_state FROM store.request_partial_refund($1, $2, $3, $4, $5, $6)";

const STOP_FOR_CHARGEBACK_SQL: &str = "\
UPDATE store.partial_refunds SET state = 'failed', generation = generation + 1, updated_at = now(), \
       last_error = 'the payment was charged back before this refund was sent' \
 WHERE order_id = $1 AND state = 'pending'";

/// Pieces of one order line, named by its index in the order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RefundLine {
    pub(crate) idx: i32,
    pub(crate) quantity: i64,
}

/// Amounts are minor units of the order's currency. With no `lines`, `lines_amount` is bound only by what is
/// left of the payment.
#[derive(Clone, Debug)]
pub(crate) struct PartialRefundRequest {
    pub(crate) order_id: String,
    pub(crate) key: String,
    pub(crate) lines: Vec<RefundLine>,
    pub(crate) lines_amount: i64,
    pub(crate) delivery_amount: i64,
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

fn check_request(r: &PartialRefundRequest) -> Result<(), Error> {
    if r.key.is_empty() || r.key.len() > MAX_IDEMPOTENCY_KEY_BYTES {
        return Err(Error::invalid(format!(
            "the refund key must be 1..={MAX_IDEMPOTENCY_KEY_BYTES} bytes"
        )));
    }
    if r.lines.len() > MAX_CART_LINES {
        return Err(Error::invalid(format!("a refund names at most {MAX_CART_LINES} lines")));
    }
    if r.lines.iter().any(|l| l.quantity < 1) {
        return Err(Error::invalid("a refunded line needs a quantity of at least 1"));
    }
    if r.lines.iter().map(|l| l.idx).collect::<BTreeSet<_>>().len() != r.lines.len() {
        return Err(Error::invalid("a refund names each line once"));
    }
    if r.lines_amount < 0 || r.delivery_amount < 0 || (r.lines_amount == 0 && r.delivery_amount == 0) {
        return Err(Error::invalid("a refund needs an amount above zero"));
    }
    Ok(())
}

/// Asks for a partial refund in the caller's transaction and takes the order's lock. The same key with the
/// same content answers the same refund, whatever became of it.
pub(crate) async fn request_partial_refund_on(
    conn: &mut PgConnection,
    request: &PartialRefundRequest,
) -> Result<PartialRefund, Error> {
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
        .fetch_one(conn)
        .await
        .map_err(internal)?;
    Err(match (outcome.as_str(), id, state) {
        ("asked", Some(id), Some(state)) => {
            return Ok(PartialRefund {
                id,
                state: parse_state(&state)?,
            })
        }
        ("no_order", ..) => Error::not_found("no such order"),
        ("key_used", ..) => Error::conflict("the refund key was used for another refund"),
        ("charged_back", ..) => Error::conflict("the payment was charged back; nothing more is refunded"),
        ("not_paid", ..) => Error::conflict("only a paid order is refunded"),
        ("whole", ..) => Error::conflict("a refund of the whole payment was already requested"),
        ("no_line", ..) => Error::invalid("the order has no such line"),
        ("quantity", ..) => Error::conflict("more pieces of a line than are left to refund"),
        ("lines_amount", ..) => Error::conflict("the amount is above the price of the refunded pieces"),
        ("delivery_amount", ..) => Error::conflict("the amount is above what is left of the delivery price"),
        ("amount", ..) => Error::conflict("the amount is above what is left of the payment"),
        (other, ..) => internal(format!("unknown partial refund outcome {other:?}")),
    })
}

/// Fails the order's partial refunds that were never sent. The caller holds the order's lock and settles its
/// attention.
pub(crate) async fn stop_for_chargeback_on(conn: &mut PgConnection, order_id: &str) -> Result<(), Error> {
    sqlx::query(STOP_FOR_CHARGEBACK_SQL)
        .bind(order_id)
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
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
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "only the tests ask for a partial refund; the store has no operation for it"
        )
    )]
    pub(crate) async fn request_partial_refund(&self, request: &PartialRefundRequest) -> Result<PartialRefund, Error> {
        let mut conn = self.pool.acquire().await.map_err(internal)?;
        request_partial_refund_on(&mut conn, request).await
    }
}
