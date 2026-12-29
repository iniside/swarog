//! Schema `payments` and the rules every writer of it keeps.
//!
//! A restarted older process writes its own version of the functions it knows again, so a new rule goes into a
//! function with a new name, and a new consequence of a deleted account into a subscription of its own.
//!
//! - `secrets`: all secrets of one provider in one sealed value with the account and the mode they are of, bound to
//!   the provider, so a reader never pairs the key of one account with the webhook secret of another. They are sealed
//!   under `PAYMENTS_SECRETS_KEK`. A row that waits for a provider is kept with its account and mode, is written under
//!   the provider's row here `FOR SHARE`, and is asked for in `secrets::OPEN_ELSEWHERE_SQL` before the account changes.
//! - `settings`: what the operator set, a JSON value per name.
//!
//!   Every change of a row of these two adds one to `version` and names who made it (`updated_by`), and a writer names
//!   the version it saw.
//! - `purged_users`: the tombstone of a deleted account, planted under the account's lock (`payments.lock_user`). A
//!   writer that keeps something for an account takes that lock first and checks the tombstone under it, so nothing
//!   is stored for a deleted account, in either order.
//! - `webhook_facts` (in `facts`): what a checked webhook told, once per event and never its body, for 90 days, a paid payment nothing has taken for longer, with
//!   the account and the mode it is true for. It waits for a part of the module and not for the provider, so it does not
//!   keep the account from being changed.
//! - `customers`, `savings`, `methods`, `consents`: saved payment methods, described in `savings_schema`.
//! - `charges`: what other modules asked to charge, described in `charges_schema`.
//! - `pages`: payments on the provider's page that become charges, described in `pages_schema`.
//! - `refunds`, `disputes`, `charge_returns`: the money of charges that goes back, described in `refunds_schema`.
//! - `schedules`: the dates other modules are told of, described in `schedules_schema`.
//! - `payouts`, `payout_lines`, `payout_looks`: what the provider has paid out, described in `payouts_schema`.
//! - `removal_tries`: how often a provider was asked to remove something, described in `methods_schema`.
//! - `given_up_removals`: the removals an operator ended without the provider, described in `given_up`.
//! - `fake_*`: what the pretended provider knows, described in `fake_schema`. Nothing of the module reads them.

use lifecycle::Ddl;
use sqlx::PgPool;

use crate::{
    charges_schema, facts, fake_schema, given_up, methods_schema, pages_schema, payouts_schema, refunds_schema,
    savings_schema, schedules_schema,
};

const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS payments;

CREATE TABLE IF NOT EXISTS payments.secrets (
	provider   text        CONSTRAINT secrets_pkey PRIMARY KEY CHECK (provider <> ''),
	nonce      bytea       NOT NULL,
	sealed     bytea       NOT NULL,
	version    bigint      NOT NULL DEFAULT 1,
	updated_by text        NOT NULL,
	updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS payments.settings (
	name       text        CONSTRAINT settings_pkey PRIMARY KEY CHECK (name <> ''),
	value      jsonb       NOT NULL,
	version    bigint      NOT NULL DEFAULT 1,
	updated_by text        NOT NULL,
	updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS payments.purged_users (
	user_id    text        CONSTRAINT purged_users_pkey PRIMARY KEY,
	created_at timestamptz NOT NULL DEFAULT now()
);
"#;

const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION payments.lock_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT pg_advisory_xact_lock(hashtextextended('payments.user/' || p_user, 0))
$$;

CREATE OR REPLACE FUNCTION payments.purge_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT payments.lock_user(p_user);
	INSERT INTO payments.purged_users (user_id) VALUES (p_user) ON CONFLICT (user_id) DO NOTHING
$$;
"#;

pub(crate) fn ddl(pool: &PgPool) -> Ddl {
    let ddl = facts::with_table(Ddl::new(pool).sql(SCHEMA_DDL).sql(FUNCTIONS_DDL));
    let ddl = methods_schema::with_table(savings_schema::with_tables(ddl));
    let ddl = pages_schema::with_table(refunds_schema::with_tables(charges_schema::with_table(ddl)));
    let ddl = payouts_schema::with_tables(schedules_schema::with_table(ddl));
    fake_schema::with_tables(given_up::with_table(ddl))
}
