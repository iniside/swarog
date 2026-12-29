//! The purchases of gift cards and the functions that write them.
//!
//! - `request_id` is the key the buyer's page named, once per account. The id of the row is the key of the page and the
//!   charge at `payments`, and with `sale/` before it the key of the card.
//! - `state`, an open list: `unpaid`; `not_paid`, when its page ended, which a payment still changes; `paid`, with a card
//!   without a code that waits for its day; `sent`; `stranded`, paid by an account that was deleted before the mail went
//!   out, so nobody knows whom the card is for; the job takes it back; `taken_back`, with a row in `sale_returns` (`returns_schema`).
//! - `due_at` is when the job looks at the row next: at the page of an `unpaid` one, or to send a `paid` one. `last_error` is why
//!   a paid one was not sent when it was due.
//! - `asking` counts the calls that asked `payments` for the page and were not refused; when the last of them is, no page was opened and
//!   the row of an `unpaid` one goes.
//! - `sendings` counts the mails, the first and those the buyer had sent again; each has a code of its own, and names its mail.
//!   `recipient_email` is where the last one went.
//! - A deleted account leaves the row without `user_id` and all that tells who the recipient is.
//!
//! The row of a purchase is locked before that of its card.

pub(crate) const TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS giftcards.purchases (
	id              text        CONSTRAINT purchases_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	n               bigint      GENERATED ALWAYS AS IDENTITY CONSTRAINT purchases_n_key UNIQUE,
	user_id         text        CHECK (user_id <> ''),
	request_id      text        NOT NULL,
	amount          bigint      NOT NULL CHECK (amount > 0),
	currency        text        NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
	recipient_email text,
	recipient_name  text,
	message         text,
	day             date        NOT NULL,
	language        text        NOT NULL,
	state           text        NOT NULL DEFAULT 'unpaid' CHECK (state <> ''),
	due_at          timestamptz NOT NULL,
	charge_id       text,
	card_id         text        CONSTRAINT purchases_card_id_key UNIQUE REFERENCES giftcards.cards (id),
	asking          integer     NOT NULL DEFAULT 1,
	sendings        integer     NOT NULL DEFAULT 0,
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	paid_at         timestamptz,
	sent_at         timestamptz,
	CONSTRAINT purchases_request_key UNIQUE (user_id, request_id),
	CONSTRAINT purchases_paid_check CHECK ((card_id IS NULL) = (paid_at IS NULL))
);
"#;

pub(crate) const FUNCTIONS_DDL: &str = r#"
-- When the mail of a day goes out.
CREATE OR REPLACE FUNCTION giftcards.sending_time(p_day date) RETURNS timestamptz
LANGUAGE sql STABLE AS $$
	SELECT (p_day + time '09:00') AT TIME ZONE 'Europe/Warsaw'
$$;

-- A purchase as its buyer sees it (giftcardsapi::Purchase). Only a card that somebody added is ever closed.
CREATE OR REPLACE FUNCTION giftcards.purchase_shown(p giftcards.purchases) RETURNS json
LANGUAGE sql STABLE AS $$
	SELECT json_build_object(
		'id', p.id, 'amount', p.amount, 'currency', p.currency, 'recipient_email', COALESCE(p.recipient_email, ''),
		'recipient_name', COALESCE(p.recipient_name, ''), 'message', COALESCE(p.message, ''),
		'day', to_char(p.day, 'YYYY-MM-DD'),
		'state', CASE WHEN p.state = 'paid' THEN 'waiting'
		              WHEN p.state = 'sent' AND EXISTS (SELECT 1 FROM giftcards.cards c WHERE c.id = p.card_id
		                   AND (c.user_id IS NOT NULL OR c.closed_at IS NOT NULL)) THEN 'added'
		              ELSE p.state END,
		'created_at', to_char(p.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"'),
		'sent_at', to_char(p.sent_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"'))
$$;

-- Writes a purchase down once per key of the account: 'made', or 'there' as it stands. 'deleted' for a deleted account;
-- 'other contents' for a key of another purchase; p_refusal, when there is one, for a new one; 'day refused'; 'too many' after
-- p_per_hour in an hour. A repeat is answered also when its day has passed or nothing is sold any more. The caller asks payments
-- for the page of an unpaid one, so it is counted in `asking`.
CREATE OR REPLACE FUNCTION giftcards.begin_purchase(p_user text, p_request text, p_amount bigint, p_currency text,
	p_email text, p_name text, p_message text, p_day text, p_language text, p_refusal text, p_days_ahead integer,
	p_per_hour bigint, p_open interval, OUT outcome text, OUT purchase text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_there giftcards.purchases;
	v_today date := (now() AT TIME ZONE 'Europe/Warsaw')::date;
	v_day   date;
BEGIN
	PERFORM giftcards.lock_user(p_user);
	IF EXISTS (SELECT 1 FROM giftcards.purged_users u WHERE u.user_id = p_user) THEN
		outcome := 'deleted';
		RETURN;
	END IF;
	SELECT * INTO v_there FROM giftcards.purchases p WHERE p.user_id = p_user AND p.request_id = p_request;
	IF FOUND THEN
		outcome := 'other contents';
		IF (v_there.amount, v_there.currency, v_there.recipient_email, v_there.recipient_name, v_there.message,
		    to_char(v_there.day, 'YYYY-MM-DD')) = (p_amount, p_currency, p_email, p_name, p_message, p_day) THEN
			UPDATE giftcards.purchases p SET asking = p.asking + 1 WHERE p.id = v_there.id AND p.state = 'unpaid';
			outcome := 'there';
			purchase := giftcards.purchase_shown(v_there)::text;
		END IF;
		RETURN;
	END IF;
	IF p_refusal IS NOT NULL THEN
		outcome := p_refusal;
		RETURN;
	END IF;
	-- The days are written out and compared as text, so a day that does not exist fits none.
	SELECT v_today + d INTO v_day FROM generate_series(0, p_days_ahead) d WHERE to_char(v_today + d, 'YYYY-MM-DD') = p_day;
	IF v_day IS NULL THEN
		outcome := 'day refused';
	ELSIF (SELECT count(*) FROM giftcards.purchases p
	        WHERE p.user_id = p_user AND p.created_at > now() - interval '1 hour') >= p_per_hour THEN
		outcome := 'too many';
	ELSE
		INSERT INTO giftcards.purchases (user_id, request_id, amount, currency, recipient_email, recipient_name, message,
		                                 day, language, due_at)
		VALUES (p_user, p_request, p_amount, p_currency, p_email, p_name, p_message, v_day, p_language, now() + p_open)
		RETURNING * INTO v_there;
		outcome := 'made';
		purchase := giftcards.purchase_shown(v_there)::text;
	END IF;
END
$$;

-- payments refused one call its page. The purchase goes when no other call can have opened one.
CREATE OR REPLACE FUNCTION giftcards.purchase_refused(p_user text, p_id text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM giftcards.lock_user(p_user);
	UPDATE giftcards.purchases p SET asking = p.asking - 1 WHERE p.id = p_id AND p.state = 'unpaid';
	DELETE FROM giftcards.purchases p WHERE p.id = p_id AND p.state = 'unpaid' AND p.asking = 0;
END
$$;

-- Makes the card of a purchase that was paid with p_charge, whatever became of its page. 'paid', now or before; 'stranded'
-- when the buyer's account was deleted; 'no such purchase' of that amount.
CREATE OR REPLACE FUNCTION giftcards.purchase_paid(p_id text, p_charge text, p_amount bigint, p_currency text)
RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_bought giftcards.purchases;
	v_made   text;
	v_card   text;
	v_state  text;
BEGIN
	SELECT * INTO v_bought FROM giftcards.purchases p
	 WHERE p.id = p_id AND p.amount = p_amount AND p.currency = p_currency FOR UPDATE;
	IF NOT FOUND THEN
		RETURN 'no such purchase';
	ELSIF v_bought.card_id IS NOT NULL THEN
		RETURN 'paid';
	END IF;
	SELECT m.outcome, m.card_id INTO v_made, v_card
	  FROM giftcards.make_card('sale/' || p_id, NULL, NULL, 'sold', p_currency, p_amount, NULL, NULL) m;
	IF v_made <> 'made' THEN
		RAISE EXCEPTION 'giftcards: the card of the purchase % was not made: %', p_id, v_made;
	END IF;
	v_state := CASE WHEN v_bought.user_id IS NULL THEN 'stranded' ELSE 'paid' END;
	UPDATE giftcards.purchases p
	   SET state = v_state, charge_id = p_charge, card_id = v_card, paid_at = now(),
	       due_at = CASE v_state WHEN 'paid' THEN giftcards.sending_time(p.day) ELSE 'infinity' END
	 WHERE p.id = p_id;
	RETURN v_state;
END
$$;

-- Marks a deleted account and forgets it and the recipients in its purchases; the ids of those that are paid and can no longer be
-- sent.
CREATE OR REPLACE FUNCTION giftcards.forget_purchases(p_user text) RETURNS SETOF text
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM giftcards.purge_user(p_user);
	RETURN QUERY
	WITH forgotten AS (
		UPDATE giftcards.purchases p
		   SET user_id = NULL, recipient_email = NULL, recipient_name = NULL, message = NULL, last_error = NULL,
		       state = CASE p.state WHEN 'paid' THEN 'stranded' ELSE p.state END,
		       due_at = CASE p.state WHEN 'paid' THEN 'infinity' ELSE p.due_at END
		 WHERE p.user_id = p_user
		RETURNING p.id, p.state
	)
	SELECT f.id FROM forgotten f WHERE f.state = 'stranded';
END
$$;
"#;

pub(crate) const DUE_INDEX: &str = "giftcards.purchases_due_at";
pub(crate) const DUE_INDEX_DDL: &str = "CREATE INDEX purchases_due_at ON giftcards.purchases (state, due_at) \
     WHERE state IN ('unpaid', 'paid')";
