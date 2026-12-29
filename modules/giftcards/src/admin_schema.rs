//! What the operators' pages add to the schema: why a card was blocked and unblocked, and the functions that change a card by
//! hand. Each takes the card's row first and refuses a form that saw an older state of the card.

pub(crate) const TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS giftcards.operator_changes (
	id       bigint      GENERATED ALWAYS AS IDENTITY CONSTRAINT operator_changes_pkey PRIMARY KEY,
	card_id  text        NOT NULL REFERENCES giftcards.cards (id),
	change   text        NOT NULL CHECK (change <> ''),
	operator text        NOT NULL,
	reason   text        NOT NULL,
	at       timestamptz NOT NULL DEFAULT now()
);
"#;

pub(crate) const FUNCTIONS_DDL: &str = r#"
-- What a card is for the operators: 'closed', 'blocked', 'waiting' for somebody to add it, 'active'.
CREATE OR REPLACE FUNCTION giftcards.card_state(c giftcards.cards) RETURNS text
LANGUAGE sql IMMUTABLE AS $$
	SELECT CASE WHEN c.closed_at IS NOT NULL THEN 'closed' WHEN c.blocked_at IS NOT NULL THEN 'blocked'
	            WHEN c.user_id IS NULL THEN 'waiting' ELSE 'active' END
$$;

-- Blocks a card or takes the block off. 'done'; 'already' as asked; 'changed' when p_seen is not the last change of the
-- card, 0 for none; 'closed'; 'no card'. latest is the last change after it.
CREATE OR REPLACE FUNCTION giftcards.set_blocked(p_card text, p_blocked boolean, p_seen bigint, p_reason text, p_by text,
	OUT outcome text, OUT latest bigint)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_card giftcards.cards;
BEGIN
	SELECT * INTO v_card FROM giftcards.cards c WHERE c.id = p_card FOR UPDATE;
	IF NOT FOUND THEN
		outcome := 'no card';
		RETURN;
	END IF;
	SELECT COALESCE(max(o.id), 0) INTO latest FROM giftcards.operator_changes o WHERE o.card_id = p_card;
	IF v_card.closed_at IS NOT NULL THEN
		outcome := 'closed';
	ELSIF (v_card.blocked_at IS NOT NULL) = p_blocked THEN
		outcome := 'already';
	ELSIF latest <> p_seen THEN
		outcome := 'changed';
	ELSE
		UPDATE giftcards.cards SET blocked_at = CASE WHEN p_blocked THEN now() END WHERE id = p_card;
		INSERT INTO giftcards.operator_changes (card_id, change, operator, reason)
		VALUES (p_card, CASE WHEN p_blocked THEN 'blocked' ELSE 'unblocked' END, p_by, p_reason) RETURNING id INTO latest;
		outcome := 'done';
	END IF;
END
$$;

-- Adds a correction to the ledger once per key. 'made'; 'repeated'; 'key taken' by another correction; 'changed' when
-- p_seen is not the last line of the ledger; 'below zero'; 'closed'; 'no card'. balance and latest are those after it.
CREATE OR REPLACE FUNCTION giftcards.correct_card(p_card text, p_key text, p_amount bigint, p_seen bigint, p_reason text,
	p_by text, OUT outcome text, OUT balance bigint, OUT latest bigint)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_card  giftcards.cards;
	v_there giftcards.movements;
BEGIN
	SELECT * INTO v_card FROM giftcards.cards c WHERE c.id = p_card FOR UPDATE;
	IF NOT FOUND THEN
		outcome := 'no card';
		RETURN;
	END IF;
	balance := v_card.balance;
	SELECT COALESCE(max(m.id), 0) INTO latest FROM giftcards.movements m WHERE m.card_id = p_card;
	SELECT * INTO v_there FROM giftcards.movements m WHERE m.key = p_key;
	IF FOUND THEN
		outcome := CASE WHEN (v_there.card_id, v_there.amount, v_there.reason) = (p_card, p_amount, p_reason)
		                THEN 'repeated' ELSE 'key taken' END;
	ELSIF v_card.closed_at IS NOT NULL THEN
		outcome := 'closed';
	ELSIF latest <> p_seen THEN
		outcome := 'changed';
	ELSIF v_card.balance + p_amount < 0 THEN
		outcome := 'below zero';
	ELSE
		balance := giftcards.add_movement(p_card, p_key, 'correction', p_amount, NULL, p_reason, p_by);
		outcome := 'made';
	END IF;
END
$$;
"#;
