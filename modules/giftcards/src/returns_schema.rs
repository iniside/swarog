//! Sales taken back and money of a sale that went back by itself, with the functions that write them.
//!
//! - `sale_returns`: one row per sale that was taken back, written in the transaction that blocks its card and empties it, so the money
//!   goes back only for a card that is worth nothing. `why` is `operator` or `stranded`. `amount` is the price that is owed and
//!   never changes; `asked` is what `payments` is asked for of it now, and `attempt` names the refund there. `state` is `waiting`, `made` or `failed`, and each can still become another, as a refund can. `due_at` is when `payments` is asked
//!   next. `turn` grows with every question and every event, and an answer is written only when it did not grow meanwhile.
//! - `sale_reversals`: disputes of a sale's payment, and refunds somebody made at the provider, as `payments` told them last.
//!
//! The row of a purchase is locked before these and before that of its card.

pub(crate) const TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS giftcards.sale_returns (
	purchase_id text        CONSTRAINT sale_returns_pkey PRIMARY KEY REFERENCES giftcards.purchases (id),
	why         text        NOT NULL CHECK (why <> ''),
	amount      bigint      NOT NULL CHECK (amount > 0),
	asked       bigint      NOT NULL CHECK (asked BETWEEN 1 AND amount),
	state       text        NOT NULL DEFAULT 'waiting' CHECK (state IN ('waiting', 'made', 'failed')),
	attempt     integer     NOT NULL DEFAULT 1,
	turn        bigint      NOT NULL DEFAULT 0,
	due_at      timestamptz NOT NULL DEFAULT now(),
	last_error  text,
	created_at  timestamptz NOT NULL DEFAULT now(),
	ended_at    timestamptz,
	CONSTRAINT sale_returns_end_check CHECK ((state = 'waiting') = (ended_at IS NULL))
);

CREATE TABLE IF NOT EXISTS giftcards.sale_reversals (
	purchase_id text        NOT NULL REFERENCES giftcards.purchases (id),
	kind        text        NOT NULL CHECK (kind IN ('dispute', 'refund')),
	reference   text        NOT NULL,
	state       text        NOT NULL CHECK (state <> ''),
	amount      bigint      NOT NULL,
	created_at  timestamptz NOT NULL DEFAULT now(),
	changed_at  timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT sale_reversals_pkey PRIMARY KEY (purchase_id, kind, reference)
);
"#;

pub(crate) const FUNCTIONS_DDL: &str = r#"
-- A purchase as its buyer sees it, with how often its mail can still be sent again, of p_again times.
CREATE OR REPLACE FUNCTION giftcards.purchase_told(p giftcards.purchases, p_again integer) RETURNS json
LANGUAGE sql STABLE AS $$
	SELECT (s.shown || CASE WHEN s.shown ->> 'state' = 'sent' AND EXISTS (SELECT 1 FROM giftcards.cards c
	                              WHERE c.id = p.card_id AND c.blocked_at IS NULL)
	                        THEN jsonb_build_object('sends_left', GREATEST(p_again + 1 - p.sendings, 0))
	                        ELSE '{}' END)::json
	  FROM (SELECT giftcards.purchase_shown(p)::jsonb AS shown) s
$$;

-- Blocks and empties the card of a paid sale and has its money given back, once. 'done'; 'already'; 'used' when an order took
-- money from the card or its balance was corrected; 'closed'; 'no such sale'. Nobody ever had the card of a stranded one, so that
-- goes back whatever is on it.
CREATE OR REPLACE FUNCTION giftcards.take_sale_back(p_id text, p_why text, p_reason text, p_by text) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_sale giftcards.purchases;
	v_card giftcards.cards;
BEGIN
	SELECT * INTO v_sale FROM giftcards.purchases p WHERE p.id = p_id FOR UPDATE;
	IF v_sale.card_id IS NULL THEN
		RETURN 'no such sale';
	ELSIF EXISTS (SELECT 1 FROM giftcards.sale_returns r WHERE r.purchase_id = p_id) THEN
		RETURN 'already';
	END IF;
	SELECT * INTO v_card FROM giftcards.cards c WHERE c.id = v_sale.card_id FOR UPDATE;
	IF v_card.closed_at IS NOT NULL THEN
		RETURN 'closed';
	ELSIF v_sale.state <> 'stranded' AND (v_card.balance <> v_card.value
	      OR EXISTS (SELECT 1 FROM giftcards.holds h WHERE h.card_id = v_card.id AND h.state IN ('held', 'spent'))) THEN
		RETURN 'used';
	END IF;
	UPDATE giftcards.cards SET blocked_at = COALESCE(blocked_at, now()) WHERE id = v_card.id;
	IF v_card.balance > 0 THEN
		PERFORM giftcards.add_movement(v_card.id, 'sale taken back/' || p_id, 'removed', -v_card.balance, NULL, p_reason, p_by);
	END IF;
	INSERT INTO giftcards.operator_changes (card_id, change, operator, reason) VALUES (v_card.id, 'taken back', p_by, p_reason);
	UPDATE giftcards.purchases SET state = 'taken_back', due_at = 'infinity', last_error = NULL WHERE id = p_id;
	INSERT INTO giftcards.sale_returns (purchase_id, why, amount, asked) VALUES (p_id, p_why, v_sale.amount, v_sale.amount);
	RETURN 'done';
END
$$;

-- What payments told of money of a sale that went back. A return of the sale is looked at again. A refund the module did not
-- ask for (p_own) and a dispute are kept, and the card is blocked each time one takes the money. 'blocked', now; 'kept'; 'no such
-- purchase'. Money that goes back was paid, so the card is made here when the payment is told later.
CREATE OR REPLACE FUNCTION giftcards.sale_reversed(p_id text, p_charge text, p_own boolean, p_kind text, p_reference text,
	p_state text, p_amount bigint) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_sale giftcards.purchases;
BEGIN
	SELECT * INTO v_sale FROM giftcards.purchases p WHERE p.id = p_id FOR UPDATE;
	IF NOT FOUND THEN
		RETURN 'no such purchase';
	END IF;
	IF v_sale.card_id IS NULL THEN
		PERFORM giftcards.purchase_paid(p_id, p_charge, v_sale.amount, v_sale.currency);
		SELECT * INTO v_sale FROM giftcards.purchases p WHERE p.id = p_id;
	END IF;
	UPDATE giftcards.sale_returns SET turn = turn + 1, due_at = now() WHERE purchase_id = p_id;
	IF p_own THEN
		RETURN 'kept';
	END IF;
	INSERT INTO giftcards.sale_reversals AS r (purchase_id, kind, reference, state, amount)
	VALUES (p_id, p_kind, p_reference, p_state, p_amount)
	ON CONFLICT (purchase_id, kind, reference) DO UPDATE
	   SET state = EXCLUDED.state, amount = EXCLUDED.amount, changed_at = now() WHERE r.state <> EXCLUDED.state;
	IF NOT FOUND OR p_state NOT IN ('opened', 'lost', 'made') THEN
		RETURN 'kept';
	END IF;
	UPDATE giftcards.cards SET blocked_at = now() WHERE id = v_sale.card_id AND blocked_at IS NULL AND closed_at IS NULL;
	IF NOT FOUND THEN
		RETURN 'kept';
	END IF;
	INSERT INTO giftcards.operator_changes (card_id, change, operator, reason)
	VALUES (v_sale.card_id, 'blocked', 'the shop itself', CASE p_kind
	        WHEN 'dispute' THEN 'The bank took the money of the sale back (dispute ' || p_state || ')'
	        ELSE 'The money of the sale was given back at the payment provider' END);
	RETURN 'blocked';
END
$$;
"#;

pub(crate) const DUE_INDEX: &str = "giftcards.sale_returns_due_at";
pub(crate) const DUE_INDEX_DDL: &str = "CREATE INDEX sale_returns_due_at ON giftcards.sale_returns (due_at)";
pub(crate) const STRANDED_INDEX: &str = "giftcards.purchases_stranded";
pub(crate) const STRANDED_INDEX_DDL: &str =
    "CREATE INDEX purchases_stranded ON giftcards.purchases (n) WHERE state = 'stranded'";
