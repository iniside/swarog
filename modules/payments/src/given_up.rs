//! Removals an operator gives up: the provider can never be asked again, as its account is closed or its secrets no longer
//! open, and an open removal keeps the account from being replaced.
//!
//! What is given up counts as `removed` everywhere, and `given_up_removals` keeps who did it, why and the provider's
//! references, as the data may still be there. No provider is asked, so none has to be armed.

use lifecycle::Ddl;
use opsapi::Error;
use sqlx::PgPool;

use crate::registry::internal;
use crate::savings_schema::may_have_lost_a_customer;

const TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS payments.given_up_removals (
	id          text        CONSTRAINT given_up_removals_pkey PRIMARY KEY,
	kind        text        NOT NULL,
	provider    text        NOT NULL,
	account     text        NOT NULL,
	mode        text        NOT NULL,
	reference   text,
	tries       integer     NOT NULL,
	last_error  text,
	given_up_by text        NOT NULL,
	reason      text        NOT NULL,
	given_up_at timestamptz NOT NULL DEFAULT now()
);
"#;

const FUNCTIONS_DDL: &str = concat!(
    r#"
-- Whether the start of a saving had no answer and may have left a customer at the provider that nobody here knows. An
-- answer that came after the end made its customer known.
CREATE OR REPLACE FUNCTION payments.may_have_lost_customer(s payments.savings) RETURNS boolean LANGUAGE sql STABLE AS $$
	SELECT "#,
    may_have_lost_a_customer!(),
    r#"
$$;

-- What of a customer has to end before its removal, as in removals::CLAIM_SQL; NULL when nothing has.
CREATE OR REPLACE FUNCTION payments.customer_held_up(c payments.customers) RETURNS text LANGUAGE sql STABLE AS $$
	SELECT CASE
		WHEN EXISTS (SELECT 1 FROM payments.savings s
		              WHERE s.user_id = c.user_id AND s.customer_id = c.id AND s.state IN ('starting', 'open'))
		THEN 'a page to save a method on'
		WHEN EXISTS (SELECT 1 FROM payments.charges h
		              WHERE h.user_id = c.user_id AND h.state IN ('waiting', 'needs_customer')
		                AND (h.provider, h.account, h.mode) = (c.provider, c.account, c.mode))
		THEN 'a charge that has not ended'
		WHEN EXISTS (SELECT 1 FROM payments.methods m
		              WHERE m.user_id = c.user_id AND m.customer_id = c.id AND m.state <> 'removed')
		THEN 'the removal of its method'
		WHEN EXISTS (SELECT 1 FROM payments.savings s
		              WHERE s.user_id = c.user_id AND s.customer_id = c.id AND payments.may_have_lost_customer(s))
		THEN 'the search for a customer nobody answered about' END
$$;

-- Every removal that has not ended.
CREATE OR REPLACE FUNCTION payments.open_removals()
RETURNS TABLE (id text, kind text, provider text, account text, mode text, reference text, since timestamptz, held_up text)
LANGUAGE sql STABLE AS $$
	SELECT m.id, 'method', m.provider, m.account, m.mode, m.method_ref, m.state_since, NULL::text
	  FROM payments.methods m WHERE m.state = 'removing'
	UNION ALL
	SELECT c.id, 'customer', c.provider, c.account, c.mode, c.customer_ref, c.state_since, payments.customer_held_up(c)
	  FROM payments.customers c WHERE c.state = 'removing'
	UNION ALL
	SELECT s.id, 'lost_customer', s.provider, s.account, s.mode, s.id, coalesce(s.settled_at, s.created_at), NULL
	  FROM payments.savings s WHERE payments.may_have_lost_customer(s)
$$;

-- Ends the removal p_id without the provider. "held_up" when something else has to end first, NULL when it is not open.
CREATE OR REPLACE FUNCTION payments.give_up_removal(p_id text, p_operator text, p_reason text)
RETURNS TABLE (gone_kind text, gone_reference text, gone_held_up text) LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM payments.lock_user(owner.user_id)
	   FROM (SELECT m.user_id FROM payments.methods m WHERE m.id = p_id
	         UNION ALL SELECT c.user_id FROM payments.customers c WHERE c.id = p_id
	         UNION ALL SELECT s.user_id FROM payments.savings s WHERE s.id = p_id) owner;
	SELECT r.kind, r.reference, r.held_up INTO gone_kind, gone_reference, gone_held_up
	  FROM payments.open_removals() r WHERE r.id = p_id;
	IF NOT FOUND THEN
		RETURN;
	END IF;
	IF gone_held_up IS NULL THEN
		INSERT INTO payments.given_up_removals (id, kind, provider, account, mode, reference, tries, last_error,
		                                        given_up_by, reason)
		SELECT r.id, r.kind, r.provider, r.account, r.mode, r.reference, coalesce(t.tries, 0), t.last_error, p_operator,
		       p_reason
		  FROM payments.open_removals() r LEFT JOIN payments.removal_tries t ON t.id = r.id WHERE r.id = p_id
		ON CONFLICT ON CONSTRAINT given_up_removals_pkey DO NOTHING;
		IF gone_kind = 'lost_customer' THEN
			PERFORM payments.lost_customer_asked(p_id, true);
		ELSE
			PERFORM payments.removal_done(p_id);
		END IF;
	END IF;
	RETURN NEXT;
END
$$;
"#
);

pub(crate) fn with_table(ddl: Ddl) -> Ddl {
    ddl.sql(TABLE_DDL).sql(FUNCTIONS_DDL)
}

const LIST_SQL: &str = "\
SELECT r.id, r.kind, r.provider, r.account, r.mode, r.reference, r.held_up, coalesce(t.tries, 0) AS tries, t.last_error, \
       to_char(r.since AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS since, count(*) OVER () AS total \
  FROM payments.open_removals() r LEFT JOIN payments.removal_tries t ON t.id = r.id \
 ORDER BY t.tries DESC NULLS LAST, r.since, r.id LIMIT $1";

/// A removal that has not ended.
#[derive(sqlx::FromRow)]
pub(crate) struct OpenRemoval {
    pub id: String,
    /// `method`, `customer`, or `lost_customer`: one a start without an answer may have left, with the saving as its
    /// reference.
    pub kind: String,
    pub provider: String,
    pub account: String,
    pub mode: String,
    pub reference: Option<String>,
    /// What has to end first.
    pub held_up: Option<String>,
    pub tries: i32,
    pub last_error: Option<String>,
    pub since: String,
    /// Of the whole list.
    pub total: i64,
}

/// The open removals, the ones asked for most often first.
pub(crate) async fn open(pool: &PgPool, limit: i64) -> Result<Vec<OpenRemoval>, Error> {
    let open = sqlx::query_as(LIST_SQL).bind(limit).fetch_all(pool);
    open.await.map_err(internal)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GivenUp {
    /// With the kind and the reference it still has at the provider.
    Done(String, Option<String>),
    /// This has to end first.
    HeldUp(String),
    NotOpen,
}

pub(crate) async fn give_up(pool: &PgPool, id: &str, by: &str, reason: &str) -> Result<GivenUp, Error> {
    let gone: Option<(String, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT * FROM payments.give_up_removal($1, $2, $3)")
            .bind(id)
            .bind(by)
            .bind(reason)
            .fetch_optional(pool)
            .await
            .map_err(internal)?;
    Ok(match gone {
        Some((_, _, Some(first))) => GivenUp::HeldUp(first),
        Some((kind, reference, None)) => {
            tracing::warn!(
                id,
                kind,
                ?reference,
                by,
                "payments: a removal at the provider was given up"
            );
            GivenUp::Done(kind, reference)
        }
        None => GivenUp::NotOpen,
    })
}

#[cfg(test)]
#[path = "given_up_tests.rs"]
mod tests;
