//! What of a partial refund is for the extras of its order. The part is decided with the request
//! (`store.request_partial_refund_with_extras`, `partial_refunds.rs`) and kept beside the refund.

/// `extras_amount` is a part of the `lines_amount` of the refund, and `said` tells that the caller named it. A refund without a
/// row has no such part, and its caller said nothing; so did that of a refusal without one.
pub(crate) const REFUND_EXTRAS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.partial_refund_extras (
	refund_id     text    CONSTRAINT partial_refund_extras_pkey PRIMARY KEY REFERENCES store.partial_refunds (id),
	extras_amount bigint  NOT NULL CHECK (extras_amount >= 0),
	said          boolean NOT NULL
);

CREATE TABLE IF NOT EXISTS store.partial_refund_refusal_extras (
	request_key   text   CONSTRAINT partial_refund_refusal_extras_pkey PRIMARY KEY
		REFERENCES store.partial_refund_refusals (request_key),
	extras_amount bigint NOT NULL
);

-- What of the lines of a refund is for extras, and what of that is in its share on a gift card: of the share for the lines
-- (store.refund_on_card) the goods come first.
CREATE OR REPLACE FUNCTION store.extras_of_refund(p_refund text, OUT extras_amount bigint, OUT on_card bigint)
LANGUAGE sql STABLE AS $fn$
	SELECT e.amount, GREATEST(k.lines_amount - (r.lines_amount - e.amount), 0)
	  FROM store.partial_refunds r
	 CROSS JOIN LATERAL store.refund_on_card(r.id) k
	 CROSS JOIN LATERAL (
	       SELECT COALESCE((SELECT x.extras_amount FROM store.partial_refund_extras x WHERE x.refund_id = r.id), 0) AS amount) e
	 WHERE r.id = p_refund
$fn$;

-- The goods and the extras of an order that no partial refund gave back or is to give back. Of a failed one the share on the
-- card counts. Shares above what the card paid count once, as in store.refunded_in_parts: the one the card does not have back
-- yet counts less, from its end.
CREATE OR REPLACE FUNCTION store.left_of_lines(p_order text, OUT goods_left numeric, OUT extras_left numeric)
LANGUAGE sql STABLE AS $fn$
	SELECT GREATEST(sold.goods - back.goods, 0), GREATEST(sold.extras - back.extras, 0)
	  FROM (SELECT COALESCE(sum(l.unit_price::numeric * l.quantity), 0) AS goods,
	               COALESCE(sum(l.quantity * (SELECT sum(x.price) FROM store.order_line_extras x
	                                           WHERE x.order_id = l.order_id AND x.idx = l.idx)), 0) AS extras
	          FROM store.order_lines l WHERE l.order_id = p_order) sold
	 CROSS JOIN (
	       SELECT COALESCE(sum(CASE WHEN s.state = 'failed' THEN s.on_card - s.extras_on_card
	                                ELSE s.lines_amount - s.extras_amount END - s.twice + LEAST(s.twice, s.extras_on_card)), 0) AS goods,
	              COALESCE(sum(CASE WHEN s.state = 'failed' THEN s.extras_on_card ELSE s.extras_amount END
	                           - LEAST(s.twice, s.extras_on_card)), 0) AS extras
	         FROM (SELECT r.state, r.lines_amount, k.lines_amount AS on_card, e.extras_amount, e.on_card AS extras_on_card,
	                      LEAST(k.lines_amount, GREATEST(LEAST(t.amount, sum(t.amount) OVER (
	                          ORDER BY t.state = 'returned' DESC NULLS LAST, t.created_at, r.id) - store.card_part(p_order))
	                          - k.delivery_amount, 0)) AS twice
	                 FROM store.partial_refunds r
	                 LEFT JOIN store.card_returns t ON t.order_id = r.order_id AND t.part = r.id
	                  AND (r.state <> 'failed' OR t.state <> 'waiting')
	                CROSS JOIN LATERAL store.refund_on_card(r.id) k
	                CROSS JOIN LATERAL store.extras_of_refund(r.id) e
	                WHERE r.order_id = p_order) s) back
$fn$;
"#;

#[cfg(test)]
#[path = "refund_extras_tests.rs"]
mod tests;
