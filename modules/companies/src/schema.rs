//! Schema `companies` and the rules every writer of it keeps. Adding a buyer (`companies.add_buyer`) and purging a
//! deleted account (`companies.purge_user`) take the user's lock (`companies.lock_user`) first. Removing a buyer
//! deletes one row and takes no lock of the user.
//!
//! - `companies`: a company, by an id that never changes. `tax_number` is its NIP as `tax_number::parse` writes
//!   it. A company is never deleted, only switched off (`active`). Every change adds one to `version`, and a
//!   writer names the version it saw.
//! - `buyers`: the accounts that may buy for a company. An account has at most
//!   `companiesapi::MAX_COMPANIES_PER_BUYER` rows, which a writer counts under the user's lock.
//! - `purged_users`: the tombstone of a deleted account, planted under the user's lock with the deletion of its
//!   `buyers` and checked under that lock before one is added.

use lifecycle::Ddl;
use sqlx::PgPool;

/// The constraint that gives a number to one company.
pub(crate) const TAX_NUMBER_KEY: &str = "companies_tax_number_key";

const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS companies;

CREATE TABLE IF NOT EXISTS companies.companies (
	id          text        CONSTRAINT companies_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	name        text        NOT NULL CHECK (name <> ''),
	tax_number  text        NOT NULL CHECK (tax_number ~ '^[0-9]{10}$'),
	line1       text        NOT NULL,
	line2       text        NOT NULL,
	postal_code text        NOT NULL,
	city        text        NOT NULL,
	country     text        NOT NULL,
	active      boolean     NOT NULL,
	version     bigint      NOT NULL DEFAULT 1,
	created_at  timestamptz NOT NULL DEFAULT now(),
	updated_at  timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT companies_tax_number_key UNIQUE (tax_number)
);

CREATE TABLE IF NOT EXISTS companies.buyers (
	company_id text        NOT NULL REFERENCES companies.companies (id),
	user_id    text        NOT NULL CHECK (octet_length(user_id) BETWEEN 1 AND 128),
	added_at   timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT buyers_pkey PRIMARY KEY (company_id, user_id)
);

CREATE TABLE IF NOT EXISTS companies.purged_users (
	user_id    text        CONSTRAINT purged_users_pkey PRIMARY KEY,
	created_at timestamptz NOT NULL DEFAULT now()
);
"#;

const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION companies.lock_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT pg_advisory_xact_lock(hashtextextended('companies.user/' || p_user, 0))
$$;

CREATE OR REPLACE FUNCTION companies.purge_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT companies.lock_user(p_user);
	INSERT INTO companies.purged_users (user_id) VALUES (p_user) ON CONFLICT (user_id) DO NOTHING;
	DELETE FROM companies.buyers WHERE user_id = p_user
$$;

-- 'added', 'there' when the account buys for the company already, 'purged' for a deleted account, 'no company',
-- or 'full' when the account buys for p_cap companies.
CREATE OR REPLACE FUNCTION companies.add_buyer(p_company text, p_user text, p_cap bigint) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM companies.lock_user(p_user);
	IF EXISTS (SELECT 1 FROM companies.purged_users WHERE user_id = p_user) THEN
		RETURN 'purged';
	END IF;
	IF NOT EXISTS (SELECT 1 FROM companies.companies WHERE id = p_company) THEN
		RETURN 'no company';
	END IF;
	IF EXISTS (SELECT 1 FROM companies.buyers WHERE company_id = p_company AND user_id = p_user) THEN
		RETURN 'there';
	END IF;
	IF (SELECT count(*) FROM companies.buyers WHERE user_id = p_user) >= p_cap THEN
		RETURN 'full';
	END IF;
	INSERT INTO companies.buyers (company_id, user_id) VALUES (p_company, p_user);
	RETURN 'added';
END;
$$;
"#;

pub(crate) fn ddl(pool: &PgPool) -> Ddl {
    Ddl::new(pool)
        .sql(SCHEMA_DDL)
        .index(
            "companies.companies_name_idx",
            "CREATE INDEX companies_name_idx ON companies.companies (name, id)",
        )
        .index(
            "companies.buyers_user_idx",
            "CREATE INDEX buyers_user_idx ON companies.buyers (user_id)",
        )
        .sql(FUNCTIONS_DDL)
}
