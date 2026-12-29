//! Schema `subscriptions` and the rules every writer of it keeps.
//!
//! A restarted older process writes its own version of the functions it knows again, so a new rule goes into a
//! function with a new name, and a new consequence of a deleted account into a subscription of its own.
//!
//! - `offers`: what the operator keeps for one product, on or off. A row is never deleted. Every change adds one to
//!   `version` and names who made it (`updated_by`), and a writer names the version it saw. The rhythms and the largest
//!   discount of the contract are judged by the writer, not here, so that they can grow; a reader leaves out a rhythm it
//!   does not know.
//! - `purged_users`: the tombstone of a deleted account, planted under the account's lock (`subscriptions.lock_user`).
//!   A writer that keeps something for an account takes that lock first and checks the tombstone under it, so nothing
//!   is stored for a deleted account, in either order.
//!
//! The subscriptions and their periods are in `subscriptions_schema`, what changes them later in `keeping_schema`, how
//! a period comes to its paid order in `periods_schema`, how the person is told in `mails_schema`, how
//! what is in the way of a delivery ends in `obstacles_schema`, and what the operator does and sees in `admin_schema`.

use lifecycle::Ddl;
use sqlx::PgPool;

use crate::{admin_schema, keeping_schema, mails_schema, obstacles_schema, periods_schema, subscriptions_schema};

const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS subscriptions;

CREATE TABLE IF NOT EXISTS subscriptions.offers (
	product_id       text        CONSTRAINT offers_pkey PRIMARY KEY CHECK (product_id <> ''),
	active           boolean     NOT NULL,
	discount_percent bigint      NOT NULL CHECK (discount_percent BETWEEN 0 AND 100),
	rhythms          bigint[]    NOT NULL CHECK (cardinality(rhythms) > 0),
	version          bigint      NOT NULL DEFAULT 1,
	updated_by       text        NOT NULL,
	updated_at       timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS subscriptions.purged_users (
	user_id    text        CONSTRAINT purged_users_pkey PRIMARY KEY,
	created_at timestamptz NOT NULL DEFAULT now()
);
"#;

const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION subscriptions.lock_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT pg_advisory_xact_lock(hashtextextended('subscriptions.user/' || p_user, 0))
$$;

CREATE OR REPLACE FUNCTION subscriptions.purge_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT subscriptions.lock_user(p_user);
	INSERT INTO subscriptions.purged_users (user_id) VALUES (p_user) ON CONFLICT (user_id) DO NOTHING
$$;
"#;

pub(crate) fn ddl(pool: &PgPool) -> Ddl {
    let ddl = Ddl::new(pool).sql(SCHEMA_DDL).sql(FUNCTIONS_DDL);
    let tables = periods_schema::with_orders(subscriptions_schema::with_tables(ddl));
    let periods = periods_schema::with_periods(keeping_schema::with_keeping(tables));
    admin_schema::with_admin(obstacles_schema::with_obstacles(mails_schema::with_mails(periods)))
}
