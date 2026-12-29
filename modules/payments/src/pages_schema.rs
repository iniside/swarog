//! The table of the payment pages and the functions that write it.
//!
//! - `state`: `opening` (written down before the provider is asked; nobody has its address), `open`, or an end: `paid`, `closed`,
//!   `expired`, `not_opened`, `settled` (paid with money that makes no charge, which the operator gave back). Every end but
//!   `paid` and `settled` can still become `paid`: the money counts, not the wish.
//! - The id is the mark on the payment and the key at the provider from the first request on, and becomes the id of the
//!   charge. A page is `paid` in the transaction that writes its charge ([`paid_page`](self)), and never without one.
//! - `expires_at` is fixed when the row is written, so every repeat sends the same request.
//! - `email` and `return_url` are there while the page is `opening`, `url` while it is `open`.
//! - `next_ask_at` is when the provider is asked again, `infinity` when nothing is to be asked; a webhook sets it to now. Webhooks
//!   alone are not enough, as an older process does not know that they are ours and drops them. `tries` counts the claims.
//! - `attention` has a word when the operator should look: `too_long`, `other_payment` (the provider holds another payment
//!   for the page), `key_taken` (it is paid, and an older process made a charge under its key).
//! - A row stays for good, as its key does.
//!
//! **One key is a page or a charge.** Whoever makes either holds `payments.lock_key` first. An older process does not, which
//! is what `key_taken` is for.
//!
//! The words have no closed list here, as a constraint of a table that is there cannot be widened.
//!
//! Locks are taken in the order key, person, provider's secrets, page, charge.

use lifecycle::Ddl;

const TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS payments.pages (
	id             text        CONSTRAINT pages_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	caller         text        NOT NULL,
	key            text        NOT NULL,
	user_id        text        NOT NULL,
	amount         bigint      NOT NULL CHECK (amount > 0),
	currency       text        NOT NULL,
	title          text        NOT NULL,
	email          text,
	language       text        NOT NULL,
	return_url     text,
	provider       text        NOT NULL,
	account        text        NOT NULL,
	mode           text        NOT NULL,
	state          text        NOT NULL DEFAULT 'opening',
	page_ref       text,
	url            text,
	expires_at     timestamptz NOT NULL,
	close_asked_at timestamptz,
	next_ask_at    timestamptz NOT NULL,
	leased_until   timestamptz NOT NULL DEFAULT '-infinity',
	tries          integer     NOT NULL DEFAULT 0,
	attention      text,
	last_error     text,
	ended_at       timestamptz,
	created_at     timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT pages_key_key UNIQUE (caller, key),
	CONSTRAINT pages_ref_key UNIQUE (provider, account, mode, page_ref)
);
"#;

const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION payments.lock_key(p_caller text, p_key text) RETURNS void LANGUAGE sql VOLATILE AS $$
	SELECT pg_advisory_xact_lock(hashtextextended('payments.key/' || p_caller || ' ' || p_key, 0))
$$;

CREATE OR REPLACE FUNCTION payments.page_json(p payments.pages) RETURNS jsonb LANGUAGE sql STABLE AS $$
	SELECT to_jsonb(p) || jsonb_build_object('expires_secs', extract(epoch FROM p.expires_at)::bigint)
$$;

-- As payments.make_charge_once, for a key that names no page.
CREATE OR REPLACE FUNCTION payments.make_charge_beside_pages(
	p_caller text, p_key text, p_user text, p_method text, p_amount bigint, p_currency text, p_statement text,
	p_version bigint
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM payments.lock_key(p_caller, p_key);
	IF EXISTS (SELECT 1 FROM payments.pages WHERE caller = p_caller AND key = p_key) THEN
		RETURN jsonb_build_object('refused', 'other_contents');
	END IF;
	RETURN payments.make_charge_once(p_caller, p_key, p_user, p_method, p_amount, p_currency, p_statement, p_version);
END
$$;

-- Writes a page down, once per key: "page" has it, made now or before. Without p_provider nothing is made, and "none" says
-- that the key is free. "refused" has the reason for no page.
CREATE OR REPLACE FUNCTION payments.begin_page(
	p_caller text, p_key text, p_user text, p_amount bigint, p_currency text, p_title text, p_email text,
	p_language text, p_return_url text, p_provider text, p_account text, p_mode text, p_version bigint, p_open interval
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_page payments.pages;
BEGIN
	PERFORM payments.lock_key(p_caller, p_key);
	SELECT * INTO v_page FROM payments.pages WHERE caller = p_caller AND key = p_key;
	IF FOUND THEN
		RETURN CASE WHEN (v_page.user_id, v_page.amount, v_page.currency) = (p_user, p_amount, p_currency)
		            THEN jsonb_build_object('page', payments.page_json(v_page))
		            ELSE jsonb_build_object('refused', 'other_contents') END;
	END IF;
	IF EXISTS (SELECT 1 FROM payments.charges WHERE caller = p_caller AND key = p_key) THEN
		RETURN jsonb_build_object('refused', 'other_contents');
	END IF;
	PERFORM payments.lock_user(p_user);
	IF EXISTS (SELECT 1 FROM payments.purged_users WHERE user_id = p_user) THEN
		RETURN jsonb_build_object('refused', 'account_deleted');
	END IF;
	IF p_provider IS NULL THEN
		RETURN jsonb_build_object('none', true);
	END IF;
	PERFORM 1 FROM payments.secrets WHERE provider = p_provider AND version = p_version FOR SHARE;
	IF NOT FOUND THEN
		RETURN jsonb_build_object('refused', 'secrets_changed');
	END IF;
	INSERT INTO payments.pages (caller, key, user_id, amount, currency, title, email, language, return_url, provider,
	                            account, mode, expires_at, next_ask_at)
	VALUES (p_caller, p_key, p_user, p_amount, p_currency, p_title, p_email, p_language, p_return_url, p_provider,
	        p_account, p_mode, now() + p_open, now() + p_open)
	RETURNING * INTO v_page;
	RETURN jsonb_build_object('page', payments.page_json(v_page));
END
$$;

-- The provider opened the page. One that was ended meanwhile is closed there next: nobody got its address.
CREATE OR REPLACE FUNCTION payments.page_opened(p_id text, p_ref text, p_url text) RETURNS jsonb
LANGUAGE sql VOLATILE AS $$
	UPDATE payments.pages p
	   SET state          = CASE WHEN state = 'opening' THEN 'open' ELSE state END,
	       url            = CASE WHEN state = 'opening' THEN p_url ELSE url END,
	       close_asked_at = CASE WHEN state = 'opening' OR page_ref IS NOT NULL THEN close_asked_at
	                             ELSE coalesce(close_asked_at, now()) END,
	       next_ask_at    = CASE WHEN state = 'opening' THEN now() + interval '1 minute'
	                             WHEN page_ref IS NULL THEN now() ELSE next_ask_at END,
	       page_ref       = coalesce(page_ref, p_ref),
	       email          = NULL,
	       return_url     = NULL,
	       last_error     = NULL
	 WHERE id = p_id RETURNING payments.page_json(p)
$$;

-- No page was opened: for good (p_ended), or for all we know, and then the same request is sent again under its key.
CREATE OR REPLACE FUNCTION payments.page_not_opened(p_id text, p_ended boolean, p_why text) RETURNS jsonb
LANGUAGE sql VOLATILE AS $$
	UPDATE payments.pages p
	   SET state       = CASE WHEN p_ended THEN 'not_opened' ELSE state END,
	       email       = CASE WHEN NOT p_ended THEN email END,
	       return_url  = CASE WHEN NOT p_ended THEN return_url END,
	       next_ask_at = CASE WHEN p_ended THEN 'infinity' ELSE next_ask_at END,
	       ended_at    = CASE WHEN p_ended THEN now() END,
	       last_error  = p_why
	 WHERE id = p_id AND state = 'opening' RETURNING payments.page_json(p)
$$;

-- Wants a page closed: one without an address given out ends at once, for an open one the provider has to be asked.
CREATE OR REPLACE FUNCTION payments.close_pages(p_ids text[]) RETURNS SETOF payments.pages
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	-- Before the update, which would not see that one was opened meanwhile.
	PERFORM 1 FROM payments.pages WHERE id = ANY(p_ids) ORDER BY id FOR UPDATE;
	UPDATE payments.pages
	   SET close_asked_at = coalesce(close_asked_at, now()),
	       next_ask_at    = CASE WHEN state = 'open' THEN least(next_ask_at, now()) ELSE 'infinity' END,
	       ended_at       = CASE WHEN state = 'opening' THEN now() END,
	       state          = CASE WHEN state = 'opening' THEN 'closed' ELSE state END,
	       email          = NULL,
	       return_url     = NULL
	 WHERE id = ANY(p_ids) AND state IN ('opening', 'open');
	RETURN QUERY SELECT * FROM payments.pages WHERE id = ANY(p_ids);
END
$$;

-- A deleted account: its pages are closed. One that is paid all the same becomes a charge.
CREATE OR REPLACE FUNCTION payments.forget_pages(p_user text) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM payments.purge_user(p_user);
	PERFORM payments.close_pages(ARRAY(
		SELECT id FROM payments.pages WHERE user_id = p_user AND state IN ('opening', 'open')));
END
$$;

-- Claims the pages of the providers p_providers that are due, p_limit at most. One nobody could open in its time ends here.
CREATE OR REPLACE FUNCTION payments.due_pages(p_providers text[], p_limit bigint, p_lease interval) RETURNS SETOF jsonb
LANGUAGE sql VOLATILE AS $$
	UPDATE payments.pages SET state = 'not_opened', email = NULL, return_url = NULL, next_ask_at = 'infinity', ended_at = now()
	 WHERE state = 'opening' AND next_ask_at <= now();
	WITH due AS (
		SELECT id FROM payments.pages
		 WHERE next_ask_at <= now() AND leased_until <= now() AND page_ref IS NOT NULL AND provider = ANY(p_providers)
		 ORDER BY next_ask_at LIMIT p_limit FOR UPDATE SKIP LOCKED
	)
	UPDATE payments.pages p
	   SET tries = p.tries + 1, leased_until = now() + p_lease, next_ask_at = now() + p_lease
	  FROM due WHERE p.id = due.id RETURNING payments.page_json(p)
$$;

-- Ends a claim of a page that has not ended. The answer is its attention when it has one from now on, else NULL.
CREATE OR REPLACE FUNCTION payments.page_waits_on(
	p_id text, p_tries integer, p_attention text, p_why text, p_too_long interval
) RETURNS text LANGUAGE sql VOLATILE AS $$
	UPDATE payments.pages p
	   SET attention    = said.attention,
	       last_error   = p_why,
	       leased_until = '-infinity',
	       next_ask_at  = CASE WHEN p.next_ask_at < p.leased_until THEN p.next_ask_at
	                           ELSE now() + least(greatest((now() - coalesce(p.close_asked_at, p.created_at)) / 2,
	                                                       interval '1 minute'),
	                                              CASE WHEN said.attention IS NULL THEN interval '1 hour'
	                                                   ELSE interval '6 hours' END) END
	  FROM (SELECT attention AS before,
	               coalesce(p_attention, attention,
	                        CASE WHEN expires_at <= now() - p_too_long THEN 'too_long' END) AS attention
	          FROM payments.pages WHERE id = p_id) said
	 WHERE p.id = p_id AND p.tries = p_tries AND p.state <> 'paid'
	RETURNING CASE WHEN said.before IS DISTINCT FROM p.attention THEN p.attention END
$$;

-- The provider says that the page can never be paid.
CREATE OR REPLACE FUNCTION payments.page_ended(p_id text) RETURNS jsonb LANGUAGE sql VOLATILE AS $$
	UPDATE payments.pages p
	   SET state        = CASE WHEN state <> 'open' THEN state
	                           WHEN close_asked_at IS NOT NULL THEN 'closed' ELSE 'expired' END,
	       ended_at     = coalesce(ended_at, now()),
	       url          = NULL,
	       attention    = NULL,
	       last_error   = NULL,
	       leased_until = '-infinity',
	       next_ask_at  = 'infinity'
	 WHERE id = p_id AND state <> 'paid' RETURNING payments.page_json(p)
$$;

-- The page was paid with what it asked for: "charge" is its charge, made now, whose refunds and disputes are asked for at once, as a
-- webhook may have told of them before. "key_taken": no charge can be made. NULL when the page was paid before.
CREATE OR REPLACE FUNCTION payments.page_paid(p_id text, p_payment_ref text) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_charge payments.charges;
BEGIN
	PERFORM 1 FROM payments.pages WHERE id = p_id AND state <> 'paid' FOR UPDATE;
	IF NOT FOUND THEN
		RETURN NULL;
	END IF;
	INSERT INTO payments.charges (id, caller, key, user_id, method_id, amount, currency, statement, provider, account, mode,
	                              customer_ref, method_ref, payment_ref, state, next_at, ended_at)
	SELECT id, caller, key, user_id, '', amount, currency, '', provider, account, mode, '', '', p_payment_ref, 'succeeded',
	       'infinity', now()
	  FROM payments.pages WHERE id = p_id
	ON CONFLICT DO NOTHING RETURNING * INTO v_charge;
	IF NOT FOUND THEN
		RETURN to_jsonb('key_taken'::text);
	END IF;
	UPDATE payments.pages
	   SET state = 'paid', ended_at = now(), url = NULL, attention = NULL, last_error = NULL, leased_until = '-infinity',
	       next_ask_at = 'infinity'
	 WHERE id = p_id;
	PERFORM payments.returns_due(p_id);
	RETURN jsonb_build_object('charge', to_jsonb(v_charge));
END
$$;

-- The operator gave the money of a page back that could make no charge: nobody asks about it any more. false when the page is
-- none of those now. A claim under way loses its number.
CREATE OR REPLACE FUNCTION payments.settle_page(p_id text, p_by text) RETURNS boolean LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	UPDATE payments.pages
	   SET state = 'settled', ended_at = coalesce(ended_at, now()), url = NULL, attention = NULL,
	       last_error = 'settled by ' || p_by, leased_until = '-infinity', next_ask_at = 'infinity', tries = tries + 1
	 WHERE id = p_id AND state <> 'paid' AND attention IN ('other_payment', 'key_taken');
	RETURN FOUND;
END
$$;

-- As payments.take_told_charge, also for a payment on a page: the provider is asked about the page at once, and a paid
-- payment "waits" until its charge is there.
CREATE OR REPLACE FUNCTION payments.take_told_payment(
	p_provider text, p_account text, p_mode text, p_charge text, p_payment_ref text, p_amount bigint, p_currency text,
	p_paid boolean
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_state text;
BEGIN
	SELECT state INTO v_state FROM payments.pages
	 WHERE id = p_charge AND (provider, account, mode) = (p_provider, p_account, p_mode) AND state <> 'paid' FOR UPDATE;
	IF v_state = 'settled' THEN
		RETURN jsonb_build_object('done', true);
	END IF;
	IF v_state IS NULL THEN
		RETURN payments.take_told_charge(p_provider, p_account, p_mode, p_charge, p_payment_ref, p_amount, p_currency, p_paid);
	END IF;
	UPDATE payments.pages SET next_ask_at = least(next_ask_at, now()) WHERE id = p_charge;
	RETURN CASE WHEN p_paid THEN jsonb_build_object('waits', true) ELSE jsonb_build_object('done', true) END;
END
$$;
"#;

pub(crate) fn with_table(ddl: Ddl) -> Ddl {
    ddl.sql(TABLE_DDL)
        .sql(FUNCTIONS_DDL)
        .index(
            "payments.pages_next_idx",
            "CREATE INDEX pages_next_idx ON payments.pages (next_ask_at) WHERE next_ask_at < 'infinity'",
        )
        .index(
            "payments.pages_user_idx",
            "CREATE INDEX pages_user_idx ON payments.pages (user_id)",
        )
        .index(
            "payments.pages_open_idx",
            "CREATE INDEX pages_open_idx ON payments.pages (created_at) \
              WHERE state IN ('opening', 'open') OR attention IS NOT NULL",
        )
}
