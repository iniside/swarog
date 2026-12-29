//! The tables of saved payment methods and the functions that write them.
//!
//! - `customers`: the one record a person has at a provider per account. `customer_ref` is its reference there, given up
//!   only when the provider holds it no more (`payments.customer_gone`). While it is unknown, `founding_saving` names the saving whose start makes the record: only
//!   that start is sent without a reference, and it is sent again until it is answered, before any other of the person.
//! - `savings`: a page opened to save a method. `unanswered` counts the requests to open it that may have worked for
//!   all we know; one that surely did nothing is taken off. An `ended` one without a `saving_ref` that still has some may
//!   have left a customer at the provider, which is looked for there (`removals`). `email` is kept only until the page is open.
//!   `asks_left` counts how often one that is too old, or was given up, is still asked about; a webhook sets it anew.
//! - `methods`: what was saved. Brand, digits and expiry are emptied with the account; the references stay. One in
//!   `removing` is out of use and waits to be removed at the provider (`methods_schema`).
//! - `consents`: the text a person agreed to, word for word, with its version, language and time. After the end of the
//!   account it names neither the person nor the saving.
//!
//! States are words without a closed list here, as a constraint of a table that is there cannot be widened:
//! a saving is `starting`, `open`, `saved`, `declined`, `ended` or `not_known` (nobody could tell in time), a method
//! `active`, `expired`, `removing` or `removed`, a customer `kept`, `removing` or `removed`.
//!
//! A saving is deleted 90 days after its end (`savings::EMPTY_SQL`), or with its customer.
//!
//! Every writer but `due_savings` and that deletion, which skip what is locked, takes the person's lock (`payments.lock_user`) first and
//! the provider's secrets next. An event is logged only after the person's lock is held.

use lifecycle::Ddl;

/// Whether the saving `s` may have left a customer at the provider that nobody here knows. An answer that came after the
/// end of the saving made its customer known.
macro_rules! may_have_lost_a_customer {
    () => {
        "s.state = 'ended' AND s.saving_ref IS NULL AND s.unanswered > 0 \
         AND NOT EXISTS (SELECT 1 FROM payments.customers f \
                          WHERE f.id = s.customer_id AND f.founding_saving = s.id AND f.customer_ref IS NOT NULL)"
    };
}
pub(crate) use may_have_lost_a_customer;

const TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS payments.customers (
	id              text        CONSTRAINT customers_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	user_id         text        NOT NULL,
	provider        text        NOT NULL,
	account         text        NOT NULL,
	mode            text        NOT NULL,
	customer_ref    text,
	founding_saving text,
	state           text        NOT NULL DEFAULT 'kept',
	state_since     timestamptz NOT NULL DEFAULT now(),
	created_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT customers_person_key UNIQUE (user_id, provider, account, mode)
);

CREATE TABLE IF NOT EXISTS payments.savings (
	id           text        CONSTRAINT savings_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	user_id      text        NOT NULL,
	customer_id  text        NOT NULL,
	provider     text        NOT NULL,
	account      text        NOT NULL,
	mode         text        NOT NULL,
	email        text,
	return_url   text        NOT NULL,
	language     text        NOT NULL,
	state        text        NOT NULL DEFAULT 'starting',
	saving_ref   text,
	method_id    text,
	unanswered   integer     NOT NULL DEFAULT 1,
	next_ask_at  timestamptz NOT NULL DEFAULT now() + interval '1 minute',
	asks_left    integer     NOT NULL DEFAULT 5,
	last_error   text,
	created_at   timestamptz NOT NULL DEFAULT now(),
	settled_at   timestamptz,
	CONSTRAINT savings_ref_key UNIQUE (provider, account, mode, saving_ref)
);

CREATE TABLE IF NOT EXISTS payments.methods (
	id           text        CONSTRAINT methods_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	user_id      text        NOT NULL,
	customer_id  text        NOT NULL,
	saving_id    text        NOT NULL,
	provider     text        NOT NULL,
	account      text        NOT NULL,
	mode         text        NOT NULL,
	customer_ref text        NOT NULL,
	method_ref   text        NOT NULL,
	brand        text,
	last_four    text,
	expiry_month smallint,
	expiry_year  smallint,
	state        text        NOT NULL,
	state_since  timestamptz NOT NULL DEFAULT now(),
	created_at   timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT methods_ref_key UNIQUE (provider, account, mode, method_ref)
);

CREATE TABLE IF NOT EXISTS payments.consents (
	id        text        CONSTRAINT consents_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	user_id   text,
	saving_id text,
	purpose   text        NOT NULL,
	version   text        NOT NULL,
	language  text        NOT NULL,
	content   text        NOT NULL,
	agreed_at timestamptz NOT NULL DEFAULT now()
);
"#;

const FUNCTIONS_DDL: &str = r#"
-- What the start of a saving is sent with, the same every time.
CREATE OR REPLACE FUNCTION payments.saving_request(p_saving text) RETURNS jsonb
LANGUAGE sql STABLE AS $$
	SELECT jsonb_build_object(
	         'id', s.id, 'provider', s.provider, 'account', jsonb_build_object('id', s.account, 'mode', s.mode),
	         'email', s.email, 'return_url', s.return_url, 'language', s.language, 'saving_ref', s.saving_ref,
	         'customer_ref', CASE WHEN c.founding_saving IS DISTINCT FROM s.id THEN c.customer_ref END)
	  FROM payments.savings s JOIN payments.customers c ON c.id = s.customer_id
	 WHERE s.id = p_saving
$$;

-- Records a saving that is about to be sent. The answer has the saving in "saving", and in "founder" the one that has
-- to be sent again first; or in "refused" why there is none. The saving's id goes between the two parts of the return
-- address.
CREATE OR REPLACE FUNCTION payments.begin_saving(
	p_user text, p_provider text, p_account text, p_mode text, p_version bigint, p_email text, p_return_head text,
	p_return_tail text, p_language text, p_consent_version text, p_consent text, p_max_methods bigint,
	p_max_an_hour bigint, p_repeat interval
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_saving   text := gen_random_uuid()::text;
	v_customer payments.customers;
	v_founder  text;
BEGIN
	PERFORM payments.lock_user(p_user);
	IF EXISTS (SELECT 1 FROM payments.purged_users WHERE user_id = p_user) THEN
		RETURN jsonb_build_object('refused', 'purged');
	END IF;
	IF (SELECT count(*) FROM payments.savings WHERE user_id = p_user AND created_at > now() - interval '1 hour')
	   >= p_max_an_hour THEN
		RETURN jsonb_build_object('refused', 'too_many_savings');
	END IF;
	IF (SELECT count(*) FROM payments.methods WHERE user_id = p_user AND state = 'active')
	 + (SELECT count(*) FROM payments.savings WHERE user_id = p_user AND state IN ('starting', 'open'))
	   >= p_max_methods THEN
		RETURN jsonb_build_object('refused', 'too_many_methods');
	END IF;
	PERFORM 1 FROM payments.secrets WHERE provider = p_provider AND version = p_version FOR SHARE;
	IF NOT FOUND THEN
		RETURN jsonb_build_object('refused', 'secrets_changed');
	END IF;
	INSERT INTO payments.customers (user_id, provider, account, mode)
	VALUES (p_user, p_provider, p_account, p_mode)
	ON CONFLICT ON CONSTRAINT customers_person_key DO NOTHING;
	SELECT * INTO v_customer FROM payments.customers
	 WHERE (user_id, provider, account, mode) = (p_user, p_provider, p_account, p_mode);
	IF v_customer.customer_ref IS NULL THEN
		UPDATE payments.savings SET unanswered = unanswered + 1
		 WHERE id = v_customer.founding_saving AND state = 'starting' AND created_at > now() - p_repeat
		RETURNING id INTO v_founder;
		IF v_founder IS NULL THEN
			UPDATE payments.customers SET founding_saving = v_saving WHERE id = v_customer.id;
		END IF;
	END IF;
	INSERT INTO payments.savings (id, user_id, customer_id, provider, account, mode, email, return_url, language)
	VALUES (v_saving, p_user, v_customer.id, p_provider, p_account, p_mode, p_email,
	        p_return_head || v_saving || p_return_tail, p_language);
	INSERT INTO payments.consents (user_id, saving_id, purpose, version, language, content)
	VALUES (p_user, v_saving, 'save_method', p_consent_version, p_language, p_consent);
	RETURN jsonb_build_object('saving', payments.saving_request(v_saving), 'founder', payments.saving_request(v_founder));
END
$$;

-- The provider opened the page. False when this is not the page of the saving, which nobody may be sent to then.
CREATE OR REPLACE FUNCTION payments.saving_opened(p_saving text, p_ref text, p_customer_ref text) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM payments.lock_user(user_id) FROM payments.savings WHERE id = p_saving;
	UPDATE payments.customers c SET customer_ref = p_customer_ref
	  FROM payments.savings s
	 WHERE s.id = p_saving AND c.id = s.customer_id AND c.founding_saving = s.id AND c.customer_ref IS NULL;
	UPDATE payments.savings s SET state = 'open', saving_ref = p_ref, email = NULL, last_error = NULL
	  FROM payments.customers c
	 WHERE s.id = p_saving AND s.state = 'starting' AND c.id = s.customer_id AND c.customer_ref = p_customer_ref;
	RETURN EXISTS (SELECT 1 FROM payments.savings WHERE id = p_saving AND saving_ref = p_ref);
END
$$;

-- A request to open the page brought none. One that surely did nothing ends the saving, unless another one is still
-- without an answer.
CREATE OR REPLACE FUNCTION payments.saving_not_opened(p_saving text, p_surely boolean, p_why text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	UPDATE payments.savings
	   SET unanswered = unanswered - p_surely::int,
	       state      = CASE WHEN p_surely AND unanswered <= 1 THEN 'ended' ELSE state END,
	       email      = CASE WHEN p_surely AND unanswered <= 1 THEN NULL ELSE email END,
	       settled_at = CASE WHEN p_surely AND unanswered <= 1 THEN now() END,
	       last_error = p_why
	 WHERE id = p_saving AND state = 'starting'
$$;

-- A request to open the page was answered with a failure that a repeat only brings again, so the saving ends and the next
-- one makes a customer of its own. `unanswered` stays: this start may have made one.
CREATE OR REPLACE FUNCTION payments.saving_stuck(p_saving text, p_why text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	UPDATE payments.savings
	   SET state = 'ended', email = NULL, settled_at = now(), next_ask_at = 'infinity', last_error = p_why
	 WHERE id = p_saving AND state = 'starting'
$$;

-- Gives the savings to ask the provider about now, as saving_request does. A start without an answer ends after
-- p_repeat. An open page older than p_ask is given up only once its asks_left are used, so also after a long time in
-- which nobody could ask. One that was given up is asked about again when a webhook sets them anew.
CREATE OR REPLACE FUNCTION payments.due_savings(p_providers text[], p_limit bigint, p_repeat interval, p_ask interval)
RETURNS SETOF jsonb LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	UPDATE payments.savings
	   SET state = CASE state WHEN 'starting' THEN 'ended' ELSE 'not_known' END, email = NULL, settled_at = now(),
	       next_ask_at = 'infinity'
	 WHERE id IN (
		SELECT id FROM payments.savings
		 WHERE state IN ('starting', 'open')
		   AND CASE state WHEN 'starting' THEN created_at <= now() - p_repeat
		                  ELSE created_at <= now() - p_ask AND asks_left <= 0 AND next_ask_at <= now() END
		 LIMIT p_limit FOR UPDATE SKIP LOCKED);
	RETURN QUERY
		WITH due AS (
			SELECT s.id FROM payments.savings s
			 WHERE s.state IN ('starting', 'open', 'not_known') AND s.next_ask_at <= now() AND s.provider = ANY (p_providers)
			   AND s.asks_left > 0
			   AND (s.state <> 'starting' OR s.created_at > now() - p_repeat AND EXISTS (
			        SELECT 1 FROM payments.customers c
			         WHERE c.id = s.customer_id AND (c.founding_saving = s.id OR c.customer_ref IS NOT NULL)))
			 ORDER BY s.next_ask_at LIMIT p_limit FOR UPDATE SKIP LOCKED
		), claimed AS (
			UPDATE payments.savings s
			   SET unanswered  = s.unanswered + (s.state = 'starting')::int,
			       asks_left   = s.asks_left - (s.created_at <= now() - p_ask)::int,
			       next_ask_at = CASE
			           WHEN s.state = 'not_known' AND s.asks_left = 1 THEN 'infinity'::timestamptz
			           WHEN s.created_at <= now() - p_ask THEN now() + interval '1 minute' * power(4, 5 - s.asks_left)
			           ELSE now() + least(greatest((now() - s.created_at) / 2, interval '1 minute'), interval '1 hour') END
			  FROM due WHERE s.id = due.id RETURNING s.id
		)
		SELECT payments.saving_request(id) FROM claimed;
END
$$;

-- The end of a saving by the provider's answer, once however often it is told. "settled" is the state now; "saved" is
-- there only for the call that brought a method into use. What is saved for a deleted account is never used and
-- waits to be removed.
CREATE OR REPLACE FUNCTION payments.settle_saving(
	p_provider text, p_account text, p_mode text, p_version bigint, p_ref text, p_state text, p_method_ref text,
	p_customer_ref text, p_brand text, p_last_four text, p_expiry_month smallint, p_expiry_year smallint
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_saving payments.savings;
	v_purged boolean;
	v_method text;
BEGIN
	PERFORM payments.lock_user(user_id) FROM payments.savings
	 WHERE (provider, account, mode, saving_ref) = (p_provider, p_account, p_mode, p_ref);
	IF NOT FOUND THEN
		RETURN jsonb_build_object('refused', 'unknown');
	END IF;
	-- A method that waits to be removed is open under the account.
	PERFORM 1 FROM payments.secrets WHERE provider = p_provider AND version = p_version FOR SHARE;
	IF NOT FOUND THEN
		RETURN jsonb_build_object('refused', 'secrets_changed');
	END IF;
	SELECT * INTO v_saving FROM payments.savings
	 WHERE (provider, account, mode, saving_ref) = (p_provider, p_account, p_mode, p_ref) FOR UPDATE;
	IF v_saving.state NOT IN ('open', 'not_known') THEN
		RETURN jsonb_build_object('settled', v_saving.state);
	END IF;
	IF p_state = 'saved' THEN
		IF NOT EXISTS (SELECT 1 FROM payments.customers
		                WHERE id = v_saving.customer_id AND customer_ref = p_customer_ref) THEN
			RETURN jsonb_build_object('refused', 'other_customer');
		END IF;
		v_purged := EXISTS (SELECT 1 FROM payments.purged_users WHERE user_id = v_saving.user_id);
		INSERT INTO payments.methods (user_id, customer_id, saving_id, provider, account, mode, customer_ref, method_ref,
		                              brand, last_four, expiry_month, expiry_year, state)
		SELECT v_saving.user_id, v_saving.customer_id, v_saving.id, p_provider, p_account, p_mode, p_customer_ref,
		       p_method_ref, CASE WHEN NOT v_purged THEN p_brand END, CASE WHEN NOT v_purged THEN p_last_four END,
		       CASE WHEN NOT v_purged THEN p_expiry_month END, CASE WHEN NOT v_purged THEN p_expiry_year END,
		       CASE WHEN v_purged THEN 'removing' ELSE 'active' END
		RETURNING id INTO v_method;
	END IF;
	UPDATE payments.savings SET state = p_state, method_id = v_method, settled_at = now(), last_error = NULL
	 WHERE id = v_saving.id;
	RETURN jsonb_build_object('settled', p_state, 'saved', CASE WHEN p_state = 'saved' AND NOT v_purged THEN
		jsonb_build_object('method_id', v_method, 'user_id', v_saving.user_id) END);
END
$$;
"#;

pub(crate) fn with_tables(ddl: Ddl) -> Ddl {
    ddl.sql(TABLES_DDL)
        .sql(FUNCTIONS_DDL)
        .index(
            "payments.savings_person_idx",
            "CREATE INDEX savings_person_idx ON payments.savings (user_id, created_at)",
        )
        .index(
            "payments.savings_due_idx",
            "CREATE INDEX savings_due_idx ON payments.savings (next_ask_at) \
             WHERE state IN ('starting', 'open', 'not_known')",
        )
        .index(
            "payments.methods_person_idx",
            "CREATE INDEX methods_person_idx ON payments.methods (user_id)",
        )
        .index(
            "payments.methods_removing_idx",
            "CREATE INDEX methods_removing_idx ON payments.methods (provider) WHERE state = 'removing'",
        )
        .index(
            "payments.consents_person_idx",
            "CREATE INDEX consents_person_idx ON payments.consents (user_id)",
        )
}
