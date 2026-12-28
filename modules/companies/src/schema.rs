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
//! - `invitations`: who was invited, by the digest of the token in the mail. One is open until it ends (`ended_at`,
//!   `ended_as`) or runs out (`companies.open_invitations`), and at most one that has not ended is for an address of a
//!   company. `invited_by` is the sender, who must still be a manager when it is accepted; `accepted_by` is the account
//!   that did. Making, withdrawing and accepting one takes the lock of the company. `email` and `name` go 30 days after
//!   the end (`companies.sweep_invitations`), or with the account that accepted (`companies.purge_account`).
//! - `mail_quotas`: how many invitations were made in a window, by the digest of an address, a company or the
//!   installation (`companies.count_mail`), and under keys of their own how many mails about requests for approval went
//!   to a person about a company and out of the installation. The row of an installation is the last lock of a
//!   transaction. The sweep deletes a row a day after its window began, so no window may be longer.
//! - `approval_mails`: a mail about a request for approval to one person, one per request, revision, state and account.
//!   It is to be sent until it ends (`ended_at`): `ended_as` is `mailed` when it was requested, `dropped` when a limit
//!   took it and `void` when its person is not to be told any more or it waited 3 days. `next_attempt_at` is when it may be claimed, by
//!   another once a lease lapsed, and the lease is over when `generation` changed. `attempts` sets the pause after one
//!   that sent nothing, and `last_error` says why; it never holds an address. The worker that hands one over takes the
//!   lock of the account and then the row (`companies.hand_over_approval_mail`). The writer that adds them takes the locks
//!   of the accounts sorted by id and no other lock, and its rows go with the account (`companies.purge_approval_mails`)
//!   or 30 days after they were kept (`companies.sweep_approval_mails`).
//! - `purged_users`: the tombstone of a deleted account, planted under the account's lock with the deletion of its rows
//!   and checked under that lock before one is added.
//!
//! A writer changes a role or a name through `companies.set_person`, which clears what the new role may not keep;
//! `companies.change_person` alone leaves the limit.
//!
//! `companies.people` decides who is in which company as what. Under the locks a writer counts by it the companies of
//! an account (`companiesapi::MAX_COMPANIES_PER_BUYER`) and the people of a company
//! (`companiesapi::MAX_PEOPLE_PER_COMPANY`); an older process counts only the rows of `buyers` of the account.
//! A writer that adds a person calls `companies.admit_person`, which counts the open invitations as people.
//! `companies.add_person` alone does not count them, so a process that calls it can bring a company over the cap by as
//! many as are open.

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

CREATE TABLE IF NOT EXISTS companies.invitations (
	id             text        CONSTRAINT invitations_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	company_id     text        NOT NULL REFERENCES companies.companies (id),
	email          text        CHECK (octet_length(email) BETWEEN 1 AND 320),
	name           text        CHECK (octet_length(name) BETWEEN 1 AND 200),
	role           text        NOT NULL CHECK (role IN ('manager', 'buyer', 'accountant')),
	limit_amount   bigint      CHECK (limit_amount > 0),
	limit_currency text        CHECK (limit_currency ~ '^[A-Z]{3}$'),
	invited_by     text        NOT NULL,
	token_digest   bytea       NOT NULL CONSTRAINT invitations_token_key UNIQUE,
	invited_at     timestamptz NOT NULL DEFAULT now(),
	expires_at     timestamptz NOT NULL,
	ended_at       timestamptz,
	ended_as       text        CHECK (ended_as IN ('accepted', 'withdrawn', 'expired')),
	accepted_by    text,
	CHECK ((limit_amount IS NULL) = (limit_currency IS NULL)),
	CHECK (limit_amount IS NULL OR role = 'buyer'),
	CHECK ((ended_at IS NULL) = (ended_as IS NULL))
);

CREATE TABLE IF NOT EXISTS companies.mail_quotas (
	key               bytea       CONSTRAINT mail_quotas_pkey PRIMARY KEY,
	window_started_at timestamptz NOT NULL,
	mails             integer     NOT NULL
);

CREATE TABLE IF NOT EXISTS companies.approval_mails (
	id              text        CONSTRAINT approval_mails_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	approval_id     text        NOT NULL,
	company_id      text        NOT NULL,
	user_id         text        NOT NULL,
	revision        bigint      NOT NULL,
	state           text        NOT NULL,
	kept_at         timestamptz NOT NULL DEFAULT now(),
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	ended_at        timestamptz,
	ended_as        text        CHECK (octet_length(ended_as) BETWEEN 1 AND 32),
	CONSTRAINT approval_mails_once_key UNIQUE (approval_id, revision, state, user_id),
	CONSTRAINT approval_mails_ended_check CHECK ((ended_at IS NULL) = (ended_as IS NULL))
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

-- The invitations that can still be accepted.
CREATE OR REPLACE FUNCTION companies.open_invitations() RETURNS SETOF companies.invitations
LANGUAGE sql STABLE AS $$
	SELECT * FROM companies.invitations WHERE ended_at IS NULL AND expires_at > now()
$$;

-- companies.add_person with its answers; an open invitation takes the place of a person.
CREATE OR REPLACE FUNCTION companies.admit_person(p_company text, p_user text, p_role text, p_name text,
                                                  p_account_cap bigint, p_company_cap bigint) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM companies.lock_company(p_company);
	RETURN companies.add_person(p_company, p_user, p_role, p_name, p_account_cap, p_company_cap
		- (SELECT count(*) FROM companies.open_invitations() i WHERE i.company_id = p_company));
END;
$$;

-- Counts one mail of p_what in a window that starts with its first one; false when p_limit are counted already.
CREATE OR REPLACE FUNCTION companies.count_mail(p_what text, p_limit integer, p_window interval) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	INSERT INTO companies.mail_quotas AS q (key, window_started_at, mails)
	VALUES (sha256(convert_to('companies.mail-quota.v1/' || p_what, 'UTF8')), now(), 1)
	ON CONFLICT (key) DO UPDATE
	   SET mails = CASE WHEN q.window_started_at <= now() - p_window THEN 1 ELSE q.mails + 1 END,
	       window_started_at = CASE WHEN q.window_started_at <= now() - p_window THEN now()
	                                ELSE q.window_started_at END
	 WHERE q.mails < p_limit OR q.window_started_at <= now() - p_window;
	RETURN FOUND;
END;
$$;

-- Makes an invitation, or makes the open one to the address over. 'invited'; 'withheld' when the address was sent
-- p_address_mails today: nothing is to be mailed then, an open invitation keeps its token and a new one has a token
-- nobody gets; 'not manager', 'company full', or 'company mails' when the company made p_company_mails today. The
-- caller ends the transaction without a commit after every answer but the first two.
CREATE OR REPLACE FUNCTION companies.invite(p_company text, p_by text, p_email text, p_name text, p_role text,
                                            p_amount bigint, p_currency text, p_digest bytea, p_days integer,
                                            p_company_cap bigint, p_company_mails integer, p_address_mails integer,
                                            OUT outcome text, OUT company_name text, OUT invitation_id text,
                                            OUT made_at timestamptz, OUT runs_out_at timestamptz)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_mailed boolean;
BEGIN
	PERFORM companies.lock_company(p_company);
	IF NOT companies.manages(p_company, p_by) THEN
		outcome := 'not manager';
		RETURN;
	END IF;
	SELECT i.id INTO invitation_id
	  FROM companies.open_invitations() i WHERE i.company_id = p_company AND i.email = p_email;
	IF invitation_id IS NULL
	   AND (SELECT count(*) FROM companies.people() p WHERE p.company_id = p_company)
	     + (SELECT count(*) FROM companies.open_invitations() i WHERE i.company_id = p_company) >= p_company_cap THEN
		outcome := 'company full';
		RETURN;
	END IF;
	IF NOT companies.count_mail('company/' || p_company, p_company_mails, interval '1 day') THEN
		outcome := 'company mails';
		RETURN;
	END IF;
	v_mailed := companies.count_mail('address/' || p_email, p_address_mails, interval '1 day');
	outcome := CASE WHEN v_mailed THEN 'invited' ELSE 'withheld' END;
	SELECT c.name INTO company_name FROM companies.companies c WHERE c.id = p_company;
	made_at := now();
	runs_out_at := now() + make_interval(days => p_days);
	IF invitation_id IS NOT NULL THEN
		UPDATE companies.invitations i
		   SET name = p_name, role = p_role, limit_amount = p_amount, limit_currency = p_currency,
		       invited_by = p_by, invited_at = made_at, expires_at = runs_out_at,
		       token_digest = CASE WHEN v_mailed THEN p_digest ELSE i.token_digest END
		 WHERE i.id = invitation_id;
		RETURN;
	END IF;
	UPDATE companies.invitations i SET ended_at = i.expires_at, ended_as = 'expired'
	 WHERE i.company_id = p_company AND i.email = p_email AND i.ended_at IS NULL;
	INSERT INTO companies.invitations AS i (company_id, email, name, role, limit_amount, limit_currency, invited_by,
	                                        token_digest, invited_at, expires_at)
	VALUES (p_company, p_email, p_name, p_role, p_amount, p_currency, p_by, p_digest, made_at, runs_out_at)
	RETURNING i.id INTO invitation_id;
END;
$$;

-- 'withdrawn', 'no invitation' for one that is not open, or 'not manager'.
CREATE OR REPLACE FUNCTION companies.withdraw_invitation(p_company text, p_invitation text, p_by text) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM companies.lock_company(p_company);
	IF NOT companies.manages(p_company, p_by) THEN
		RETURN 'not manager';
	END IF;
	UPDATE companies.invitations i SET ended_at = now(), ended_as = 'withdrawn'
	 WHERE i.id = p_invitation AND i.company_id = p_company AND i.ended_at IS NULL AND i.expires_at > now();
	RETURN CASE WHEN FOUND THEN 'withdrawn' ELSE 'no invitation' END;
END;
$$;

-- Lets p_user in by the invitation with this digest, which ends; p_email is their verified address, NULL for none.
-- 'added', or 'there' for somebody in the company already, who keeps what they have; also when p_user used this very
-- invitation before. Else nothing changes: 'no invitation' for one that is not open or whose sender does not manage the
-- company now, 'no verified email', 'another email', and 'purged', 'account full' and 'company full' as
-- companies.add_person.
CREATE OR REPLACE FUNCTION companies.accept_invitation(p_digest bytea, p_user text, p_email text,
                                                       p_account_cap bigint, p_company_cap bigint,
                                                       OUT outcome text, OUT in_company text, OUT in_name text,
                                                       OUT in_role text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_one companies.invitations%ROWTYPE;
BEGIN
	outcome := 'no invitation';
	SELECT i.company_id INTO in_company FROM companies.invitations i WHERE i.token_digest = p_digest;
	IF NOT FOUND THEN
		RETURN;
	END IF;
	PERFORM companies.lock_company(in_company);
	SELECT * INTO v_one FROM companies.invitations i WHERE i.token_digest = p_digest;
	IF NOT FOUND THEN
		RETURN;
	END IF;
	IF v_one.ended_as = 'accepted' AND v_one.accepted_by = p_user THEN
		outcome := 'there';
	ELSIF v_one.ended_at IS NOT NULL OR v_one.expires_at <= now()
	   OR NOT companies.manages(in_company, v_one.invited_by) THEN
		RETURN;
	ELSIF p_email IS NULL THEN
		outcome := 'no verified email';
		RETURN;
	ELSIF v_one.email IS DISTINCT FROM p_email THEN
		outcome := 'another email';
		RETURN;
	ELSE
		-- Ended first: an open one counts as a person of the company.
		UPDATE companies.invitations i SET ended_at = now(), ended_as = 'accepted', accepted_by = p_user
		 WHERE i.id = v_one.id;
		outcome := companies.admit_person(in_company, p_user, v_one.role, v_one.name, p_account_cap, p_company_cap);
		IF outcome NOT IN ('added', 'there') THEN
			UPDATE companies.invitations i SET ended_at = NULL, ended_as = NULL, accepted_by = NULL
			 WHERE i.id = v_one.id;
			RETURN;
		END IF;
		IF outcome = 'added' AND v_one.limit_amount IS NOT NULL THEN
			PERFORM companies.set_limit(in_company, p_user, v_one.limit_amount, v_one.limit_currency, NULL);
		END IF;
	END IF;
	SELECT c.name, p.role INTO in_name, in_role
	  FROM companies.people() p JOIN companies.companies c ON c.id = p.company_id
	 WHERE p.company_id = in_company AND p.user_id = p_user AND c.active;
	IF NOT FOUND THEN
		outcome := 'no invitation';
	END IF;
END;
$$;

-- companies.purge_person, and the address and the name leave the invitations the account accepted.
CREATE OR REPLACE FUNCTION companies.purge_account(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT companies.purge_person(p_user);
	UPDATE companies.invitations SET email = NULL, name = NULL WHERE accepted_by = p_user AND email IS NOT NULL
$$;

-- Clears the address and the name of at most p_limit invitations that ended p_days ago or more, and deletes at most
-- p_limit counts of mails whose window is over. It waits for no lock; what is locked is left to the next call.
CREATE OR REPLACE FUNCTION companies.sweep_invitations(p_days integer, p_limit bigint) RETURNS void
LANGUAGE sql VOLATILE AS $$
	UPDATE companies.invitations
	   SET email = NULL, name = NULL, ended_at = COALESCE(ended_at, expires_at),
	       ended_as = COALESCE(ended_as, 'expired')
	 WHERE id = ANY (ARRAY(
		SELECT i.id FROM companies.invitations i
		 WHERE i.email IS NOT NULL AND COALESCE(i.ended_at, i.expires_at) <= now() - make_interval(days => p_days)
		 ORDER BY COALESCE(i.ended_at, i.expires_at) LIMIT p_limit FOR UPDATE SKIP LOCKED));
	DELETE FROM companies.mail_quotas
	 WHERE key = ANY (ARRAY(
		SELECT q.key FROM companies.mail_quotas q WHERE q.window_started_at <= now() - interval '1 day'
		 ORDER BY q.window_started_at LIMIT p_limit FOR UPDATE SKIP LOCKED))
$$;

-- Keeps the mails about a request of p_buyer that came to p_state: to every other manager when it waits, else to the
-- buyer, and to nobody who is not in the company. A mail that is there already, ended or not, stays as it is.
CREATE OR REPLACE FUNCTION companies.keep_approval_mails(p_approval text, p_company text, p_buyer text,
                                                         p_revision bigint, p_state text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_to  text[];
	v_one text;
BEGIN
	v_to := CASE WHEN p_state = 'waiting'
		THEN ARRAY(SELECT m.user_id FROM companies.managers m WHERE m.company_id = p_company AND m.user_id <> p_buyer)
		ELSE ARRAY[p_buyer] END;
	FOR v_one IN SELECT u FROM unnest(v_to) AS u ORDER BY u LOOP
		PERFORM companies.lock_user(v_one);
	END LOOP;
	INSERT INTO companies.approval_mails (approval_id, company_id, user_id, revision, state)
	SELECT p_approval, p_company, p.user_id, p_revision, p_state
	  FROM companies.people() p
	 WHERE p.company_id = p_company AND p.user_id = ANY (v_to) AND (p_state <> 'waiting' OR p.role = 'manager')
	ON CONFLICT ON CONSTRAINT approval_mails_once_key DO NOTHING;
END;
$$;

-- Whether p_limit mails of p_what are counted in the window that runs now, as companies.count_mail counts them.
CREATE OR REPLACE FUNCTION companies.mails_spent(p_what text, p_limit integer, p_window interval) RETURNS boolean
LANGUAGE sql STABLE AS $$
	SELECT EXISTS (SELECT 1 FROM companies.mail_quotas q
	                WHERE q.key = sha256(convert_to('companies.mail-quota.v1/' || p_what, 'UTF8'))
	                  AND q.mails >= p_limit AND q.window_started_at > now() - p_window)
$$;

-- Ends the mail p_id for the worker that holds it under p_generation. 'mailed' with the name of the company: the caller
-- requests the mail in this transaction. 'void' when the company is off or the person is not in it any more, or no
-- manager for a request that waits; 'dropped' when p_day_mails went to the person about the company today; 'lost',
-- which changes nothing, when the worker does not hold it any more.
CREATE OR REPLACE FUNCTION companies.hand_over_approval_mail(p_id text, p_generation integer, p_day_mails integer,
                                                             OUT outcome text, OUT company_name text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_user text;
	v_one  companies.approval_mails%ROWTYPE;
BEGIN
	outcome := 'lost';
	SELECT m.user_id INTO v_user FROM companies.approval_mails m WHERE m.id = p_id;
	IF NOT FOUND THEN
		RETURN;
	END IF;
	PERFORM companies.lock_user(v_user);
	SELECT * INTO v_one FROM companies.approval_mails m
	 WHERE m.id = p_id AND m.generation = p_generation AND m.ended_at IS NULL FOR UPDATE;
	IF NOT FOUND THEN
		RETURN;
	END IF;
	SELECT c.name INTO company_name
	  FROM companies.companies c JOIN companies.people() p ON p.company_id = c.id
	 WHERE c.id = v_one.company_id AND c.active AND p.user_id = v_user
	   AND (v_one.state <> 'waiting' OR p.role = 'manager');
	IF NOT FOUND THEN
		outcome := 'void';
	ELSIF NOT companies.count_mail('approval/person/' || v_one.company_id || '/' || v_user, p_day_mails,
	                               interval '1 day') THEN
		outcome := 'dropped';
	ELSE
		outcome := 'mailed';
	END IF;
	UPDATE companies.approval_mails m SET ended_at = now(), ended_as = outcome WHERE m.id = p_id;
END;
$$;

-- Counts one mail about a request in the hour of the installation: 'counted', 'last' when it is the p_limit-th, or
-- 'spent' when there were as many already; the caller then rolls back.
CREATE OR REPLACE FUNCTION companies.count_approval_mail(p_limit integer) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	IF NOT companies.count_mail('approval/installation', p_limit, interval '1 hour') THEN
		RETURN 'spent';
	END IF;
	RETURN CASE WHEN companies.mails_spent('approval/installation', p_limit, interval '1 hour')
		THEN 'last' ELSE 'counted' END;
END;
$$;

-- companies.purge_person, after which nothing is kept for the account, and its mails about requests go.
CREATE OR REPLACE FUNCTION companies.purge_approval_mails(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT companies.purge_person(p_user);
	DELETE FROM companies.approval_mails WHERE user_id = p_user
$$;

-- Deletes at most p_limit mails about requests that were kept p_days ago or more. It waits for no lock.
CREATE OR REPLACE FUNCTION companies.sweep_approval_mails(p_days integer, p_limit bigint) RETURNS void
LANGUAGE sql VOLATILE AS $$
	DELETE FROM companies.approval_mails
	 WHERE id = ANY (ARRAY(
		SELECT m.id FROM companies.approval_mails m WHERE m.kept_at <= now() - make_interval(days => p_days)
		 ORDER BY m.kept_at LIMIT p_limit FOR UPDATE SKIP LOCKED))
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
        .index(
            "companies.invitations_open_key",
            "CREATE UNIQUE INDEX invitations_open_key ON companies.invitations (company_id, email) WHERE ended_at IS NULL",
        )
        .index(
            "companies.invitations_accepted_idx",
            "CREATE INDEX invitations_accepted_idx ON companies.invitations (accepted_by) \
             WHERE accepted_by IS NOT NULL AND email IS NOT NULL",
        )
        .index(
            "companies.invitations_ended_idx",
            "CREATE INDEX invitations_ended_idx ON companies.invitations ((COALESCE(ended_at, expires_at))) \
             WHERE email IS NOT NULL",
        )
        .index(
            "companies.approval_mails_due_idx",
            "CREATE INDEX approval_mails_due_idx ON companies.approval_mails (next_attempt_at) WHERE ended_at IS NULL",
        )
        .index(
            "companies.approval_mails_user_idx",
            "CREATE INDEX approval_mails_user_idx ON companies.approval_mails (user_id)",
        )
        .index(
            "companies.approval_mails_kept_idx",
            "CREATE INDEX approval_mails_kept_idx ON companies.approval_mails (kept_at)",
        )
        .sql(FUNCTIONS_DDL)
}
