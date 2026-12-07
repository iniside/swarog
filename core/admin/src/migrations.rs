//! The `admin` schema's DDL — the tables this module owns — and the `admin.users`
//! migration entry point `tools/adminctl` shares with the module's `migrate`.

use lifecycle::Ddl;
use sqlx::PgPool;

// ---------------------------------------------------------------------------
// Schema — owned by this module (migrate touches ONLY schema `admin`).
// ---------------------------------------------------------------------------

const SCHEMA_DDL: &str = "CREATE SCHEMA IF NOT EXISTS admin;";

/// The `admin.users` table. [`migrate_users`] applies it for `tools/adminctl`, so
/// the installer and the module share one table shape.
const USERS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS admin.users (
	username   text PRIMARY KEY,
	pass_hash  text NOT NULL,
	role       text NOT NULL CHECK (role IN ('admin','operator','viewer')),
	created_at timestamptz NOT NULL DEFAULT now()
);"#;

/// Login-attempt bookkeeping (module-private table).
pub(crate) const LOGIN_ATTEMPTS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS admin.login_attempts (
	subject      text PRIMARY KEY,   -- 'user:<name>' | 'ip:<addr>'
	fails        int  NOT NULL DEFAULT 0,
	locked_until timestamptz,
	updated_at   timestamptz NOT NULL DEFAULT now()
);"#;

/// Sessions (module-private table).
pub(crate) const SESSIONS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS admin.sessions (
	token      text PRIMARY KEY,
	username   text NOT NULL REFERENCES admin.users(username) ON DELETE CASCADE,
	csrf_token text NOT NULL,
	created_at timestamptz NOT NULL DEFAULT now(),
	expires_at timestamptz NOT NULL
);"#;

/// Show-once reveal redemption store. Shared Postgres, NOT process memory, so a
/// follow-up GET can LB-route to ANY replica.
pub(crate) const REVEALS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS admin.reveals (
	token      text PRIMARY KEY,
	reveal     text NOT NULL,
	created_at timestamptz NOT NULL DEFAULT now()
);"#;

/// Form instances and click claims (`engine::forms`): one row per rendered form or per
/// operator button, claimed by the submit that invokes it.
pub(crate) const FORMS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS admin.forms (
	id           text PRIMARY KEY,
	login        text NOT NULL,
	module       text NOT NULL,
	action       text NOT NULL,
	contribution text,
	entity_kind  text,
	entity_id    text,
	item         text,
	spec         jsonb NOT NULL,
	generation   bigint NOT NULL DEFAULT 0,
	incarnation  text NOT NULL,
	claimed_at   timestamptz,
	consumed_at  timestamptz,
	expires_at   timestamptz NOT NULL
);"#;

/// Adds schema `admin` and the `admin.users` table to `ddl` — the one definition
/// both [`Admin`](crate::Admin)'s `migrate` and [`migrate_users`] run.
pub(crate) fn users_ddl(ddl: Ddl) -> Ddl {
    ddl.sql(SCHEMA_DDL).sql(USERS_DDL)
}

/// Creates schema `admin` and the `admin.users` table, for `tools/adminctl`, which
/// mints admin users on a database no module has booted against. Runs through the
/// same [`Ddl`] runner (and its DDL lock) as the module's `migrate`.
pub async fn migrate_users(pool: &PgPool) -> anyhow::Result<()> {
    users_ddl(Ddl::new(pool)).run().await
}
