//! Schema `wishes` and the rules every writer of it keeps. A writer takes the user's lock
//! (`wishes.lock_user`) first; one that needs several users takes them sorted by id. The pass that notices
//! (`notice`) has the alerts of any number of users before it: it locks their rows instead and skips those another
//! writer holds, so it never waits for one and the next read of the product finds what it skipped.
//!
//! - `items`: a product a user keeps, by the id `store` gave it and not by its family, which can change.
//!   A list holds at most `wishesapi::MAX_WISHES` rows, which a writer counts under the user's lock. No
//!   writer adds a product whose family is on the list; the families come from `store`, asked before the lock.
//! - `purged_users`: the tombstone of a deleted user, checked under the user's lock before a write, so
//!   nothing is stored for them afterwards, and by the reads. The sweep deletes their rows of the other tables.
//! - `alerts`: a mail a user asked for once. A row never changes but to end: `ended_at` is null while the alert
//!   is open, and `ended_as` says why it ended: `mailed` for one whose mail was requested, `expired` for one past
//!   its time, `currency` for a price alert whose product is sold in another currency. Its `id` is never
//!   used again, so it names the mail. A stopped alert is deleted. A user holds one open alert of a kind per
//!   product and at most `wishesapi::MAX_ALERTS`, counted under the user's lock.
//! - `alert_mails`: an open alert that was met and whose mail is to be sent, at most one row per alert. It goes with
//!   its alert, and `end_alerts` deletes it. While it is there the alert is not noticed again; a sender that finds the
//!   product gone or dear deletes the row (`put_back_unless_met`), and the alert waits on. `next_attempt_at` is when the
//!   row may be claimed, by another once a lease lapsed, and the lease is over when `generation` changed. `attempts` sets
//!   the pause after one that sent nothing, and `last_error` says why; it never holds an address.
//! - `mail_quota`: the mails of the deployment's hour, which starts with its first mail. It belongs to no user.
//! - `watched_products`: a product with an open alert that has no row in `alert_mails`. Whoever wrote `lease` reads it
//!   from `store`; `due_at` is when it may be claimed, by another once a lease lapsed. `claimed_at` is the time just
//!   before the read, `read_at` that of the last read `store` answered, and `buyable_since` that of the first of the
//!   reads in a row that could sell it.
//! - `stop_tokens`: the digest of the token in the stop link of an alert mail, which stops every open alert of
//!   its user until `expires_at`. The token itself is only in the mail.

use lifecycle::Ddl;
use sqlx::PgPool;

const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS wishes;

CREATE TABLE IF NOT EXISTS wishes.items (
	user_id    text        NOT NULL CHECK (octet_length(user_id) BETWEEN 1 AND 128),
	product_id text        NOT NULL CHECK (octet_length(product_id) BETWEEN 1 AND 128),
	added_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
	CONSTRAINT items_pkey PRIMARY KEY (user_id, product_id)
);

CREATE TABLE IF NOT EXISTS wishes.purged_users (
	user_id    text        CONSTRAINT purged_users_pkey PRIMARY KEY,
	created_at timestamptz NOT NULL DEFAULT now(),
	swept_at   timestamptz
);

CREATE TABLE IF NOT EXISTS wishes.alerts (
	id          text        CONSTRAINT alerts_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	user_id     text        NOT NULL CHECK (octet_length(user_id) BETWEEN 1 AND 128),
	product_id  text        NOT NULL CHECK (octet_length(product_id) BETWEEN 1 AND 128),
	kind        text        NOT NULL CHECK (kind IN ('stock', 'price')),
	target      bigint      CHECK (target > 0),
	asked_price bigint      CHECK (asked_price >= 0),
	currency    text,
	asked_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
	ended_at    timestamptz,
	ended_as    text        CHECK (octet_length(ended_as) BETWEEN 1 AND 32),
	CONSTRAINT alerts_price_check CHECK (
		(kind = 'price') = (asked_price IS NOT NULL)
		AND (kind = 'price') = (currency IS NOT NULL)
		AND (kind = 'price' OR target IS NULL)),
	CONSTRAINT alerts_ended_check CHECK ((ended_at IS NULL) = (ended_as IS NULL))
);

CREATE TABLE IF NOT EXISTS wishes.stop_tokens (
	token_digest bytea       CONSTRAINT stop_tokens_pkey PRIMARY KEY CHECK (octet_length(token_digest) = 32),
	user_id      text        NOT NULL CHECK (octet_length(user_id) BETWEEN 1 AND 128),
	created_at   timestamptz NOT NULL DEFAULT now(),
	expires_at   timestamptz NOT NULL
);

CREATE TABLE IF NOT EXISTS wishes.alert_mails (
	alert_id        text        CONSTRAINT alert_mails_pkey PRIMARY KEY REFERENCES wishes.alerts (id) ON DELETE CASCADE,
	noticed_at      timestamptz NOT NULL DEFAULT now(),
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text
);

CREATE TABLE IF NOT EXISTS wishes.mail_quota (
	id                boolean     CONSTRAINT mail_quota_pkey PRIMARY KEY CHECK (id),
	window_started_at timestamptz NOT NULL,
	mails             integer     NOT NULL
);

CREATE TABLE IF NOT EXISTS wishes.watched_products (
	product_id    text        CONSTRAINT watched_products_pkey PRIMARY KEY,
	due_at        timestamptz NOT NULL DEFAULT now(),
	lease         text,
	claimed_at    timestamptz,
	read_at       timestamptz,
	buyable_since timestamptz
);
"#;

const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION wishes.lock_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT pg_advisory_xact_lock(hashtextextended('wishes.user/' || p_user, 0))
$$;

CREATE OR REPLACE FUNCTION wishes.plant_purged_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT wishes.lock_user(p_user);
	INSERT INTO wishes.purged_users (user_id) VALUES (p_user) ON CONFLICT (user_id) DO NOTHING
$$;

-- Adds the product unless one of p_family, its whole family with itself, is there. o_outcome: 'kept' with
-- the wish that stands for the family, 'full' or 'purged'.
CREATE OR REPLACE FUNCTION wishes.add_item(
	p_user text, p_product text, p_family text[], p_cap bigint,
	OUT o_outcome text, OUT o_product text, OUT o_added_at timestamptz)
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM wishes.lock_user(p_user);
	IF EXISTS (SELECT 1 FROM wishes.purged_users WHERE user_id = p_user) THEN
		o_outcome := 'purged';
		RETURN;
	END IF;
	o_outcome := 'kept';
	SELECT product_id, added_at INTO o_product, o_added_at FROM wishes.items
	 WHERE user_id = p_user AND product_id = ANY (p_family)
	 ORDER BY product_id <> p_product, added_at, product_id LIMIT 1;
	IF FOUND THEN
		RETURN;
	END IF;
	IF (SELECT count(*) FROM wishes.items WHERE user_id = p_user) >= p_cap THEN
		o_outcome := 'full';
		RETURN;
	END IF;
	INSERT INTO wishes.items (user_id, product_id) VALUES (p_user, p_product)
	RETURNING product_id, added_at INTO o_product, o_added_at;
END;
$$;

CREATE OR REPLACE FUNCTION wishes.remove_items(p_user text, p_products text[]) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT wishes.lock_user(p_user);
	DELETE FROM wishes.items WHERE user_id = p_user AND product_id = ANY (p_products)
$$;

-- Adds the first of p_products of each family that is not on the list, while there is room. p_known and
-- p_families name the family of each of p_products and of what is on the list; when the list holds others,
-- they are answered in o_unasked and nothing is added.
CREATE OR REPLACE FUNCTION wishes.import_items(
	p_user text, p_products text[], p_known text[], p_families text[], p_cap bigint,
	OUT o_purged boolean, OUT o_unasked text[], OUT o_did_not_fit text[])
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_now  timestamptz;
	v_room bigint;
BEGIN
	PERFORM wishes.lock_user(p_user);
	o_unasked := '{}';
	o_did_not_fit := '{}';
	o_purged := EXISTS (SELECT 1 FROM wishes.purged_users WHERE user_id = p_user);
	IF o_purged THEN
		RETURN;
	END IF;
	o_unasked := ARRAY(SELECT product_id FROM wishes.items
	                    WHERE user_id = p_user AND product_id <> ALL (p_known) ORDER BY product_id);
	IF cardinality(o_unasked) > 0 THEN
		RETURN;
	END IF;
	v_now := clock_timestamp();
	v_room := p_cap - (SELECT count(*) FROM wishes.items WHERE user_id = p_user);
	WITH known AS (
		SELECT * FROM unnest(p_known, p_families) AS k(product_id, family)
	), missing AS (
		SELECT w.product_id, w.place, min(w.place) OVER (PARTITION BY k.family) AS first_place
		  FROM unnest(p_products) WITH ORDINALITY AS w(product_id, place)
		  JOIN known k ON k.product_id = w.product_id
		 WHERE k.family NOT IN (SELECT h.family FROM wishes.items i JOIN known h ON h.product_id = i.product_id
		                         WHERE i.user_id = p_user)
	), ranked AS (
		SELECT product_id, place, first_place, dense_rank() OVER (ORDER BY first_place) AS nth FROM missing
	), added AS (
		INSERT INTO wishes.items (user_id, product_id, added_at)
		SELECT p_user, product_id, v_now - place * interval '1 microsecond' FROM ranked
		 WHERE place = first_place AND nth <= v_room
	)
	SELECT coalesce(array_agg(product_id ORDER BY place), '{}') INTO o_did_not_fit FROM ranked WHERE nth > v_room;
END;
$$;

-- Opens the alert unless the same one is open; an open one with another target or currency gives way to it. p_price and
-- p_currency are null for a stock alert. o_outcome: 'open' with the alert, 'full' or 'purged'.
CREATE OR REPLACE FUNCTION wishes.ask_alert(
	p_user text, p_product text, p_kind text, p_target bigint, p_price bigint, p_currency text, p_cap bigint,
	OUT o_outcome text, OUT o_id text, OUT o_target bigint, OUT o_price bigint, OUT o_currency text,
	OUT o_asked_at timestamptz)
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM wishes.lock_user(p_user);
	IF EXISTS (SELECT 1 FROM wishes.purged_users WHERE user_id = p_user) THEN
		o_outcome := 'purged';
		RETURN;
	END IF;
	SELECT id, target, asked_price, currency, asked_at INTO o_id, o_target, o_price, o_currency, o_asked_at
	  FROM wishes.alerts
	 WHERE user_id = p_user AND product_id = p_product AND kind = p_kind AND ended_at IS NULL;
	IF FOUND THEN
		IF o_target IS NOT DISTINCT FROM p_target AND o_currency IS NOT DISTINCT FROM p_currency THEN
			o_outcome := 'open';
			RETURN;
		END IF;
		DELETE FROM wishes.alerts WHERE id = o_id;
	ELSIF (SELECT count(*) FROM wishes.alerts WHERE user_id = p_user AND ended_at IS NULL) >= p_cap THEN
		o_outcome := 'full';
		RETURN;
	END IF;
	INSERT INTO wishes.alerts (user_id, product_id, kind, target, asked_price, currency)
	VALUES (p_user, p_product, p_kind, p_target, p_price, p_currency)
	RETURNING id, target, asked_price, currency, asked_at INTO o_id, o_target, o_price, o_currency, o_asked_at;
	o_outcome := 'open';
END;
$$;

CREATE OR REPLACE FUNCTION wishes.stop_alert(p_user text, p_id text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT wishes.lock_user(p_user);
	DELETE FROM wishes.alerts WHERE user_id = p_user AND id = p_id AND ended_at IS NULL
$$;

-- Keeps the digest of a token that is mailed in the same transaction, for 365 days. False for a deleted user.
CREATE OR REPLACE FUNCTION wishes.add_stop_token(p_user text, p_digest bytea) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM wishes.lock_user(p_user);
	IF EXISTS (SELECT 1 FROM wishes.purged_users WHERE user_id = p_user) THEN
		RETURN false;
	END IF;
	INSERT INTO wishes.stop_tokens (token_digest, user_id, expires_at)
	VALUES (p_digest, p_user, now() + interval '365 days');
	RETURN true;
END;
$$;

-- Stops every open alert of the token's user. False when the token is unknown or too old or its user deleted.
CREATE OR REPLACE FUNCTION wishes.stop_alerts_by_token(p_digest bytea) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_user text;
BEGIN
	SELECT user_id INTO v_user FROM wishes.stop_tokens WHERE token_digest = p_digest AND expires_at > now();
	IF NOT FOUND THEN
		RETURN false;
	END IF;
	PERFORM wishes.lock_user(v_user);
	IF EXISTS (SELECT 1 FROM wishes.purged_users WHERE user_id = v_user) THEN
		RETURN false;
	END IF;
	DELETE FROM wishes.alerts WHERE user_id = v_user AND ended_at IS NULL;
	RETURN true;
END;
$$;

-- Ends the alerts, whose rows the caller has locked, with their mails.
CREATE OR REPLACE FUNCTION wishes.end_alerts(p_ids text[], p_as text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	UPDATE wishes.alerts SET ended_at = now(), ended_as = p_as WHERE id = ANY (p_ids);
	DELETE FROM wishes.alert_mails WHERE alert_id = ANY (p_ids)
$$;

-- Whether an alert is met by a product that can be bought at p_price.
CREATE OR REPLACE FUNCTION wishes.alert_met(p_alert wishes.alerts, p_price bigint, p_currency text) RETURNS boolean
LANGUAGE sql IMMUTABLE AS $$
	SELECT p_alert.kind = 'stock'
	    OR p_price <= coalesce(p_alert.target, p_alert.asked_price - 1) AND p_alert.currency = p_currency
$$;

-- Whether the mail of the lease p_generation is still true of the product as store has it now; null when the lease is
-- over. When it is not true, the alert waits on, and a product that is gone needs two good reads again: its lease ends too, for a read under way
-- may be older than this one. Locks the product before the mail, as record_reads does.
CREATE OR REPLACE FUNCTION wishes.put_back_unless_met(
	p_alert text, p_generation integer, p_price bigint, p_currency text, p_buyable boolean) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_product text;
	v_met     boolean;
BEGIN
	SELECT a.product_id, p_buyable AND wishes.alert_met(a, p_price, p_currency) INTO v_product, v_met
	  FROM wishes.alerts a JOIN wishes.alert_mails m ON m.alert_id = a.id
	 WHERE a.id = p_alert AND m.generation = p_generation;
	IF NOT FOUND OR v_met THEN
		RETURN v_met;
	END IF;
	IF NOT p_buyable THEN
		UPDATE wishes.watched_products SET buyable_since = NULL, lease = NULL WHERE product_id = v_product;
	END IF;
	DELETE FROM wishes.alert_mails WHERE alert_id = p_alert AND generation = p_generation;
	RETURN false;
END;
$$;

-- Ends the alert whose mail is requested in the same transaction, under its user's lock, and keeps the digest of the
-- mail's stop token. False when the lease p_generation is over, the alert stopped or ended, or its user deleted: the
-- caller then rolls back.
CREATE OR REPLACE FUNCTION wishes.hand_over_alert(p_alert text, p_generation integer, p_digest bytea) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_user text;
BEGIN
	SELECT user_id INTO v_user FROM wishes.alerts WHERE id = p_alert;
	IF NOT FOUND THEN
		RETURN false;
	END IF;
	PERFORM wishes.lock_user(v_user);
	PERFORM 1 FROM wishes.alerts a JOIN wishes.alert_mails m ON m.alert_id = a.id
	  WHERE a.id = p_alert AND a.ended_at IS NULL AND m.generation = p_generation FOR UPDATE;
	IF NOT FOUND THEN
		RETURN false;
	END IF;
	PERFORM wishes.end_alerts(ARRAY[p_alert], 'mailed');
	RETURN wishes.add_stop_token(v_user, p_digest);
END;
$$;

-- Ends at most p_limit alerts that are p_days old.
CREATE OR REPLACE FUNCTION wishes.expire_alerts(p_days integer, p_limit bigint) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM wishes.end_alerts(ARRAY(
		SELECT id FROM wishes.alerts WHERE ended_at IS NULL AND asked_at <= now() - make_interval(days => p_days)
		 ORDER BY asked_at LIMIT p_limit FOR UPDATE SKIP LOCKED), 'expired');
END;
$$;

-- Makes watched_products the products of the alerts that wait.
CREATE OR REPLACE FUNCTION wishes.watch_products() RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	DELETE FROM wishes.watched_products WHERE product_id = ANY (ARRAY(
		SELECT w.product_id FROM wishes.watched_products w
		 WHERE NOT EXISTS (SELECT 1 FROM wishes.alerts a
		                    WHERE a.product_id = w.product_id AND a.ended_at IS NULL
		                      AND NOT EXISTS (SELECT 1 FROM wishes.alert_mails m WHERE m.alert_id = a.id))
		   FOR UPDATE SKIP LOCKED));
	INSERT INTO wishes.watched_products (product_id)
	SELECT DISTINCT a.product_id FROM wishes.alerts a
	 WHERE a.ended_at IS NULL
	   AND NOT EXISTS (SELECT 1 FROM wishes.alert_mails m WHERE m.alert_id = a.id)
	   AND NOT EXISTS (SELECT 1 FROM wishes.watched_products w WHERE w.product_id = a.product_id)
	 ORDER BY a.product_id
	ON CONFLICT (product_id) DO NOTHING;
END;
$$;

-- Ends the lease with what store answered, a product per place of the arrays. A leased product that is not among them
-- got no answer: it keeps what is known of it and comes up again after a random half to whole p_every seconds, so
-- products that failed in one call do not all share the next one.
-- Only an alert asked for before the claim is judged by the read. A product counts as back at a read p_every seconds
-- after the first of the reads in a row that could sell it. A stock alert is asked for only while the product cannot be
-- bought, so one asked for in between proves the row broken, and it starts over.
CREATE OR REPLACE FUNCTION wishes.record_reads(
	p_lease text, p_products text[], p_prices bigint[], p_currencies text[], p_buyable boolean[],
	p_every double precision) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_every interval := make_interval(secs => p_every);
	v_since timestamptz;
	r       record;
BEGIN
	FOR r IN
		SELECT w.product_id, w.claimed_at, w.buyable_since, n.price, n.currency, n.buyable
		  FROM wishes.watched_products w
		  JOIN unnest(p_products, p_prices, p_currencies, p_buyable) AS n(product_id, price, currency, buyable)
		    ON n.product_id = w.product_id
		 WHERE w.lease = p_lease
		 ORDER BY w.product_id FOR UPDATE OF w
	LOOP
		PERFORM wishes.end_alerts(ARRAY(
			SELECT id FROM wishes.alerts
			 WHERE product_id = r.product_id AND ended_at IS NULL AND kind = 'price'
			   AND currency <> r.currency AND asked_at < r.claimed_at
			   FOR UPDATE SKIP LOCKED), 'currency');
		v_since := CASE
			WHEN NOT r.buyable THEN NULL
			WHEN r.buyable_since IS NULL OR EXISTS (
				SELECT 1 FROM wishes.alerts
				 WHERE product_id = r.product_id AND ended_at IS NULL AND kind = 'stock' AND asked_at >= r.buyable_since)
			THEN r.claimed_at
			ELSE r.buyable_since END;
		IF v_since <= r.claimed_at - v_every THEN
			INSERT INTO wishes.alert_mails (alert_id)
			SELECT a.id FROM wishes.alerts a
			 WHERE a.product_id = r.product_id AND a.ended_at IS NULL AND a.asked_at < r.claimed_at
			   AND wishes.alert_met(a, r.price, r.currency)
			   AND NOT EXISTS (SELECT 1 FROM wishes.alert_mails m WHERE m.alert_id = a.id)
			   AND NOT EXISTS (SELECT 1 FROM wishes.purged_users u WHERE u.user_id = a.user_id)
			   FOR UPDATE OF a SKIP LOCKED
			ON CONFLICT (alert_id) DO NOTHING;
		END IF;
		UPDATE wishes.watched_products
		   SET lease = NULL, read_at = r.claimed_at, buyable_since = v_since, due_at = r.claimed_at + v_every
		 WHERE product_id = r.product_id;
	END LOOP;
	UPDATE wishes.watched_products SET lease = NULL, due_at = now() + v_every * (0.5 + random() / 2)
	 WHERE lease = p_lease;
END;
$$;

-- Deletes what is left of at most p_limit deleted users, and at most p_limit stop tokens that are too old.
CREATE OR REPLACE FUNCTION wishes.sweep_purged_users(p_limit bigint) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_users text[];
	v_old   bytea[];
	v_one   text;
BEGIN
	v_users := ARRAY(SELECT user_id FROM wishes.purged_users WHERE swept_at IS NULL
	                  ORDER BY user_id LIMIT p_limit FOR UPDATE SKIP LOCKED);
	v_old := ARRAY(SELECT token_digest FROM wishes.stop_tokens WHERE expires_at <= now()
	                ORDER BY expires_at LIMIT p_limit);
	FOR v_one IN
		SELECT unnest(v_users) UNION SELECT user_id FROM wishes.stop_tokens WHERE token_digest = ANY (v_old)
		ORDER BY 1
	LOOP
		PERFORM wishes.lock_user(v_one);
	END LOOP;
	DELETE FROM wishes.items WHERE user_id = ANY (v_users);
	DELETE FROM wishes.alerts WHERE user_id = ANY (v_users);
	DELETE FROM wishes.stop_tokens WHERE user_id = ANY (v_users) OR token_digest = ANY (v_old);
	UPDATE wishes.purged_users SET swept_at = now() WHERE user_id = ANY (v_users);
END;
$$;
"#;

pub(crate) fn ddl(pool: &PgPool) -> Ddl {
    Ddl::new(pool)
        .sql(SCHEMA_DDL)
        .index(
            "wishes.purged_users_pending_idx",
            "CREATE INDEX purged_users_pending_idx ON wishes.purged_users (user_id) WHERE swept_at IS NULL",
        )
        .index(
            "wishes.alerts_open_key",
            "CREATE UNIQUE INDEX alerts_open_key ON wishes.alerts (user_id, product_id, kind) WHERE ended_at IS NULL",
        )
        .index(
            "wishes.alerts_open_product_idx",
            "CREATE INDEX alerts_open_product_idx ON wishes.alerts (product_id) WHERE ended_at IS NULL",
        )
        .index(
            "wishes.alerts_user_idx",
            "CREATE INDEX alerts_user_idx ON wishes.alerts (user_id)",
        )
        .index(
            "wishes.alerts_open_asked_idx",
            "CREATE INDEX alerts_open_asked_idx ON wishes.alerts (asked_at) WHERE ended_at IS NULL",
        )
        .index(
            "wishes.alerts_mailed_idx",
            "CREATE INDEX alerts_mailed_idx ON wishes.alerts (id) WHERE ended_as = 'mailed'",
        )
        .index(
            "wishes.alert_mails_due_idx",
            "CREATE INDEX alert_mails_due_idx ON wishes.alert_mails (next_attempt_at)",
        )
        .index(
            "wishes.watched_products_due_idx",
            "CREATE INDEX watched_products_due_idx ON wishes.watched_products (due_at)",
        )
        .index(
            "wishes.stop_tokens_user_idx",
            "CREATE INDEX stop_tokens_user_idx ON wishes.stop_tokens (user_id)",
        )
        .index(
            "wishes.stop_tokens_expiry_idx",
            "CREATE INDEX stop_tokens_expiry_idx ON wishes.stop_tokens (expires_at)",
        )
        .sql(FUNCTIONS_DDL)
}
