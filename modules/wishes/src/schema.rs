//! Schema `wishes` and the rules every writer of it keeps. A writer takes the user's lock
//! (`wishes.lock_user`) first; one that needs several users takes them sorted by id.
//!
//! - `items`: a product a user keeps, by the id `store` gave it and not by its family, which can change.
//!   A list holds at most `wishesapi::MAX_WISHES` rows, which a writer counts under the user's lock. No
//!   writer adds a product whose family is on the list; the families come from `store`, asked before the lock.
//! - `purged_users`: the tombstone of a deleted user, checked under the user's lock before a write, so
//!   nothing is stored for them afterwards, and by the reads. The sweep deletes their rows of the other tables.
//! - `alerts`: a mail a user asked for once. A row never changes but to end: `ended_at` is null while the alert
//!   is open, and `ended_as` says why it ended, `mailed` for one whose mail was handed over. Its `id` is never
//!   used again, so it names the mail. A stopped alert is deleted. A user holds one open alert of a kind per
//!   product and at most `wishesapi::MAX_ALERTS`, counted under the user's lock.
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

-- Opens the alert unless the same one is open; an open one with another target gives way to it. p_price and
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
		IF o_target IS NOT DISTINCT FROM p_target THEN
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
            "wishes.stop_tokens_user_idx",
            "CREATE INDEX stop_tokens_user_idx ON wishes.stop_tokens (user_id)",
        )
        .index(
            "wishes.stop_tokens_expiry_idx",
            "CREATE INDEX stop_tokens_expiry_idx ON wishes.stop_tokens (expires_at)",
        )
        .sql(FUNCTIONS_DDL)
}
