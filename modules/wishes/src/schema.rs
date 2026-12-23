//! Schema `wishes` and the rules every writer of it keeps. A writer takes the user's lock
//! (`wishes.lock_user`) first; one that needs several users takes them sorted by id.
//!
//! - `items`: a product a user keeps, by the id `store` gave it and not by its family, which can change.
//!   A list holds at most `wishesapi::MAX_WISHES` rows, which a writer counts under the user's lock. No
//!   writer adds a product whose family is on the list; the families come from `store`, asked before the lock.
//! - `purged_users`: the tombstone of a deleted user, checked under the user's lock before a write, so
//!   nothing is stored for them afterwards, and by the reads. The sweep deletes their `items`.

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

-- Deletes what is left of at most p_limit deleted users.
CREATE OR REPLACE FUNCTION wishes.sweep_purged_users(p_limit bigint) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_users text[];
	v_one   text;
BEGIN
	v_users := ARRAY(SELECT user_id FROM wishes.purged_users WHERE swept_at IS NULL
	                  ORDER BY user_id LIMIT p_limit FOR UPDATE SKIP LOCKED);
	FOREACH v_one IN ARRAY v_users LOOP
		PERFORM wishes.lock_user(v_one);
	END LOOP;
	DELETE FROM wishes.items WHERE user_id = ANY (v_users);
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
        .sql(FUNCTIONS_DDL)
}
