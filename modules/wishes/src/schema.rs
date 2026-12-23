//! Schema `wishes` and the rules every writer of it keeps. A writer takes the user's lock
//! (`wishes.lock_user`) first; one that needs several users takes them sorted by id.
//!
//! - `items`: a product a user keeps, by the id `store` gave it and not by its family, which can change.
//!   A list holds at most `wishesapi::MAX_WISHES`, which a writer counts under the user's lock.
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
