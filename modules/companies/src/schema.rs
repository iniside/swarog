//! Schema `companies` and the rules every writer of it keeps.
//!
//! **Locks.** Every change of the people of a company takes the lock of the company (`companies.lock_company`), and
//! one that inserts a row of a person, a change of role or name included, then takes the lock of the account
//! (`companies.lock_user`): always in that order, before its first write, and what it relies on is read after both.
//! The deletion of an account takes only the lock of the account. Rows go in the order `buyers`, `accountants`.
//! The lock of the company is an advisory one and not its row, because the `add_buyer` of an older process holds the
//! lock of the account when its insert locks the company's row through the foreign key: a writer that held the row
//! and waited for the account would deadlock with it. That process and its removal, a plain `DELETE` from `buyers`,
//! know no lock of the company, so a change also locks the row of `buyers` it stands on.
//!
//! A restarted older process writes its own version of the functions it knows again, so a new rule goes into a function
//! with a new name.
//!
//! - `companies`: a company, by an id that never changes. `tax_number` is its NIP as `tax_number::parse` writes
//!   it. A company is never deleted, only switched off (`active`). Every change adds one to `version`, and a
//!   writer names the version it saw.
//! - `buyers`: the accounts that may buy for a company, in every version of every process.
//! - `managers`: the buyers who are managers. A row, as one of `buyer_names`, goes with the row of `buyers`.
//! - `buyer_names`: the name of a buyer inside the company, for those who were given one.
//! - `buyer_limits`: the most a buyer may spend on one order, net. It counts only for a buyer who is no manager
//!   (`companies.limits`), and `companies.set_person` deletes it when one becomes a manager.
//! - `accountants`: the accounts that see a company and may not buy for it. An older process may add one of them as a
//!   buyer; then the row of `buyers` counts (`companies.people`).
//! - `purged_users`: the tombstone of a deleted account, planted under the account's lock with the deletion of its rows
//!   and checked under that lock before one is added.
//!
//! A writer changes a role or a name through `companies.set_person`, which clears what the new role may not keep;
//! `companies.change_person` alone leaves the limit.
//!
//! `companies.people` decides who is in which company as what. Under the locks a writer counts by it the companies of
//! an account (`companiesapi::MAX_COMPANIES_PER_BUYER`) and the people of a company
//! (`companiesapi::MAX_PEOPLE_PER_COMPANY`); an older process counts only the rows of `buyers` of the account.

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

CREATE TABLE IF NOT EXISTS companies.managers (
	company_id text NOT NULL,
	user_id    text NOT NULL,
	CONSTRAINT managers_pkey PRIMARY KEY (company_id, user_id),
	CONSTRAINT managers_buyer_fkey FOREIGN KEY (company_id, user_id)
		REFERENCES companies.buyers (company_id, user_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS companies.buyer_names (
	company_id text NOT NULL,
	user_id    text NOT NULL,
	name       text NOT NULL CHECK (octet_length(name) BETWEEN 1 AND 200),
	CONSTRAINT buyer_names_pkey PRIMARY KEY (company_id, user_id),
	CONSTRAINT buyer_names_buyer_fkey FOREIGN KEY (company_id, user_id)
		REFERENCES companies.buyers (company_id, user_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS companies.buyer_limits (
	company_id text   NOT NULL,
	user_id    text   NOT NULL,
	amount     bigint NOT NULL CHECK (amount > 0),
	currency   text   NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
	CONSTRAINT buyer_limits_pkey PRIMARY KEY (company_id, user_id),
	CONSTRAINT buyer_limits_buyer_fkey FOREIGN KEY (company_id, user_id)
		REFERENCES companies.buyers (company_id, user_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS companies.accountants (
	company_id text        NOT NULL REFERENCES companies.companies (id),
	user_id    text        NOT NULL CHECK (octet_length(user_id) BETWEEN 1 AND 128),
	name       text        CHECK (octet_length(name) BETWEEN 1 AND 200),
	added_at   timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT accountants_pkey PRIMARY KEY (company_id, user_id)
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

CREATE OR REPLACE FUNCTION companies.lock_company(p_company text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT pg_advisory_xact_lock(hashtextextended('companies.company/' || p_company, 0))
$$;

-- Everybody in a company, once per company and account.
CREATE OR REPLACE FUNCTION companies.people()
RETURNS TABLE (company_id text, user_id text, role text, name text, since timestamptz)
LANGUAGE sql STABLE AS $$
	SELECT b.company_id, b.user_id, CASE WHEN m.user_id IS NULL THEN 'buyer' ELSE 'manager' END, n.name, b.added_at
	  FROM companies.buyers b
	  LEFT JOIN companies.managers m ON m.company_id = b.company_id AND m.user_id = b.user_id
	  LEFT JOIN companies.buyer_names n ON n.company_id = b.company_id AND n.user_id = b.user_id
	UNION ALL
	SELECT a.company_id, a.user_id, 'accountant', a.name, a.added_at
	  FROM companies.accountants a
	 WHERE NOT EXISTS (SELECT 1 FROM companies.buyers b WHERE b.company_id = a.company_id AND b.user_id = a.user_id)
$$;

-- Whether the account is a manager of the company and the company is on.
CREATE OR REPLACE FUNCTION companies.manages(p_company text, p_user text) RETURNS boolean
LANGUAGE sql STABLE AS $$
	SELECT EXISTS (SELECT 1 FROM companies.managers m JOIN companies.companies c ON c.id = m.company_id
	                WHERE m.company_id = p_company AND m.user_id = p_user AND c.active)
$$;

-- Makes the rows of one person exactly this, for a caller that holds both locks.
CREATE OR REPLACE FUNCTION companies.write_person(p_company text, p_user text, p_role text, p_name text,
                                                  p_since timestamptz) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	IF p_role IS NULL OR p_role NOT IN ('manager', 'buyer', 'accountant') THEN
		RAISE EXCEPTION 'companies: no such role %', p_role;
	END IF;
	IF p_role = 'accountant' THEN
		DELETE FROM companies.buyers WHERE company_id = p_company AND user_id = p_user;
		INSERT INTO companies.accountants (company_id, user_id, name, added_at)
		VALUES (p_company, p_user, p_name, p_since)
		ON CONFLICT (company_id, user_id) DO UPDATE SET name = excluded.name, added_at = excluded.added_at;
		RETURN;
	END IF;
	INSERT INTO companies.buyers (company_id, user_id, added_at) VALUES (p_company, p_user, p_since)
	ON CONFLICT (company_id, user_id) DO NOTHING;
	IF p_role = 'manager' THEN
		INSERT INTO companies.managers (company_id, user_id) VALUES (p_company, p_user)
		ON CONFLICT (company_id, user_id) DO NOTHING;
	ELSE
		DELETE FROM companies.managers WHERE company_id = p_company AND user_id = p_user;
	END IF;
	IF p_name IS NULL THEN
		DELETE FROM companies.buyer_names WHERE company_id = p_company AND user_id = p_user;
	ELSE
		INSERT INTO companies.buyer_names (company_id, user_id, name) VALUES (p_company, p_user, p_name)
		ON CONFLICT (company_id, user_id) DO UPDATE SET name = excluded.name;
	END IF;
	DELETE FROM companies.accountants WHERE company_id = p_company AND user_id = p_user;
END;
$$;

-- 'added', 'there' when the account is in the company already, which changes nothing, 'purged' for a deleted account,
-- 'no company', 'account full' when the account is in p_account_cap companies, or 'company full' when p_company_cap
-- people are in this one. An empty or NULL name is none.
CREATE OR REPLACE FUNCTION companies.add_person(p_company text, p_user text, p_role text, p_name text,
                                                p_account_cap bigint, p_company_cap bigint) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM companies.lock_company(p_company);
	PERFORM companies.lock_user(p_user);
	IF EXISTS (SELECT 1 FROM companies.purged_users WHERE user_id = p_user) THEN
		RETURN 'purged';
	END IF;
	IF NOT EXISTS (SELECT 1 FROM companies.companies WHERE id = p_company) THEN
		RETURN 'no company';
	END IF;
	IF EXISTS (SELECT 1 FROM companies.people() p WHERE p.company_id = p_company AND p.user_id = p_user) THEN
		RETURN 'there';
	END IF;
	IF (SELECT count(*) FROM companies.people() p WHERE p.user_id = p_user) >= p_account_cap THEN
		RETURN 'account full';
	END IF;
	IF (SELECT count(*) FROM companies.people() p WHERE p.company_id = p_company) >= p_company_cap THEN
		RETURN 'company full';
	END IF;
	PERFORM companies.write_person(p_company, p_user, p_role, NULLIF(p_name, ''), now());
	RETURN 'added';
END;
$$;

-- Changes the role, the name or both; NULL leaves one as it is and an empty name takes it away. p_by is the manager
-- who does it, NULL for the operator. 'changed', 'same', 'no person', 'self' for a manager who names themselves, or
-- 'not manager' when p_by does not manage the company now or it is off.
CREATE OR REPLACE FUNCTION companies.change_person(p_company text, p_user text, p_role text, p_name text, p_by text)
RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_was  record;
	v_role text;
	v_name text;
BEGIN
	PERFORM companies.lock_company(p_company);
	PERFORM companies.lock_user(p_user);
	IF p_by IS NOT NULL AND NOT companies.manages(p_company, p_by) THEN
		RETURN 'not manager';
	END IF;
	IF p_by = p_user THEN
		RETURN 'self';
	END IF;
	IF EXISTS (SELECT 1 FROM companies.purged_users WHERE user_id = p_user) THEN
		RETURN 'no person';
	END IF;
	-- The DELETE of an older process ends before this or waits for it.
	PERFORM 1 FROM companies.buyers WHERE company_id = p_company AND user_id = p_user FOR UPDATE;
	SELECT p.role, p.name, p.since INTO v_was
	  FROM companies.people() p WHERE p.company_id = p_company AND p.user_id = p_user;
	IF NOT FOUND THEN
		RETURN 'no person';
	END IF;
	v_role := COALESCE(p_role, v_was.role);
	v_name := CASE WHEN p_name IS NULL THEN v_was.name ELSE NULLIF(p_name, '') END;
	PERFORM companies.write_person(p_company, p_user, v_role, v_name, v_was.since);
	RETURN CASE WHEN v_role = v_was.role AND v_name IS NOT DISTINCT FROM v_was.name THEN 'same' ELSE 'changed' END;
END;
$$;

-- 'removed', 'no person', and 'self' and 'not manager' as companies.change_person.
CREATE OR REPLACE FUNCTION companies.remove_person(p_company text, p_user text, p_by text) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_bought boolean;
BEGIN
	PERFORM companies.lock_company(p_company);
	IF p_by IS NOT NULL AND NOT companies.manages(p_company, p_by) THEN
		RETURN 'not manager';
	END IF;
	IF p_by = p_user THEN
		RETURN 'self';
	END IF;
	DELETE FROM companies.buyers WHERE company_id = p_company AND user_id = p_user;
	v_bought := FOUND;
	DELETE FROM companies.accountants WHERE company_id = p_company AND user_id = p_user;
	RETURN CASE WHEN v_bought OR FOUND THEN 'removed' ELSE 'no person' END;
END;
$$;

-- The limits that count, at most one per company and account.
CREATE OR REPLACE FUNCTION companies.limits()
RETURNS TABLE (company_id text, user_id text, amount bigint, currency text)
LANGUAGE sql STABLE AS $$
	SELECT l.company_id, l.user_id, l.amount, l.currency
	  FROM companies.buyer_limits l
	 WHERE NOT EXISTS (SELECT 1 FROM companies.managers m WHERE m.company_id = l.company_id AND m.user_id = l.user_id)
$$;

-- companies.change_person with its answers; a manager keeps no limit.
CREATE OR REPLACE FUNCTION companies.set_person(p_company text, p_user text, p_role text, p_name text, p_by text)
RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_answer text;
BEGIN
	v_answer := companies.change_person(p_company, p_user, p_role, p_name, p_by);
	IF v_answer IN ('changed', 'same') THEN
		DELETE FROM companies.buyer_limits l
		 WHERE l.company_id = p_company AND l.user_id = p_user
		   AND EXISTS (SELECT 1 FROM companies.managers m WHERE m.company_id = p_company AND m.user_id = p_user);
	END IF;
	RETURN v_answer;
END;
$$;

-- Sets the limit of a buyer; a NULL amount takes it away. 'changed', 'same', 'not buyer' for somebody in another
-- role, and 'no person', 'self' and 'not manager' as companies.change_person.
CREATE OR REPLACE FUNCTION companies.set_limit(p_company text, p_user text, p_amount bigint, p_currency text,
                                               p_by text) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_role text;
BEGIN
	PERFORM companies.lock_company(p_company);
	PERFORM companies.lock_user(p_user);
	IF p_by IS NOT NULL AND NOT companies.manages(p_company, p_by) THEN
		RETURN 'not manager';
	END IF;
	IF p_by = p_user THEN
		RETURN 'self';
	END IF;
	IF EXISTS (SELECT 1 FROM companies.purged_users WHERE user_id = p_user) THEN
		RETURN 'no person';
	END IF;
	-- The DELETE of an older process ends before this or waits for it.
	PERFORM 1 FROM companies.buyers WHERE company_id = p_company AND user_id = p_user FOR UPDATE;
	SELECT p.role INTO v_role FROM companies.people() p WHERE p.company_id = p_company AND p.user_id = p_user;
	IF NOT FOUND THEN
		RETURN 'no person';
	END IF;
	IF v_role <> 'buyer' THEN
		RETURN 'not buyer';
	END IF;
	IF p_amount IS NULL THEN
		DELETE FROM companies.buyer_limits WHERE company_id = p_company AND user_id = p_user;
	ELSE
		INSERT INTO companies.buyer_limits AS l (company_id, user_id, amount, currency)
		VALUES (p_company, p_user, p_amount, p_currency)
		ON CONFLICT (company_id, user_id) DO UPDATE SET amount = excluded.amount, currency = excluded.currency
		 WHERE (l.amount, l.currency) <> (excluded.amount, excluded.currency);
	END IF;
	RETURN CASE WHEN FOUND THEN 'changed' ELSE 'same' END;
END;
$$;

CREATE OR REPLACE FUNCTION companies.purge_person(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT companies.lock_user(p_user);
	INSERT INTO companies.purged_users (user_id) VALUES (p_user) ON CONFLICT (user_id) DO NOTHING;
	DELETE FROM companies.buyers WHERE user_id = p_user;
	DELETE FROM companies.accountants WHERE user_id = p_user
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
        .index(
            "companies.accountants_user_idx",
            "CREATE INDEX accountants_user_idx ON companies.accountants (user_id)",
        )
        .sql(FUNCTIONS_DDL)
}
