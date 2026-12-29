//! What of a partial refund goes to the gift card of the order. A refund takes the provider's part of the payment first, and only
//! what that does not cover is the card's. The share is kept in `card_returns` under the id of the refund, `waiting` until the
//! provider made its own part; from then on it stays given back, also when the provider's part fails later.

use opsapi::Error;
use sqlx::PgConnection;

use crate::partial_refund_events::tell_settled_on;
use crate::partial_refund_worker::{start_sending_on, ClaimedRefund, Sending};
use crate::refund_problems::settle_attention_on;
use crate::service::{internal, Service};

/// Every sum of what went back in parts is made here, so that a share on the card of a failed refund counts everywhere.
pub(crate) const CARD_SHARES_FUNCTIONS_DDL: &str = r#"
-- What the provider of a partial refund is asked for: all of it but the card's share.
CREATE OR REPLACE FUNCTION store.provider_share(p_refund text) RETURNS bigint
LANGUAGE sql STABLE AS $fn$
	SELECT r.lines_amount + r.delivery_amount - COALESCE((
	       SELECT t.amount FROM store.card_returns t WHERE t.order_id = r.order_id AND t.part = r.id), 0)
	  FROM store.partial_refunds r WHERE r.id = p_refund
$fn$;

-- What of a partial refund was given back to a gift card, whatever became of the rest: its lines first, then the delivery.
-- One that giftcards refused counts too, as the operator settles it.
CREATE OR REPLACE FUNCTION store.refund_on_card(
	p_refund text, OUT lines_amount bigint, OUT delivery_amount bigint
)
LANGUAGE sql STABLE AS $fn$
	SELECT LEAST(s.amount, r.lines_amount), s.amount - LEAST(s.amount, r.lines_amount)
	  FROM store.partial_refunds r
	 CROSS JOIN LATERAL (
	       SELECT CASE WHEN r.provider = 'giftcards' THEN
	                        CASE WHEN r.state = 'done' THEN r.lines_amount + r.delivery_amount ELSE 0 END
	                   ELSE COALESCE((SELECT t.amount FROM store.card_returns t
	                                   WHERE t.order_id = r.order_id AND t.part = r.id AND t.state <> 'waiting'), 0)
	              END AS amount) s
	 WHERE r.id = p_refund
$fn$;

-- The partial refunds of an order together: `made` is with the customer, `taken` counts also those without an end, and
-- `taken_delivery` is the part of it for the delivery. Of a failed one the share on the card counts. Shares above what the
-- card paid count once: a refund that failed and is found made later may meet one that took its share meanwhile, and
-- giftcards refuses the second.
CREATE OR REPLACE FUNCTION store.refunded_in_parts(
	p_order text, OUT made numeric, OUT taken numeric, OUT taken_delivery numeric
)
LANGUAGE sql STABLE AS $fn$
	SELECT COALESCE(sum(c.lines_amount::numeric + c.delivery_amount) FILTER (WHERE r.state IN ('done', 'failed')), 0)
	         - GREATEST(sum(t.amount) FILTER (WHERE r.state IN ('done', 'failed')) - store.card_part(p_order), 0),
	       COALESCE(sum(c.lines_amount::numeric + c.delivery_amount), 0)
	         - GREATEST(sum(t.amount) - store.card_part(p_order), 0),
	       COALESCE(sum(c.delivery_amount), 0)
	  FROM store.partial_refunds r
	  LEFT JOIN store.card_returns t ON t.order_id = r.order_id AND t.part = r.id
	   AND (r.state <> 'failed' OR t.state <> 'waiting')
	 CROSS JOIN LATERAL store.refund_on_card(r.id) k
	 CROSS JOIN LATERAL (
	       SELECT CASE WHEN r.state = 'failed' THEN k.lines_amount ELSE r.lines_amount END AS lines_amount,
	              CASE WHEN r.state = 'failed' THEN k.delivery_amount ELSE r.delivery_amount END AS delivery_amount) c
	 WHERE r.order_id = p_order
$fn$;

-- What the card of an order paid and did not get back; 0 without a card.
CREATE OR REPLACE FUNCTION store.card_left(p_order text) RETURNS bigint
LANGUAGE sql STABLE AS $fn$
	SELECT GREATEST(COALESCE(store.card_part(p_order), 0) - COALESCE((
	       SELECT sum(t.amount) FROM store.card_returns t WHERE t.order_id = p_order AND t.state <> 'waiting'), 0), 0)::bigint
$fn$;

-- What an order paid with a card and at a provider outside can still give back in parts, but for the refund `p_except`: the
-- provider first, then the card. Nothing for an order without such a card.
CREATE OR REPLACE FUNCTION store.left_of_parts(
	p_order text, p_except text, OUT order_card_id text, OUT provider_left bigint, OUT card_left bigint
)
LANGUAGE sql STABLE AS $fn$
	SELECT c.id,
	       GREATEST(store.provider_due(o.id)
	         - COALESCE((SELECT sum(store.provider_share(r.id)) FROM store.partial_refunds r
	                      WHERE r.order_id = o.id AND r.id <> p_except AND r.state <> 'failed'), 0)
	         - COALESCE((SELECT t.outside_amount FROM store.returned_payments t
	                      WHERE t.provider = o.paid_provider AND t.payment_ref = o.payment_ref), 0), 0)::bigint,
	       -- The waiting share of a refund that is under way is taken, that of a failed one is not.
	       GREATEST(c.amount - COALESCE((
	           SELECT sum(t.amount) FROM store.card_returns t
	            WHERE t.order_id = o.id
	              AND (t.state <> 'waiting'
	                   OR EXISTS (SELECT 1 FROM store.partial_refunds r WHERE r.id = t.part AND r.state <> 'failed'))), 0), 0)::bigint
	  FROM store.orders o JOIN store.order_cards c ON c.order_id = o.id
	 WHERE o.id = p_order AND o.paid_provider <> 'giftcards' AND c.state NOT IN ('asking', 'releasing', 'released')
$fn$;

-- Keeps the card's share of a refund just asked for: what is left of the provider's part does not cover it. The caller holds
-- the order.
CREATE OR REPLACE FUNCTION store.plan_card_share(p_refund text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_refund store.partial_refunds;
	v_left   record;
	v_share  bigint;
BEGIN
	SELECT r.* INTO v_refund FROM store.partial_refunds r WHERE r.id = p_refund;
	SELECT l.* INTO v_left FROM store.left_of_parts(v_refund.order_id, p_refund) l;
	IF v_left.order_card_id IS NULL OR v_refund.provider = 'giftcards' THEN
		RETURN;
	END IF;
	v_share := LEAST(v_left.card_left, v_refund.lines_amount + v_refund.delivery_amount - v_left.provider_left);
	IF v_share > 0 THEN
		INSERT INTO store.card_returns (order_card_id, part, order_id, amount, currency, state)
		VALUES (v_left.order_card_id, p_refund, v_refund.order_id, v_share, v_refund.currency, 'waiting');
	END IF;
END
$fn$;

-- Lets the card's share of a refund go out, once: the provider made its part. Not beside a return of all that was left, which
-- holds it. A card that giftcards never spent has nowhere to take it. The caller holds the order.
CREATE OR REPLACE FUNCTION store.queue_card_share(p_refund text) RETURNS void
LANGUAGE sql VOLATILE AS $fn$
	UPDATE store.card_returns t
	   SET state = CASE WHEN c.state = 'refused' THEN 'refused' ELSE 'pending' END,
	       next_attempt_at = CASE WHEN c.state <> 'refused' THEN now() END,
	       last_error = CASE WHEN c.state = 'refused' THEN c.last_error END,
	       ended_at = CASE WHEN c.state = 'refused' THEN now() END, updated_at = now()
	  FROM store.partial_refunds r, store.order_cards c
	 WHERE r.id = p_refund AND t.order_id = r.order_id AND t.part = r.id AND t.state = 'waiting' AND c.id = t.order_card_id
	   AND NOT EXISTS (SELECT 1 FROM store.card_returns w WHERE w.order_card_id = c.id AND w.part = 'whole')
$fn$;
"#;

const MADE_SQL: &str = "\
UPDATE store.partial_refunds SET state = 'done', last_error = NULL, generation = generation + 1, updated_at = now() \
 WHERE id = $1";

/// Queues the card's share of a refund whose provider's part is made. The caller does it before it tells the event.
pub(crate) async fn queue_card_share_on(conn: &mut PgConnection, refund_id: &str) -> Result<(), Error> {
    sqlx::query("SELECT store.queue_card_share($1)")
        .bind(refund_id)
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

impl Service {
    /// Ends a refund that the card alone gives back: no provider is asked, so it is made as soon as it may be sent.
    pub(crate) async fn make_by_card(&self, refund: &ClaimedRefund) -> Result<(), Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let sending = start_sending_on(&self.bus, &mut tx, refund).await?;
        if matches!(sending, Sending::First | Sending::Again) {
            sqlx::query(MADE_SQL)
                .bind(&refund.id)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
            queue_card_share_on(&mut tx, &refund.id).await?;
            tell_settled_on(&self.bus, &mut tx, std::slice::from_ref(&refund.id)).await?;
            settle_attention_on(&mut tx, &refund.order_id).await?;
        }
        tx.commit().await.map_err(internal)
    }
}

#[cfg(test)]
#[path = "card_shares_tests.rs"]
mod tests;
