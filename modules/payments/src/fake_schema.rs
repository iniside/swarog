//! What the pretended provider knows: tables of the other side, which the module reads and writes only through the
//! border, so that an answer lost there is lost for the module too.
//!
//! - `fake_keys`: what was answered to a key, repeated for a day and forgotten then.
//! - `fake_customers`, `fake_savings`, `fake_methods`: a person, the pages they were sent to and the saved cards. No
//!   email is kept.
//! - `fake_payments`, `fake_refunds`, `fake_disputes`: money that went one way and the other. They outlive the
//!   customer and the card.
//! - `fake_events`: every change as the webhook tells it, written in the transaction of the change.
//! - `fake_pages`: described in `fake_paying`.
//! - `fake_payouts`, `fake_payout_lines`: described in `fake_payouts`.
//!
//! The words for a card and a state have no closed list here, as a constraint of a table that is there cannot be
//! widened: `pretended` holds the lists, and a word it does not know is an error.
//!
//! Locks are taken in the order key, customer, saving, method, payment.

use lifecycle::Ddl;

use crate::{fake_paying, fake_payouts};

const TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS payments.fake_keys (
	key     text        CONSTRAINT fake_keys_pkey PRIMARY KEY,
	request jsonb       NOT NULL,
	answer  jsonb       NOT NULL,
	made_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS payments.fake_customers (
	ref        text        CONSTRAINT fake_customers_pkey PRIMARY KEY DEFAULT 'pcus_' || gen_random_uuid()::text,
	created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS payments.fake_savings (
	ref          text        CONSTRAINT fake_savings_pkey PRIMARY KEY DEFAULT 'psav_' || gen_random_uuid()::text,
	customer_ref text        NOT NULL,
	return_url   text,
	language     text        NOT NULL,
	state        text        NOT NULL DEFAULT 'open',
	method_ref   text,
	expires_at   timestamptz NOT NULL DEFAULT now() + interval '24 hours',
	created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS payments.fake_methods (
	ref          text        CONSTRAINT fake_methods_pkey PRIMARY KEY,
	customer_ref text        NOT NULL,
	card         text        NOT NULL,
	expiry_month smallint    NOT NULL DEFAULT 12,
	expiry_year  smallint    NOT NULL DEFAULT extract(year FROM now())::smallint + 3,
	created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS payments.fake_payments (
	ref          text        CONSTRAINT fake_payments_pkey PRIMARY KEY DEFAULT 'ppay_' || gen_random_uuid()::text,
	charge_id    text,
	customer_ref text        NOT NULL,
	method_ref   text        NOT NULL,
	card         text        NOT NULL,
	amount       bigint      NOT NULL CHECK (amount > 0),
	currency     text        NOT NULL,
	state        text        NOT NULL,
	created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS payments.fake_refunds (
	ref         text        CONSTRAINT fake_refunds_pkey PRIMARY KEY DEFAULT 'pref_' || gen_random_uuid()::text,
	refund_id   text,
	payment_ref text        NOT NULL,
	amount      bigint      NOT NULL CHECK (amount > 0),
	currency    text        NOT NULL,
	state       text        NOT NULL DEFAULT 'made',
	created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS payments.fake_disputes (
	ref         text        CONSTRAINT fake_disputes_pkey PRIMARY KEY DEFAULT 'pdis_' || gen_random_uuid()::text,
	payment_ref text        NOT NULL,
	amount      bigint      NOT NULL CHECK (amount > 0),
	currency    text        NOT NULL,
	state       text        NOT NULL DEFAULT 'opened',
	created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS payments.fake_events (
	id         text        CONSTRAINT fake_events_pkey PRIMARY KEY DEFAULT 'pevt_' || gen_random_uuid()::text,
	seq        bigint      NOT NULL GENERATED ALWAYS AS IDENTITY,
	kind       text        NOT NULL,
	data       jsonb       NOT NULL,
	created_at timestamptz NOT NULL DEFAULT now(),
	sent_at    timestamptz
);
"#;

/// An answer is `{"ok": ...}`, `{"refused": why}` or `{"lost": why}`.
const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION payments.fake_tell(p_kind text, p_data jsonb) RETURNS void
LANGUAGE sql VOLATILE AS $$
	INSERT INTO payments.fake_events (kind, data) VALUES (p_kind, p_data)
$$;

-- Holds the key until the end of the transaction. NULL for a key that is new or older than a day.
CREATE OR REPLACE FUNCTION payments.fake_answered(p_key text, p_request jsonb) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_known payments.fake_keys;
BEGIN
	PERFORM pg_advisory_xact_lock(hashtextextended('payments.fake/' || p_key, 0));
	SELECT * INTO v_known FROM payments.fake_keys WHERE key = p_key AND made_at > now() - interval '24 hours';
	IF NOT FOUND THEN
		RETURN NULL;
	END IF;
	IF v_known.request <> p_request THEN
		RETURN jsonb_build_object('refused', 'the key was used for another request');
	END IF;
	RETURN v_known.answer;
END
$$;

CREATE OR REPLACE FUNCTION payments.fake_remember(p_key text, p_request jsonb, p_answer jsonb) RETURNS jsonb
LANGUAGE sql VOLATILE AS $$
	INSERT INTO payments.fake_keys (key, request, answer) VALUES (p_key, p_request, p_answer)
	ON CONFLICT (key) DO UPDATE SET request = EXCLUDED.request, answer = EXCLUDED.answer, made_at = now()
	RETURNING answer
$$;

CREATE OR REPLACE FUNCTION payments.fake_start_saving(p_saving text, p_customer text, p_return_url text, p_language text)
RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_key      text := 'saving/' || p_saving;
	v_request  jsonb := jsonb_build_array(p_customer, p_return_url, p_language);
	v_answer   jsonb := payments.fake_answered(v_key, v_request);
	v_customer text;
BEGIN
	IF v_answer IS NOT NULL THEN
		RETURN v_answer;
	END IF;
	IF p_customer IS NULL THEN
		INSERT INTO payments.fake_customers DEFAULT VALUES RETURNING ref INTO v_customer;
	ELSE
		SELECT ref INTO v_customer FROM payments.fake_customers WHERE ref = p_customer FOR SHARE;
	END IF;
	IF v_customer IS NULL THEN
		v_answer := jsonb_build_object('refused', 'no such customer');
	ELSE
		INSERT INTO payments.fake_savings (customer_ref, return_url, language)
		VALUES (v_customer, p_return_url, p_language)
		RETURNING jsonb_build_object('ok', jsonb_build_object('ref', ref, 'customer_ref', customer_ref)) INTO v_answer;
	END IF;
	RETURN payments.fake_remember(v_key, v_request, v_answer);
END
$$;

-- The way back from the page: NULL for a saving nobody knows. One that is over stays as it ended.
CREATE OR REPLACE FUNCTION payments.fake_finish_saving(p_ref text, p_end text, p_card text) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_saving payments.fake_savings;
BEGIN
	PERFORM 1 FROM payments.fake_customers
	 WHERE ref = (SELECT customer_ref FROM payments.fake_savings WHERE ref = p_ref) FOR SHARE;
	UPDATE payments.fake_savings
	   SET state = p_end, method_ref = CASE WHEN p_end = 'saved' THEN 'ppm_' || gen_random_uuid()::text END
	 WHERE ref = p_ref AND state = 'open' AND expires_at > now()
	RETURNING * INTO v_saving;
	IF FOUND THEN
		IF p_end = 'saved' THEN
			INSERT INTO payments.fake_methods (ref, customer_ref, card)
			VALUES (v_saving.method_ref, v_saving.customer_ref, p_card);
		END IF;
		PERFORM payments.fake_tell('saving', jsonb_build_object('ref', p_ref));
	END IF;
	RETURN (SELECT jsonb_build_object('open', false, 'return_url', return_url, 'language', language)
	          FROM payments.fake_savings WHERE ref = p_ref);
END
$$;

CREATE OR REPLACE FUNCTION payments.fake_charge(
	p_charge text, p_customer text, p_method text, p_amount bigint, p_currency text, p_statement text
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_key     text := 'charge/' || p_charge;
	v_request jsonb := jsonb_build_array(p_customer, p_method, p_amount, p_currency, p_statement);
	v_answer  jsonb := payments.fake_answered(v_key, v_request);
	v_card    text;
	v_state   text;
	v_payment payments.fake_payments;
BEGIN
	IF v_answer IS NOT NULL THEN
		RETURN v_answer;
	END IF;
	SELECT card INTO v_card FROM payments.fake_methods WHERE ref = p_method AND customer_ref = p_customer FOR SHARE;
	IF v_card = 'lost_unmade' THEN
		RETURN jsonb_build_object('lost', 'the request was lost on its way');
	END IF;
	IF v_card IS NULL OR p_amount <= 0 THEN
		RETURN payments.fake_remember(v_key, v_request, jsonb_build_object('refused',
			CASE WHEN v_card IS NULL THEN 'the customer has no such payment method' ELSE 'the amount is not above 0' END));
	END IF;
	v_state := CASE
		WHEN v_card IN ('good', 'lost_made') THEN 'succeeded'
		WHEN v_card = 'pending_first' THEN 'pending'
		WHEN v_card IN ('declined', 'needs_customer') THEN v_card
	END;
	IF v_state IS NULL THEN
		RAISE EXCEPTION 'the pretended provider has no card %', v_card;
	END IF;
	INSERT INTO payments.fake_payments (charge_id, customer_ref, method_ref, card, amount, currency, state)
	VALUES (p_charge, p_customer, p_method, v_card, p_amount, p_currency, v_state)
	RETURNING * INTO v_payment;
	PERFORM payments.fake_tell('charge', to_jsonb(v_payment));
	v_answer := payments.fake_remember(v_key, v_request, jsonb_build_object('ok', to_jsonb(v_payment)));
	IF v_card = 'lost_made' THEN
		RETURN jsonb_build_object('lost', 'the answer was lost on its way');
	END IF;
	RETURN v_answer;
END
$$;

-- Pays what was undecided for half a minute: the payment p_payment, or every one for NULL.
CREATE OR REPLACE FUNCTION payments.fake_decide(p_payment text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	WITH decided AS (
		UPDATE payments.fake_payments SET state = 'succeeded' WHERE ref IN (
			SELECT ref FROM payments.fake_payments
			 WHERE state = 'pending' AND card = 'pending_first' AND created_at <= now() - interval '30 seconds'
			   AND (p_payment IS NULL OR ref = p_payment)
			   FOR UPDATE SKIP LOCKED
		) RETURNING *
	)
	INSERT INTO payments.fake_events (kind, data) SELECT 'charge', to_jsonb(decided) FROM decided
$$;

-- By its reference, or by the mark and the customer: then the paid one, else the last one.
CREATE OR REPLACE FUNCTION payments.fake_look_up(p_payment text, p_charge text, p_customer text) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_ref text := p_payment;
BEGIN
	IF v_ref IS NULL THEN
		SELECT ref INTO v_ref FROM payments.fake_payments WHERE charge_id = p_charge AND customer_ref = p_customer
		 ORDER BY state = 'succeeded' DESC, created_at DESC LIMIT 1;
	END IF;
	PERFORM payments.fake_decide(v_ref) WHERE v_ref IS NOT NULL;
	RETURN (SELECT to_jsonb(p) FROM payments.fake_payments p WHERE ref = v_ref);
END
$$;

CREATE OR REPLACE FUNCTION payments.fake_unsent(p_limit bigint) RETURNS TABLE (event_id text, body text)
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM payments.fake_decide(NULL);
	RETURN QUERY
		SELECT e.id, jsonb_build_object('id', e.id, 'kind', e.kind, 'data', e.data)::text
		  FROM payments.fake_events e WHERE e.sent_at IS NULL ORDER BY e.seq LIMIT p_limit;
END
$$;

-- A payment that is still undecided cannot be cancelled and is answered as it is.
CREATE OR REPLACE FUNCTION payments.fake_cancel(p_payment text) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_payment payments.fake_payments;
BEGIN
	IF EXISTS (SELECT 1 FROM payments.fake_payments WHERE ref = p_payment AND card = 'lost_unmade') THEN
		RETURN jsonb_build_object('lost', 'the request was lost on its way');
	END IF;
	PERFORM payments.fake_decide(p_payment);
	UPDATE payments.fake_payments SET state = 'cancelled'
	 WHERE ref = p_payment AND state IN ('declined', 'needs_customer') RETURNING * INTO v_payment;
	IF FOUND THEN
		PERFORM payments.fake_tell('charge', to_jsonb(v_payment));
	ELSE
		SELECT * INTO v_payment FROM payments.fake_payments WHERE ref = p_payment;
		IF NOT FOUND THEN
			RETURN jsonb_build_object('refused', 'no such payment');
		END IF;
	END IF;
	IF v_payment.card = 'lost_made' THEN
		RETURN jsonb_build_object('lost', 'the answer was lost on its way');
	END IF;
	RETURN jsonb_build_object('ok', to_jsonb(v_payment));
END
$$;

-- p_refund is NULL for a refund made at the provider.
CREATE OR REPLACE FUNCTION payments.fake_make_refund(p_refund text, p_payment text, p_amount bigint, p_currency text)
RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_payment payments.fake_payments;
	v_refund  payments.fake_refunds;
	v_left    bigint;
BEGIN
	SELECT * INTO v_payment FROM payments.fake_payments WHERE ref = p_payment FOR UPDATE;
	IF NOT FOUND OR v_payment.state <> 'succeeded' OR v_payment.currency <> p_currency THEN
		RETURN jsonb_build_object('refused', 'no such paid payment in this currency');
	END IF;
	IF EXISTS (SELECT 1 FROM payments.fake_disputes WHERE payment_ref = p_payment AND state NOT IN ('won', 'lost')) THEN
		RETURN jsonb_build_object('refused', 'a dispute of the payment is open');
	END IF;
	SELECT v_payment.amount
	     - (SELECT COALESCE(sum(amount), 0) FROM payments.fake_refunds WHERE payment_ref = p_payment AND state <> 'failed')
	     - (SELECT COALESCE(sum(amount), 0) FROM payments.fake_disputes WHERE payment_ref = p_payment AND state = 'lost')
	  INTO v_left;
	IF p_amount <= 0 OR p_amount > v_left THEN
		RETURN jsonb_build_object('refused', format('%s %s is left to refund', v_left, p_currency));
	END IF;
	INSERT INTO payments.fake_refunds (refund_id, payment_ref, amount, currency)
	VALUES (p_refund, p_payment, p_amount, p_currency) RETURNING * INTO v_refund;
	PERFORM payments.fake_tell('refund', to_jsonb(v_refund));
	RETURN jsonb_build_object('ok', to_jsonb(v_refund));
END
$$;

CREATE OR REPLACE FUNCTION payments.fake_refund(p_refund text, p_payment text, p_amount bigint, p_currency text)
RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_key     text := 'refund/' || p_refund;
	v_request jsonb := jsonb_build_array(p_payment, p_amount, p_currency);
	v_answer  jsonb := payments.fake_answered(v_key, v_request);
	v_card    text;
BEGIN
	IF v_answer IS NOT NULL THEN
		RETURN v_answer;
	END IF;
	SELECT card INTO v_card FROM payments.fake_payments WHERE ref = p_payment;
	IF v_card = 'lost_unmade' THEN
		RETURN jsonb_build_object('lost', 'the request was lost on its way');
	END IF;
	v_answer := payments.fake_remember(v_key, v_request,
		payments.fake_make_refund(p_refund, p_payment, p_amount, p_currency));
	IF v_card = 'lost_made' THEN
		RETURN jsonb_build_object('lost', 'the answer was lost on its way');
	END IF;
	RETURN v_answer;
END
$$;

CREATE OR REPLACE FUNCTION payments.fake_remove_method(p_method text) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	DELETE FROM payments.fake_methods WHERE ref = p_method;
	IF FOUND THEN
		PERFORM payments.fake_tell('method_removed', jsonb_build_object('ref', p_method));
	END IF;
	RETURN jsonb_build_object('ok', NULL);
END
$$;

CREATE OR REPLACE FUNCTION payments.fake_remove_customer(p_customer text) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	DELETE FROM payments.fake_customers WHERE ref = p_customer;
	UPDATE payments.fake_savings
	   SET return_url = NULL, state = CASE WHEN state = 'open' THEN 'ended' ELSE state END
	 WHERE customer_ref = p_customer;
	PERFORM payments.fake_remove_method(ref) FROM payments.fake_methods WHERE customer_ref = p_customer;
	RETURN jsonb_build_object('ok', NULL);
END
$$;
"#;

pub(crate) fn with_tables(ddl: Ddl) -> Ddl {
    let ddl = ddl.sql(TABLES_DDL).sql(FUNCTIONS_DDL);
    fake_payouts::with_tables(fake_paying::with_table(ddl))
        .index(
            "payments.fake_savings_customer_idx",
            "CREATE INDEX fake_savings_customer_idx ON payments.fake_savings (customer_ref)",
        )
        .index(
            "payments.fake_methods_customer_idx",
            "CREATE INDEX fake_methods_customer_idx ON payments.fake_methods (customer_ref)",
        )
        .index(
            "payments.fake_payments_mark_idx",
            "CREATE INDEX fake_payments_mark_idx ON payments.fake_payments (customer_ref, charge_id)",
        )
        .index(
            "payments.fake_payments_pending_idx",
            "CREATE INDEX fake_payments_pending_idx ON payments.fake_payments (created_at) WHERE state = 'pending'",
        )
        .index(
            "payments.fake_refunds_payment_idx",
            "CREATE INDEX fake_refunds_payment_idx ON payments.fake_refunds (payment_ref)",
        )
        .index(
            "payments.fake_disputes_payment_idx",
            "CREATE INDEX fake_disputes_payment_idx ON payments.fake_disputes (payment_ref)",
        )
        .index(
            "payments.fake_events_unsent_idx",
            "CREATE INDEX fake_events_unsent_idx ON payments.fake_events (seq) WHERE sent_at IS NULL",
        )
}
