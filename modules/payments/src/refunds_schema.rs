//! The money of charges that goes back, and the functions that write it.
//!
//! - `refunds`: with a `key` one the caller asked for, without one that was made at the provider. `state`: `waiting`, `made`,
//!   `failed` (never made, or made and failed later). The id is the mark and the key at the provider for every try, so
//!   the tries of one refund are one refund. `unanswered`: the last request may have worked for all we know, and it was
//!   committed with `last_sent_at` before it went out. `attention` has a word when the operator should look.
//! - `disputes`: what the bank took back, as the provider told it last.
//! - `charge_returns`: when the provider is asked next about the refunds and disputes of a charge, `infinity` when there is
//!   nothing to ask. `tries` counts the claims, so it also tells the holder of the latest one.
//!
//! One claim works on all the money of a charge that goes back: it lists what the provider holds, takes that over, and
//! sends what is still wanted, one refund after the other. So a state here is always the one of a lookup, and a webhook
//! only makes a charge due.
//!
//! **Never more goes back than was paid.** A refund is written down only when it fits beside every refund that has not
//! failed and every dispute that is not won, and it is sent only when it still does; both under the lock of the charge's
//! row. What is refunded on the provider's own page at the same moment is refused there.
//!
//! The words have no closed list here, as a constraint of a table that is there cannot be widened.
//!
//! Locks are taken in the order provider's secrets, charge, `charge_returns`, refund, dispute.

use lifecycle::Ddl;

const TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS payments.refunds (
	id           text        CONSTRAINT refunds_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	charge_id    text        NOT NULL,
	key          text,
	amount       bigint      NOT NULL CHECK (amount > 0),
	currency     text        NOT NULL,
	state        text        NOT NULL DEFAULT 'waiting',
	refund_ref   text,
	unanswered   boolean     NOT NULL DEFAULT false,
	last_sent_at timestamptz,
	attention    text,
	last_error   text,
	ended_by     text,
	created_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
	CONSTRAINT refunds_key_key UNIQUE (charge_id, key),
	CONSTRAINT refunds_ref_key UNIQUE (charge_id, refund_ref)
);

CREATE TABLE IF NOT EXISTS payments.disputes (
	charge_id   text        NOT NULL,
	dispute_ref text        NOT NULL,
	amount      bigint      NOT NULL,
	currency    text        NOT NULL,
	state       text        NOT NULL,
	created_at  timestamptz NOT NULL DEFAULT clock_timestamp(),
	CONSTRAINT disputes_pkey PRIMARY KEY (charge_id, dispute_ref)
);

CREATE TABLE IF NOT EXISTS payments.charge_returns (
	charge_id    text        CONSTRAINT charge_returns_pkey PRIMARY KEY,
	next_at      timestamptz NOT NULL DEFAULT now(),
	due_since    timestamptz NOT NULL DEFAULT now(),
	claimed_at   timestamptz,
	leased_until timestamptz NOT NULL DEFAULT '-infinity',
	tries        integer     NOT NULL DEFAULT 0
);
"#;

const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION payments.was_paid(c payments.charges) RETURNS boolean LANGUAGE sql IMMUTABLE AS $$
	SELECT c.state = 'succeeded' OR c.late_paid_at IS NOT NULL
$$;

-- Every part of a charge that is not with us or will not be: "gone" when it went, else it waits. A part in another currency
-- counts as the whole.
CREATE OR REPLACE FUNCTION payments.parts_back(c payments.charges) RETURNS TABLE (part bigint, gone boolean)
LANGUAGE sql STABLE AS $$
	SELECT CASE WHEN r.currency = c.currency THEN r.amount ELSE c.amount END, r.state = 'made'
	  FROM payments.refunds r WHERE r.charge_id = c.id AND r.state <> 'failed'
	UNION ALL
	SELECT CASE WHEN d.currency = c.currency THEN d.amount ELSE c.amount END, true
	  FROM payments.disputes d WHERE d.charge_id = c.id AND d.state <> 'won'
$$;

CREATE OR REPLACE FUNCTION payments.returned_of(c payments.charges) RETURNS bigint LANGUAGE sql STABLE AS $$
	SELECT coalesce(sum(part) FILTER (WHERE gone), 0)::bigint FROM payments.parts_back(c)
$$;

-- The refunds and disputes of a charge as they are shown.
CREATE OR REPLACE FUNCTION payments.charge_back(c payments.charges) RETURNS jsonb LANGUAGE sql STABLE AS $$
	SELECT jsonb_build_object(
		'returned', payments.returned_of(c),
		'refunds', (SELECT coalesce(jsonb_agg(to_jsonb(r) ORDER BY r.created_at, r.id), '[]')
		              FROM payments.refunds r WHERE r.charge_id = c.id),
		'disputes', (SELECT coalesce(jsonb_agg(to_jsonb(d) ORDER BY d.created_at, d.dispute_ref), '[]')
		               FROM payments.disputes d WHERE d.charge_id = c.id))
$$;

CREATE OR REPLACE FUNCTION payments.returns_due(p_charge text) RETURNS void LANGUAGE sql VOLATILE AS $$
	INSERT INTO payments.charge_returns AS r (charge_id) VALUES (p_charge)
	ON CONFLICT (charge_id) DO UPDATE SET next_at = least(r.next_at, now()), due_since = now()
$$;

-- What is answered to a refund without making one; NULL when it can be made.
CREATE OR REPLACE FUNCTION payments.refund_known(c payments.charges, p_key text, p_amount bigint) RETURNS jsonb
LANGUAGE plpgsql STABLE AS $$
DECLARE
	v_refund payments.refunds;
	v_left   bigint;
BEGIN
	SELECT * INTO v_refund FROM payments.refunds WHERE charge_id = c.id AND key = p_key;
	IF FOUND THEN
		RETURN CASE WHEN v_refund.amount = p_amount THEN jsonb_build_object('refund', to_jsonb(v_refund))
		            ELSE to_jsonb('other_contents'::text) END;
	END IF;
	IF NOT payments.was_paid(c) THEN
		RETURN to_jsonb('not_paid'::text);
	END IF;
	SELECT greatest(c.amount - coalesce(sum(part), 0), 0) INTO v_left FROM payments.parts_back(c);
	IF p_amount > v_left THEN
		RETURN jsonb_build_object('too_much', jsonb_build_object('left', v_left));
	END IF;
	RETURN NULL;
END
$$;

-- Asks for a refund, once per key: "answer". Without p_version nothing is made, and "at" tells which provider's secrets
-- have to be read for it; "secrets_changed" when p_version is not the one that is stored.
CREATE OR REPLACE FUNCTION payments.ask_refund(
	p_caller text, p_charge_key text, p_key text, p_amount bigint, p_version bigint
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge payments.charges;
	v_refund payments.refunds;
	v_known  jsonb;
BEGIN
	SELECT * INTO v_charge FROM payments.charges WHERE caller = p_caller AND key = p_charge_key;
	IF NOT FOUND THEN
		RETURN jsonb_build_object('answer', 'no_such_charge');
	END IF;
	v_known := payments.refund_known(v_charge, p_key, p_amount);
	IF v_known IS NOT NULL THEN
		RETURN jsonb_build_object('answer', v_known);
	END IF;
	IF p_version IS NULL THEN
		RETURN jsonb_build_object('at', jsonb_build_object('provider', v_charge.provider,
			'account', jsonb_build_object('id', v_charge.account, 'mode', v_charge.mode)));
	END IF;
	PERFORM 1 FROM payments.secrets WHERE provider = v_charge.provider AND version = p_version FOR SHARE;
	IF NOT FOUND THEN
		RETURN to_jsonb('secrets_changed'::text);
	END IF;
	SELECT * INTO v_charge FROM payments.charges WHERE id = v_charge.id FOR UPDATE;
	v_known := payments.refund_known(v_charge, p_key, p_amount);
	IF v_known IS NOT NULL THEN
		RETURN jsonb_build_object('answer', v_known);
	END IF;
	INSERT INTO payments.refunds (charge_id, key, amount, currency)
	VALUES (v_charge.id, p_key, p_amount, v_charge.currency) RETURNING * INTO v_refund;
	PERFORM payments.returns_due(v_charge.id);
	RETURN jsonb_build_object('answer', jsonb_build_object('refund', to_jsonb(v_refund)));
END
$$;

-- A refund that is not in the state it was, as it is told.
CREATE OR REPLACE FUNCTION payments.refund_change(r payments.refunds) RETURNS jsonb LANGUAGE sql IMMUTABLE AS $$
	SELECT jsonb_build_object('kind', 'refund', 'state', r.state, 'refund_key', r.key, 'reference', r.refund_ref,
	                          'amount', r.amount, 'currency', r.currency)
$$;

-- Takes over what the provider holds of a claimed charge and says what to send next. "changes" are to be told, with "returned"
-- now; "send" is a refund whose request is written down here, before it goes out. NULL when the claim is lost.
-- p_refunds and p_disputes are lists of what is held; what they do not name stays as it is.
CREATE OR REPLACE FUNCTION payments.take_returns(p_charge text, p_tries integer, p_refunds jsonb, p_disputes jsonb)
RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge  payments.charges;
	v_claimed timestamptz;
	v_held    jsonb;
	v_state   text;
	v_before  text;
	v_refund  payments.refunds;
	v_changes jsonb := '[]';
	v_over    boolean;
BEGIN
	SELECT * INTO v_charge FROM payments.charges WHERE id = p_charge FOR UPDATE;
	SELECT claimed_at INTO v_claimed FROM payments.charge_returns
	 WHERE charge_id = p_charge AND tries = p_tries FOR UPDATE;
	IF NOT FOUND THEN
		RETURN NULL;
	END IF;
	FOR v_held IN SELECT value FROM jsonb_array_elements(p_refunds) LOOP
		-- By its reference, else by our mark. One with our mark that is not what was asked for counts as made there.
		SELECT * INTO v_refund FROM payments.refunds r
		 WHERE r.charge_id = p_charge
		   AND (r.refund_ref = v_held ->> 'refund_ref'
		        OR (r.id = v_held ->> 'refund_id' AND r.key IS NOT NULL AND r.refund_ref IS NULL
		            AND r.amount = (v_held ->> 'amount')::bigint AND r.currency = v_held ->> 'currency'))
		 ORDER BY r.refund_ref IS NULL LIMIT 1;
		IF NOT FOUND THEN
			INSERT INTO payments.refunds (charge_id, amount, currency, refund_ref)
			VALUES (p_charge, (v_held ->> 'amount')::bigint, v_held ->> 'currency', v_held ->> 'refund_ref')
			RETURNING * INTO v_refund;
		END IF;
		v_before := v_refund.state;
		v_state := CASE WHEN v_held ->> 'state' <> 'pending' THEN v_held ->> 'state'
		                WHEN v_before = 'made' THEN 'made' ELSE 'waiting' END;
		UPDATE payments.refunds
		   SET state = v_state, refund_ref = v_held ->> 'refund_ref', unanswered = false,
		       attention = CASE WHEN v_state = 'waiting' THEN attention END,
		       last_error = CASE WHEN v_state = v_before THEN last_error END
		 WHERE id = v_refund.id RETURNING * INTO v_refund;
		IF v_state <> v_before AND v_state <> 'waiting' THEN
			v_changes := v_changes || payments.refund_change(v_refund);
		END IF;
	END LOOP;
	FOR v_held IN SELECT value FROM jsonb_array_elements(p_disputes) LOOP
		SELECT state INTO v_before FROM payments.disputes
		 WHERE charge_id = p_charge AND dispute_ref = v_held ->> 'dispute_ref';
		INSERT INTO payments.disputes (charge_id, dispute_ref, amount, currency, state)
		VALUES (p_charge, v_held ->> 'dispute_ref', (v_held ->> 'amount')::bigint, v_held ->> 'currency',
		        v_held ->> 'state')
		ON CONFLICT ON CONSTRAINT disputes_pkey
		DO UPDATE SET amount = EXCLUDED.amount, currency = EXCLUDED.currency, state = EXCLUDED.state;
		IF v_before IS DISTINCT FROM v_held ->> 'state' THEN
			v_changes := v_changes || jsonb_build_object('kind', 'dispute', 'state', v_held ->> 'state', 'reference',
				v_held ->> 'dispute_ref', 'amount', (v_held ->> 'amount')::bigint, 'currency', v_held ->> 'currency');
		END IF;
	END LOOP;
	v_refund := NULL;
	-- A provider refuses a refund while a dispute is open, and a dispute that is won leaves the money for it.
	IF NOT EXISTS (SELECT 1 FROM payments.disputes WHERE charge_id = p_charge AND state = 'opened') THEN
		LOOP
			v_over := (SELECT sum(part) > v_charge.amount FROM payments.parts_back(v_charge)) IS TRUE;
			-- No request takes an hour, so after one the lookup of this claim would have found what it made.
			SELECT * INTO v_refund FROM payments.refunds
			 WHERE charge_id = p_charge AND state = 'waiting' AND refund_ref IS NULL
			   AND (NOT unanswered OR last_sent_at <= v_claimed - interval '1 hour')
			 ORDER BY CASE WHEN v_over THEN created_at END DESC, created_at, id LIMIT 1;
			EXIT WHEN NOT FOUND OR NOT v_over;
			UPDATE payments.refunds
			   SET state = 'failed', unanswered = false, attention = NULL,
			       last_error = 'less is left of the payment: money went back at the provider or by a dispute'
			 WHERE id = v_refund.id RETURNING * INTO v_refund;
			v_changes := v_changes || payments.refund_change(v_refund);
		END LOOP;
	END IF;
	IF v_refund.id IS NOT NULL THEN
		UPDATE payments.refunds SET unanswered = true, last_sent_at = now() WHERE id = v_refund.id
		RETURNING * INTO v_refund;
	END IF;
	RETURN jsonb_build_object('changes', v_changes, 'returned', payments.returned_of(v_charge),
	                          'send', CASE WHEN v_refund.id IS NOT NULL THEN to_jsonb(v_refund) END);
END
$$;

-- Ends a claim. p_undone is a refund whose last request surely did nothing; p_why is why something is still wanted of the
-- provider, NULL when it answered everything. The refunds that need the operator from now on.
CREATE OR REPLACE FUNCTION payments.returns_wait(
	p_charge text, p_tries integer, p_undone text, p_why text, p_too_long interval
) RETURNS SETOF text LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_wanted boolean;
BEGIN
	PERFORM 1 FROM payments.charges WHERE id = p_charge FOR UPDATE;
	PERFORM 1 FROM payments.charge_returns WHERE charge_id = p_charge AND tries = p_tries FOR UPDATE;
	IF NOT FOUND THEN
		RETURN;
	END IF;
	UPDATE payments.refunds
	   SET unanswered = unanswered AND id IS DISTINCT FROM p_undone, last_error = coalesce(p_why, last_error)
	 WHERE charge_id = p_charge AND state = 'waiting';
	v_wanted := FOUND OR p_why IS NOT NULL;
	UPDATE payments.charge_returns
	   SET leased_until = '-infinity',
	       next_at = CASE WHEN next_at < leased_until THEN next_at
	                      WHEN NOT v_wanted THEN 'infinity'
	                      ELSE now() + least(greatest((now() - due_since) / 2, interval '15 seconds'), interval '1 hour') END
	 WHERE charge_id = p_charge;
	RETURN QUERY UPDATE payments.refunds SET attention = 'too_long'
	 WHERE charge_id = p_charge AND state = 'waiting' AND attention IS NULL AND created_at <= now() - p_too_long
	RETURNING id;
END
$$;

-- Ends a refund that is not made: the change with "returned" now, NULL when it is not as it was before the provider was
-- asked, by p_refund_ref and p_last_sent_at. The worker (without p_operator) ends one the provider refused; the operator
-- any for which no request can be on its way.
CREATE OR REPLACE FUNCTION payments.end_refund(
	p_id text, p_operator text, p_why text, p_refund_ref text, p_last_sent_at text
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge payments.charges;
	v_refund payments.refunds;
BEGIN
	SELECT * INTO v_charge FROM payments.charges
	 WHERE id = (SELECT charge_id FROM payments.refunds WHERE id = p_id) FOR UPDATE;
	UPDATE payments.refunds
	   SET state = 'failed', unanswered = false, attention = NULL, last_error = p_why, ended_by = p_operator
	 WHERE id = p_id AND state = 'waiting'
	   AND refund_ref IS NOT DISTINCT FROM p_refund_ref
	   AND last_sent_at IS NOT DISTINCT FROM p_last_sent_at::timestamptz
	   AND (p_operator IS NULL OR NOT unanswered OR last_sent_at <= now() - interval '1 hour')
	RETURNING * INTO v_refund;
	IF NOT FOUND THEN
		RETURN NULL;
	END IF;
	RETURN jsonb_build_object('charge', to_jsonb(v_charge), 'taken', jsonb_build_object(
		'changes', jsonb_build_array(payments.refund_change(v_refund)), 'returned', payments.returned_of(v_charge)));
END
$$;

-- A webhook told of a refund or a dispute of a payment. True when that is done with: a paid charge has it and is looked
-- up. p_given_back is the amount of a refund that is made: when that is the whole of a payment beside its charge's end,
-- which no charge takes, that payment is done with too.
CREATE OR REPLACE FUNCTION payments.take_told_return(
	p_provider text, p_account text, p_mode text, p_payment_ref text, p_given_back bigint, p_currency text
) RETURNS boolean LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge payments.charges;
BEGIN
	SELECT * INTO v_charge FROM payments.charges
	 WHERE (provider, account, mode, payment_ref) = (p_provider, p_account, p_mode, p_payment_ref) FOR UPDATE;
	IF FOUND THEN
		IF NOT payments.was_paid(v_charge) THEN
			RETURN false;
		END IF;
		PERFORM payments.returns_due(v_charge.id);
		RETURN true;
	END IF;
	PERFORM 1 FROM payments.webhook_facts f JOIN payments.charges c ON c.id = f.fact #>> '{charge,charge_id}'
	 WHERE f.done_at IS NULL AND f.fact #>> '{charge,state}' = 'succeeded' AND f.fact #>> '{charge,payment_ref}' = p_payment_ref
	   AND c.state NOT IN ('waiting', 'needs_customer') ORDER BY c.id FOR UPDATE OF c;
	IF NOT FOUND THEN
		RETURN false;
	END IF;
	UPDATE payments.webhook_facts f SET done_at = now(), waits_for = NULL
	 WHERE f.done_at IS NULL AND f.fact #>> '{charge,state}' = 'succeeded' AND f.fact #>> '{charge,payment_ref}' = p_payment_ref
	   AND (f.provider, f.account, f.mode) = (p_provider, p_account, p_mode)
	   AND (f.fact #>> '{charge,amount}')::bigint = p_given_back AND f.fact #>> '{charge,currency}' = p_currency;
	RETURN FOUND;
END
$$;

-- The operator wants a charge looked at now: an open one is looked up, a paid one is asked about its refunds and disputes.
CREATE OR REPLACE FUNCTION payments.look_at_charge(p_id text) RETURNS boolean LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge payments.charges;
BEGIN
	SELECT * INTO v_charge FROM payments.charges WHERE id = p_id FOR UPDATE;
	IF v_charge.state IN ('waiting', 'needs_customer') THEN
		UPDATE payments.charges SET next_at = least(next_at, now()) WHERE id = p_id;
		RETURN true;
	END IF;
	IF NOT FOUND OR NOT payments.was_paid(v_charge) THEN
		RETURN false;
	END IF;
	PERFORM payments.returns_due(p_id);
	RETURN true;
END
$$;

-- The operator takes the word of a webhook that a charge was paid as it asked for, with its mark, because no lookup is
-- answered: "ended". "changed": it is not as p_seen says, or no webhook told so.
CREATE OR REPLACE FUNCTION payments.end_by_word(p_id text, p_seen text, p_operator text, p_why text) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge payments.charges;
	v_told   text;
BEGIN
	SELECT * INTO v_charge FROM payments.charges
	 WHERE id = p_id AND state IN ('waiting', 'needs_customer') FOR UPDATE;
	IF NOT FOUND OR payments.charge_seen(v_charge) <> p_seen THEN
		RETURN jsonb_build_object('changed', true);
	END IF;
	SELECT f.fact #>> '{charge,payment_ref}' INTO v_told FROM payments.webhook_facts f
	 WHERE f.done_at IS NULL AND f.fact #>> '{charge,state}' = 'succeeded' AND f.fact #>> '{charge,charge_id}' = p_id
	   AND (f.provider, f.account, f.mode) = (v_charge.provider, v_charge.account, v_charge.mode)
	   AND (f.fact #>> '{charge,amount}')::bigint = v_charge.amount AND f.fact #>> '{charge,currency}' = v_charge.currency
	 ORDER BY (f.fact #>> '{charge,payment_ref}' = v_charge.payment_ref) IS TRUE DESC, 1 LIMIT 1;
	IF v_told IS NULL THEN
		RETURN jsonb_build_object('changed', true);
	END IF;
	PERFORM payments.end_open_charge(p_id, 'succeeded', v_told, false, p_why);
	UPDATE payments.charges SET ended_by = p_operator WHERE id = p_id RETURNING * INTO v_charge;
	RETURN jsonb_build_object('ended', to_jsonb(v_charge));
END
$$;
"#;

pub(crate) fn with_tables(ddl: Ddl) -> Ddl {
    ddl.sql(TABLES_DDL)
        .sql(FUNCTIONS_DDL)
        .index(
            "payments.refunds_waiting_idx",
            "CREATE INDEX refunds_waiting_idx ON payments.refunds (created_at) WHERE state = 'waiting'",
        )
        .index(
            "payments.charge_returns_next_idx",
            "CREATE INDEX charge_returns_next_idx ON payments.charge_returns (next_at)",
        )
}
