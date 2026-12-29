//! Schema `loyalty` and the rules every writer of it keeps.
//!
//! A restarted older process writes its own version of the functions it knows again, so a new rule goes into a
//! function with a new name, and a new consequence of a deleted account into a subscription of its own.
//!
//! - `purged_users`: the tombstone of a deleted account, planted under the account's lock (`loyalty.lock_user`).
//!   A writer that keeps something for an account takes that lock first and checks the tombstone under it, so nothing
//!   is stored for a deleted account, in either order.

use lifecycle::Ddl;
use sqlx::PgPool;

const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS loyalty;

CREATE TABLE IF NOT EXISTS loyalty.purged_users (
	user_id    text        CONSTRAINT purged_users_pkey PRIMARY KEY,
	created_at timestamptz NOT NULL DEFAULT now()
);
"#;

const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION loyalty.lock_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT pg_advisory_xact_lock(hashtextextended('loyalty.user/' || p_user, 0))
$$;

CREATE OR REPLACE FUNCTION loyalty.purge_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT loyalty.lock_user(p_user);
	INSERT INTO loyalty.purged_users (user_id) VALUES (p_user) ON CONFLICT (user_id) DO NOTHING
$$;
"#;

pub(crate) fn ddl(pool: &PgPool) -> Ddl {
    Ddl::new(pool).sql(SCHEMA_DDL).sql(FUNCTIONS_DDL)
}
