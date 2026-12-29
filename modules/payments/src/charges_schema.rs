//! The table of charges and the functions that write it.
//!
//! - A charge is what its caller asked for, never changed, with the provider's references of the customer and the
//!   method copied, as a lookup needs them after the method is gone.
//! - `state`: `waiting`, `needs_customer`, or an end: `succeeded`, `declined`, `cancelled`, `not_made`. An end never
//!   changes; `late_paid_at` tells of a payment that came after one, and `payment_ref` is then that payment. `ended_by`
//!   is the operator whose act was the end. `cancel_asked_at` is when somebody wanted a charge cancelled that could not
//!   end at once: nothing is sent after it.
//! - `first_sent_at` is committed before the provider is first asked. `unanswered` counts the requests that may have
//!   worked for all we know; one that surely did nothing is taken off. While it is above 0 and no `payment_ref` is
//!   known only a lookup tells what happened.
//! - `holds_turn`: sent and not known to have ended. One charge of a method holds the turn. A charge that waits for
//!   the operator has `attention`, a word for why, and holds none: `unanswered` (never answered, and it is not sent again),
//!   `other_payment` (the provider holds something else under our mark), `too_long`. One in `needs_customer` holds none
//!   either. An older version wrote that word into `attention` and left the state; the next lookup moves such a charge on.
//! - `tries` counts the claims, so it also tells the holder of the latest one. `next_at` is when it is looked at again;
//!   a webhook sets it to now, also while the charge is claimed, and that is kept when the claim ends.
//!
//! A webhook that tells of a paid payment is not done while its charge is open: the fact in `webhook_facts` is the trace of
//! the money. No end but `succeeded` passes over one of the amount asked for (`told_paid`), and one of another amount
//! is shown to the operator, before and after the end (`told_payments`).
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

-- Makes a charge, once per key: whoever waited for the person's lock looks for the key again. Without p_version nothing is made, and "at" tells which provider's secrets have to be
-- read for it. "refused" has the reason for none.
CREATE OR REPLACE FUNCTION payments.make_charge_once(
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
	v_answer := payments.known_charge(p_caller, p_key, p_user, p_method, p_amount, p_currency, p_statement);
	IF v_answer IS NOT NULL THEN
		RETURN v_answer;
	END IF;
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
-- (it is no longer the caller's), 'cancelled' (somebody wants it cancelled), 'over' (the provider may have forgotten the key), 'unusable' (the method or the
-- account is gone), 'turn' (another charge of the method is on its way).
CREATE OR REPLACE FUNCTION payments.send_wanted_charge(p_id text, p_tries integer, p_repeat interval) RETURNS text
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
	IF v_charge.cancel_asked_at IS NOT NULL THEN
		RETURN 'cancelled';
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

-- Ends a claim without an end of the charge. p_undone takes back a request that surely did nothing. The answer is the
-- charge's attention when it has one from now on, else NULL.
CREATE OR REPLACE FUNCTION payments.charge_waits_on(
	p_id text, p_tries integer, p_undone boolean, p_payment_ref text, p_attention text, p_why text, p_too_long interval
) RETURNS text LANGUAGE sql VOLATILE AS $$
	UPDATE payments.charges c
	   SET unanswered   = c.unanswered - p_undone::int,
	       payment_ref  = coalesce(c.payment_ref, p_payment_ref),
	       attention    = said.attention,
	       holds_turn   = c.holds_turn AND said.attention IS NULL,
	       last_error   = p_why,
	       leased_until = '-infinity',
	       next_at      = CASE WHEN c.next_at < c.leased_until THEN c.next_at
	                           WHEN said.attention IS NOT NULL AND c.cancel_asked_at IS NULL
	                           THEN now() + interval '6 hours'
	                           ELSE now() + least(greatest((now() - coalesce(c.cancel_asked_at, c.first_sent_at,
	                                                                         c.created_at)) / 2,
	                                                       interval '15 seconds'),
	                                              CASE WHEN said.attention IS NULL THEN interval '1 hour'
	                                                   ELSE interval '6 hours' END) END
	  FROM (SELECT attention AS before,
	               coalesce(p_attention, attention,
	                        CASE WHEN first_sent_at <= now() - p_too_long THEN 'too_long' END) AS attention
	          FROM payments.charges WHERE id = p_id) said
	 WHERE c.id = p_id AND c.tries = p_tries AND c.state IN ('waiting', 'needs_customer')
	RETURNING CASE WHEN said.before IS NULL THEN c.attention END
$$;

-- Ends a claim: only the person can go on. The charge as it is now, NULL when this was known or the claim is lost. For a
-- deleted account nobody can, so it is to be cancelled.
CREATE OR REPLACE FUNCTION payments.charge_needs_customer(p_id text, p_tries integer, p_payment_ref text) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge payments.charges;
BEGIN
	SELECT * INTO v_charge FROM payments.charges WHERE id = p_id AND tries = p_tries AND state = 'waiting' FOR UPDATE;
	IF NOT FOUND THEN
		RETURN NULL;
	END IF;
	IF EXISTS (SELECT 1 FROM payments.purged_users WHERE user_id = v_charge.user_id) THEN
		v_charge.cancel_asked_at := coalesce(v_charge.cancel_asked_at, now());
	END IF;
	UPDATE payments.charges
	   SET state = 'needs_customer', payment_ref = p_payment_ref, attention = NULL, holds_turn = false, last_error = NULL,
	       cancel_asked_at = v_charge.cancel_asked_at, leased_until = '-infinity',
	       next_at = CASE WHEN next_at < leased_until THEN next_at
	                      WHEN v_charge.cancel_asked_at IS NOT NULL THEN now()
	                      ELSE now() + interval '1 hour' END
	 WHERE id = p_id RETURNING * INTO v_charge;
	RETURN to_jsonb(v_charge);
END
$$;

-- The payments a webhook told as paid that no charge took: a fact stays given while its charge is open, and after that when
-- the end does not cover it. "asked_for" tells one of what the charge asked for.
CREATE OR REPLACE FUNCTION payments.told_payments(c payments.charges)
RETURNS TABLE (told_ref text, told_amount bigint, told_currency text, asked_for boolean) LANGUAGE sql STABLE AS $$
	SELECT DISTINCT f.fact #>> '{charge,payment_ref}', (f.fact #>> '{charge,amount}')::bigint, f.fact #>> '{charge,currency}',
	       (f.fact #>> '{charge,amount}')::bigint = c.amount AND f.fact #>> '{charge,currency}' = c.currency
	  FROM payments.webhook_facts f
	 WHERE f.done_at IS NULL AND f.fact #>> '{charge,state}' = 'succeeded'
	   AND (f.provider, f.account, f.mode) = (c.provider, c.account, c.mode)
	   AND (f.fact #>> '{charge,charge_id}' = c.id OR f.fact #>> '{charge,payment_ref}' = c.payment_ref)
	   AND NOT (f.fact #>> '{charge,payment_ref}' IS NOT DISTINCT FROM c.payment_ref
	            AND (c.state = 'succeeded' OR c.late_paid_at IS NOT NULL))
$$;

-- The payment an open charge was paid with, as a webhook told; the one it is looked up by first. **Every end without a
-- success asks this after it has locked the charge.** A fact kept later is given after the end and is late.
CREATE OR REPLACE FUNCTION payments.told_paid(c payments.charges) RETURNS text LANGUAGE sql STABLE AS $$
	SELECT told_ref FROM payments.told_payments(c) WHERE asked_for
	 ORDER BY (told_ref = c.payment_ref) IS TRUE DESC, told_ref LIMIT 1
$$;

-- Ends a charge, once: "ended" has it as it is now, "before" the end it had. Without a payment (p_payment_ref) it ends
-- only when no request can have made one, else "open" is answered; p_undone tells that the last request made none.
-- "told_paid": a webhook told that it was paid, so it is looked up by that payment and ends only as succeeded.
CREATE OR REPLACE FUNCTION payments.end_open_charge(
	p_id text, p_state text, p_payment_ref text, p_undone boolean, p_why text
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge payments.charges;
	v_told   text;
BEGIN
	SELECT * INTO v_charge FROM payments.charges WHERE id = p_id FOR UPDATE;
	IF v_charge.state NOT IN ('waiting', 'needs_customer') THEN
		RETURN jsonb_build_object('before', v_charge.state);
	END IF;
	v_told := CASE WHEN p_state <> 'succeeded' THEN payments.told_paid(v_charge) END;
	IF v_told IS NOT NULL THEN
		UPDATE payments.charges SET payment_ref = v_told, next_at = least(next_at, now())
		 WHERE id = p_id AND payment_ref IS DISTINCT FROM v_told;
		RETURN jsonb_build_object('told_paid', v_told);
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

-- What of a charge an operator decides by.
CREATE OR REPLACE FUNCTION payments.charge_seen(c payments.charges) RETURNS text LANGUAGE sql STABLE AS $$
	SELECT left(md5(jsonb_build_array(c.state, c.attention, c.payment_ref, c.unanswered,
	                                  extract(epoch FROM c.cancel_asked_at), c.late_paid_at IS NOT NULL,
	                                  (SELECT jsonb_agg(t ORDER BY t.told_ref, t.told_amount)
	                                     FROM payments.told_payments(c) t))::text), 16)
$$;

-- Cancels a charge. "ended": it is over by this call, as no request can have made a payment. "before": it had ended.
-- "asked": the provider has to confirm it, and it can still end another way. "changed": it is not as p_seen says.
CREATE OR REPLACE FUNCTION payments.ask_cancel(p_id text, p_seen text, p_operator text) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge payments.charges;
	v_ended  jsonb;
BEGIN
	SELECT * INTO v_charge FROM payments.charges WHERE id = p_id FOR UPDATE;
	IF NOT FOUND OR payments.charge_seen(v_charge) <> p_seen THEN
		RETURN jsonb_build_object('changed', true);
	END IF;
	IF v_charge.state NOT IN ('waiting', 'needs_customer') THEN
		RETURN jsonb_build_object('before', to_jsonb(v_charge));
	END IF;
	IF v_charge.payment_ref IS NULL AND v_charge.unanswered = 0 THEN
		v_ended := payments.end_open_charge(p_id, 'cancelled', NULL, false, 'cancelled before a payment was made');
		IF v_ended ? 'ended' THEN
			UPDATE payments.charges SET ended_by = p_operator WHERE id = p_id;
			RETURN v_ended;
		END IF;
	END IF;
	IF v_charge.cancel_asked_at IS NULL THEN
		UPDATE payments.charges SET cancel_asked_at = now(), next_at = least(next_at, now()) WHERE id = p_id
		RETURNING * INTO v_charge;
	END IF;
	RETURN jsonb_build_object('asked', to_jsonb(v_charge));
END
$$;

-- Whether no request to the provider can be on its way any more: none goes out 23 hours after the first one nor once
-- the charge is to be cancelled, and none takes an hour.
CREATE OR REPLACE FUNCTION payments.nothing_on_its_way(c payments.charges) RETURNS boolean LANGUAGE sql STABLE AS $$
	SELECT coalesce(c.first_sent_at <= now() - interval '24 hours', false)
	    OR coalesce(c.cancel_asked_at <= now() - interval '1 hour', false)
$$;

-- The operator ends a charge as not made: "ended". "told_paid": a webhook told that it was paid with that payment. "changed":
-- it is not as p_seen says, or something can be on its way.
CREATE OR REPLACE FUNCTION payments.end_by_hand(p_id text, p_seen text, p_operator text, p_why text) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge payments.charges;
	v_told   text;
BEGIN
	SELECT * INTO v_charge FROM payments.charges
	 WHERE id = p_id AND state IN ('waiting', 'needs_customer') FOR UPDATE;
	IF NOT FOUND THEN
		RETURN jsonb_build_object('changed', true);
	END IF;
	v_told := payments.told_paid(v_charge);
	IF v_told IS NOT NULL THEN
		RETURN jsonb_build_object('told_paid', v_told);
	END IF;
	IF payments.charge_seen(v_charge) <> p_seen OR NOT payments.nothing_on_its_way(v_charge) THEN
		RETURN jsonb_build_object('changed', true);
	END IF;
	UPDATE payments.charges
	   SET state = 'not_made', attention = NULL, holds_turn = false, unanswered = 0, last_error = p_why,
	       leased_until = '-infinity', next_at = 'infinity', ended_at = now(), ended_by = p_operator
	 WHERE id = p_id RETURNING * INTO v_charge;
	RETURN jsonb_build_object('ended', to_jsonb(v_charge));
END
$$;

-- A deleted account: what was never sent and what needs the person is to be cancelled. One that is on its way ends by what
-- the provider made of it.
CREATE OR REPLACE FUNCTION payments.forget_charges(p_user text) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM payments.purge_user(p_user);
	-- Before the update, which would not see that one was moved to needs_customer meanwhile.
	PERFORM 1 FROM payments.charges WHERE user_id = p_user AND state IN ('waiting', 'needs_customer') ORDER BY id FOR UPDATE;
	UPDATE payments.charges SET cancel_asked_at = now(), next_at = least(next_at, now())
	 WHERE user_id = p_user AND cancel_asked_at IS NULL
	   AND (state = 'needs_customer' OR (state = 'waiting' AND payment_ref IS NULL AND unanswered = 0));
END
$$;

-- An ended charge was paid after all: the charge, once. The caller holds its row.
CREATE OR REPLACE FUNCTION payments.charge_paid_late(p_id text, p_payment_ref text) RETURNS jsonb
LANGUAGE sql VOLATILE AS $$
	UPDATE payments.charges c SET late_paid_at = now(), payment_ref = p_payment_ref
	 WHERE c.id = p_id AND c.state IN ('declined', 'cancelled', 'not_made') AND c.late_paid_at IS NULL
	RETURNING to_jsonb(c)
$$;

-- A webhook told of a payment: an open charge is looked up at once, by a payment that was paid as it asked for, and such a
-- fact "waits" until the charge has ended (told_payments). "late" has a charge that was paid after its end. "done" is false for a payment that neither the end nor an earlier late payment covers.
CREATE OR REPLACE FUNCTION payments.take_told_charge(
	p_provider text, p_account text, p_mode text, p_charge text, p_payment_ref text, p_amount bigint, p_currency text,
	p_paid boolean
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge payments.charges;
BEGIN
	SELECT * INTO v_charge FROM payments.charges
	 WHERE (provider, account, mode) = (p_provider, p_account, p_mode) AND (id = p_charge OR payment_ref = p_payment_ref)
	 ORDER BY (payment_ref = p_payment_ref) IS TRUE DESC LIMIT 1 FOR UPDATE;
	IF v_charge.state IN ('waiting', 'needs_customer') THEN
		UPDATE payments.charges
		   SET next_at = least(next_at, now()),
		       payment_ref = CASE WHEN p_paid AND (amount, currency) = (p_amount, p_currency)
		                          THEN coalesce(payments.told_paid(v_charge), p_payment_ref) ELSE payment_ref END
		 WHERE id = v_charge.id;
		RETURN CASE WHEN p_paid THEN jsonb_build_object('waits', true) ELSE jsonb_build_object('done', true) END;
	END IF;
	IF v_charge.id IS NULL OR NOT p_paid
	   OR (v_charge.payment_ref = p_payment_ref AND (v_charge.state = 'succeeded' OR v_charge.late_paid_at IS NOT NULL)) THEN
		RETURN jsonb_build_object('done', true);
	END IF;
	IF v_charge.state = 'succeeded' OR v_charge.late_paid_at IS NOT NULL
	   OR (v_charge.amount, v_charge.currency) <> (p_amount, p_currency) THEN
		RETURN jsonb_build_object('done', false);
	END IF;
	RETURN jsonb_build_object('late', payments.charge_paid_late(v_charge.id, p_payment_ref));
END
$$;
"#;

pub(crate) fn with_table(ddl: Ddl) -> Ddl {
    ddl.sql(TABLE_DDL)
        .sql(FUNCTIONS_DDL)
        .index(
            "payments.webhook_facts_paid_charge_idx",
            "CREATE INDEX webhook_facts_paid_charge_idx ON payments.webhook_facts ((fact #>> '{charge,charge_id}')) \
              WHERE done_at IS NULL AND fact #>> '{charge,state}' = 'succeeded'",
        )
        .index(
            "payments.webhook_facts_paid_ref_idx",
            "CREATE INDEX webhook_facts_paid_ref_idx ON payments.webhook_facts ((fact #>> '{charge,payment_ref}')) \
              WHERE done_at IS NULL AND fact #>> '{charge,state}' = 'succeeded'",
        )
        .index(
            "payments.charges_turn_idx",
            "CREATE UNIQUE INDEX charges_turn_idx ON payments.charges (method_id) WHERE holds_turn",
        )
        .index(
            "payments.charges_next_idx",
            "CREATE INDEX charges_next_idx ON payments.charges (next_at) WHERE state IN ('waiting', 'needs_customer')",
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
        .index(
            "payments.charges_late_idx",
            "CREATE INDEX charges_late_idx ON payments.charges (late_paid_at) WHERE late_paid_at IS NOT NULL",
        )
        .index(
            "payments.charges_created_idx",
            "CREATE INDEX charges_created_idx ON payments.charges (created_at)",
        )
}
