//! The table of charges and the functions that write it.
//!
//! - A charge is what its caller asked for, never changed, with the provider's references of the customer and the
//!   method copied, as a lookup needs them after the method is gone.
//! - `state`: `waiting`, `needs_customer`, or an end: `succeeded`, `declined`, `cancelled`, `not_made`. An end never
//!   changes; `late_paid_at` tells of a payment that came after one, `ended_by` of the operator who made one.
//!   `cancel_asked_at` is when somebody wanted a sent charge cancelled.
//! - `first_sent_at` is committed before the provider is first asked. `unanswered` counts the requests that may have
//!   worked for all we know; one that surely did nothing is taken off. While it is above 0 and no `payment_ref` is
//!   known only a lookup tells what happened.
//! - `holds_turn`: sent and not known to have ended. One charge of a method holds the turn. A charge that waits for
//!   somebody else has `attention`, a word for why, and holds none: `needs_customer`, `unanswered` (never answered, and too
//!   old to be sent again), `other_payment` (the provider holds something else under our mark), `too_long`.
//! - `tries` counts the claims, so it also tells the holder of the latest one. `next_at` is when it is looked at again;
//!   a webhook sets it to now, also while the charge is claimed, and that is kept when the claim ends.
//!
//! The words have no closed list here, as a constraint of a table that is there cannot be widened.
//!
//! Locks are taken in the order person, provider's secrets, method, charge. A charge that is made or sent holds its
//! method's row, so a method is taken out of use either before, and nothing is sent, or after, and the charge is seen.

use lifecycle::Ddl;

const TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS payments.charges (
	id              text        CONSTRAINT charges_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	caller          text        NOT NULL,
	key             text        NOT NULL,
	user_id         text        NOT NULL,
	method_id       text        NOT NULL,
	amount          bigint      NOT NULL CHECK (amount > 0),
	currency        text        NOT NULL,
	statement       text        NOT NULL,
	provider        text        NOT NULL,
	account         text        NOT NULL,
	mode            text        NOT NULL,
	customer_ref    text        NOT NULL,
	method_ref      text        NOT NULL,
	payment_ref     text,
	state           text        NOT NULL DEFAULT 'waiting',
	decline_reason  text,
	attention       text,
	holds_turn      boolean     NOT NULL DEFAULT false,
	first_sent_at   timestamptz,
	unanswered      integer     NOT NULL DEFAULT 0,
	tries           integer     NOT NULL DEFAULT 0,
	next_at         timestamptz NOT NULL DEFAULT now(),
	leased_until    timestamptz NOT NULL DEFAULT '-infinity',
	last_error      text,
	cancel_asked_at timestamptz,
	ended_at        timestamptz,
	ended_by        text,
	late_paid_at    timestamptz,
	created_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT charges_key_key UNIQUE (caller, key),
	CONSTRAINT charges_payment_key UNIQUE (provider, account, mode, payment_ref)
);
"#;

const FUNCTIONS_DDL: &str = r#"
-- The answer to a key that is known, NULL for a new one.
CREATE OR REPLACE FUNCTION payments.known_charge(
	p_caller text, p_key text, p_user text, p_method text, p_amount bigint, p_currency text, p_statement text
) RETURNS jsonb LANGUAGE sql STABLE AS $$
	SELECT CASE WHEN (user_id, method_id, amount, currency, statement)
	               = (p_user, p_method, p_amount, p_currency, p_statement)
	            THEN jsonb_build_object('charge', to_jsonb(c)) ELSE jsonb_build_object('refused', 'other_contents') END
	  FROM payments.charges c WHERE (caller, key) = (p_caller, p_key)
$$;

-- Makes a charge, once per key. Without p_version nothing is made, and "at" tells which provider's secrets have to be
-- read for it. "refused" has the reason for none.
CREATE OR REPLACE FUNCTION payments.make_charge(
	p_caller text, p_key text, p_user text, p_method text, p_amount bigint, p_currency text, p_statement text,
	p_version bigint
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_answer jsonb := payments.known_charge(p_caller, p_key, p_user, p_method, p_amount, p_currency, p_statement);
	v_method payments.methods;
	v_charge payments.charges;
BEGIN
	IF v_answer IS NOT NULL THEN
		RETURN v_answer;
	END IF;
	PERFORM payments.lock_user(p_user);
	IF EXISTS (SELECT 1 FROM payments.purged_users WHERE user_id = p_user) THEN
		RETURN jsonb_build_object('refused', 'account_deleted');
	END IF;
	SELECT * INTO v_method FROM payments.methods
	 WHERE id = p_method AND user_id = p_user AND state IN ('active', 'expired');
	IF NOT FOUND THEN
		RETURN jsonb_build_object('refused', 'no_such_method');
	END IF;
	IF v_method.state = 'expired'
	   OR make_date(v_method.expiry_year, v_method.expiry_month, 1) + interval '1 month' <= now() AT TIME ZONE 'UTC' THEN
		RETURN jsonb_build_object('refused', 'method_expired');
	END IF;
	IF p_version IS NULL THEN
		RETURN jsonb_build_object('at', jsonb_build_object('provider', v_method.provider,
			'account', jsonb_build_object('id', v_method.account, 'mode', v_method.mode)));
	END IF;
	PERFORM 1 FROM payments.secrets WHERE provider = v_method.provider AND version = p_version FOR SHARE;
	IF NOT FOUND THEN
		RETURN jsonb_build_object('refused', 'secrets_changed');
	END IF;
	PERFORM 1 FROM payments.methods WHERE id = p_method AND state = 'active' FOR UPDATE;
	IF NOT FOUND THEN
		RETURN jsonb_build_object('refused', 'no_such_method');
	END IF;
	INSERT INTO payments.charges (caller, key, user_id, method_id, amount, currency, statement, provider, account, mode,
	                              customer_ref, method_ref)
	VALUES (p_caller, p_key, p_user, p_method, p_amount, p_currency, p_statement, v_method.provider, v_method.account,
	        v_method.mode, v_method.customer_ref, v_method.method_ref)
	ON CONFLICT ON CONSTRAINT charges_key_key DO NOTHING RETURNING * INTO v_charge;
	IF NOT FOUND THEN
		RETURN payments.known_charge(p_caller, p_key, p_user, p_method, p_amount, p_currency, p_statement);
	END IF;
	RETURN jsonb_build_object('charge', to_jsonb(v_charge));
END
$$;

-- Asks to send a charge without a known payment, and records the request before it goes out. 'go', or why not: 'lost'
-- (it is no longer the caller's), 'over' (the provider may have forgotten the key), 'unusable' (the method or the
-- account is gone), 'turn' (another charge of the method is on its way).
CREATE OR REPLACE FUNCTION payments.send_charge(p_id text, p_tries integer, p_repeat interval) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_usable boolean;
	v_charge payments.charges;
BEGIN
	SELECT state = 'active' INTO v_usable FROM payments.methods
	 WHERE id = (SELECT method_id FROM payments.charges WHERE id = p_id) FOR UPDATE;
	SELECT * INTO v_charge FROM payments.charges
	 WHERE id = p_id AND tries = p_tries AND state = 'waiting' AND payment_ref IS NULL FOR UPDATE;
	IF NOT FOUND THEN
		RETURN 'lost';
	END IF;
	IF v_charge.first_sent_at <= now() - p_repeat THEN
		RETURN 'over';
	END IF;
	IF v_usable IS NOT TRUE OR EXISTS (SELECT 1 FROM payments.purged_users WHERE user_id = v_charge.user_id) THEN
		RETURN 'unusable';
	END IF;
	IF EXISTS (SELECT 1 FROM payments.charges WHERE method_id = v_charge.method_id AND holds_turn AND id <> p_id) THEN
		RETURN 'turn';
	END IF;
	UPDATE payments.charges
	   SET first_sent_at = coalesce(first_sent_at, now()), unanswered = unanswered + 1, holds_turn = attention IS NULL
	 WHERE id = p_id;
	RETURN 'go';
END
$$;

-- Ends a claim without an end of the charge. p_undone takes back a request that surely did nothing.
CREATE OR REPLACE FUNCTION payments.charge_waits(
	p_id text, p_tries integer, p_undone boolean, p_payment_ref text, p_attention text, p_why text, p_too_long interval
) RETURNS void LANGUAGE sql VOLATILE AS $$
	UPDATE payments.charges c
	   SET unanswered   = c.unanswered - p_undone::int,
	       payment_ref  = coalesce(c.payment_ref, p_payment_ref),
	       attention    = said.attention,
	       holds_turn   = c.holds_turn AND said.attention IS NULL,
	       last_error   = p_why,
	       leased_until = '-infinity',
	       next_at      = CASE WHEN c.next_at < c.leased_until THEN c.next_at
	                           WHEN said.attention IS NOT NULL THEN now() + interval '6 hours'
	                           ELSE now() + least(greatest((now() - coalesce(c.first_sent_at, c.created_at)) / 2,
	                                                       interval '15 seconds'), interval '1 hour') END
	  FROM (SELECT coalesce(p_attention, attention,
	                        CASE WHEN first_sent_at <= now() - p_too_long THEN 'too_long' END) AS attention
	          FROM payments.charges WHERE id = p_id) said
	 WHERE c.id = p_id AND c.tries = p_tries AND c.state = 'waiting'
$$;

-- Ends a charge, once: "ended" has it as it is now, "before" the end it had. Without a payment (p_payment_ref) it ends
-- only when no request can have made one, else "open" is answered; p_undone tells that the last request made none.
CREATE OR REPLACE FUNCTION payments.end_charge(p_id text, p_state text, p_payment_ref text, p_undone boolean, p_why text)
RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge payments.charges;
BEGIN
	SELECT * INTO v_charge FROM payments.charges WHERE id = p_id FOR UPDATE;
	IF v_charge.state NOT IN ('waiting', 'needs_customer') THEN
		RETURN jsonb_build_object('before', v_charge.state);
	END IF;
	IF p_payment_ref IS NULL AND (v_charge.payment_ref IS NOT NULL OR v_charge.unanswered - p_undone::int > 0) THEN
		RETURN jsonb_build_object('open', true);
	END IF;
	UPDATE payments.charges
	   SET state = p_state, payment_ref = coalesce(p_payment_ref, payment_ref), attention = NULL, holds_turn = false,
	       decline_reason = CASE WHEN p_state = 'declined' THEN decline_reason END, unanswered = 0, last_error = p_why,
	       leased_until = '-infinity', next_at = 'infinity', ended_at = now()
	 WHERE id = p_id RETURNING * INTO v_charge;
	RETURN jsonb_build_object('ended', to_jsonb(v_charge));
END
$$;

-- A webhook told of a payment: its charge is looked up at once. False for a payment that this end does not cover.
CREATE OR REPLACE FUNCTION payments.charge_told(
	p_provider text, p_account text, p_mode text, p_charge text, p_payment_ref text, p_paid boolean
) RETURNS boolean LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge payments.charges;
BEGIN
	SELECT * INTO v_charge FROM payments.charges
	 WHERE (provider, account, mode) = (p_provider, p_account, p_mode) AND (id = p_charge OR payment_ref = p_payment_ref)
	 ORDER BY (payment_ref = p_payment_ref) IS TRUE DESC LIMIT 1 FOR UPDATE;
	IF v_charge.state = 'waiting' THEN
		UPDATE payments.charges SET next_at = least(next_at, now()) WHERE id = v_charge.id;
		RETURN true;
	END IF;
	RETURN v_charge.id IS NULL OR NOT p_paid
	    OR (v_charge.state = 'succeeded' AND v_charge.payment_ref = p_payment_ref);
END
$$;
"#;

pub(crate) fn with_table(ddl: Ddl) -> Ddl {
    ddl.sql(TABLE_DDL)
        .sql(FUNCTIONS_DDL)
        .index(
            "payments.charges_turn_idx",
            "CREATE UNIQUE INDEX charges_turn_idx ON payments.charges (method_id) WHERE holds_turn",
        )
        .index(
            "payments.charges_due_idx",
            "CREATE INDEX charges_due_idx ON payments.charges (next_at) WHERE state = 'waiting'",
        )
        .index(
            "payments.charges_open_idx",
            "CREATE INDEX charges_open_idx ON payments.charges (provider) WHERE state IN ('waiting', 'needs_customer')",
        )
        .index(
            "payments.charges_person_idx",
            "CREATE INDEX charges_person_idx ON payments.charges (user_id, created_at)",
        )
        .index(
            "payments.charges_method_idx",
            "CREATE INDEX charges_method_idx ON payments.charges (method_id, created_at)",
        )
        .index(
            "payments.charges_attention_idx",
            "CREATE INDEX charges_attention_idx ON payments.charges (created_at) WHERE attention IS NOT NULL",
        )
}
