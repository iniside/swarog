//! The functions that take payment methods out of use, and the table of the removals a provider is asked for. The tables
//! they write are described in `savings_schema`.
//!
//! A method goes from `active` to `expired` when its month has passed, and from either to `removing` when the person or
//! the end of the account takes it out of use; it is `removed` once the provider holds it no more. A customer goes from
//! `kept` to `removing` with the account and to `removed` the same way.
//!
//! Each function that takes methods out of use answers those that were in use until then, so that everyone is told once.

use lifecycle::Ddl;

/// `id` is the one of a method or a customer in `removing`; one without a row was not asked for yet.
const TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS payments.removal_tries (
	id          text        CONSTRAINT removal_tries_pkey PRIMARY KEY,
	tries       integer     NOT NULL DEFAULT 1,
	next_try_at timestamptz NOT NULL DEFAULT now() + interval '1 minute',
	last_error  text
);
"#;

const FUNCTIONS_DDL: &str = r#"
-- The method p_method of the person, or every one for NULL.
CREATE OR REPLACE FUNCTION payments.take_out(p_user text, p_method text)
RETURNS TABLE (gone_id text, gone_user text, gone_provider text) LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM payments.lock_user(p_user);
	-- A change of the account waits for this and then sees what is open. One that came first does not stop a removal.
	PERFORM 1 FROM payments.secrets WHERE provider IN (SELECT c.provider FROM payments.customers c WHERE c.user_id = p_user)
	  ORDER BY provider FOR SHARE;
	RETURN QUERY
		UPDATE payments.methods m SET state = 'removing', state_since = now()
		 WHERE m.user_id = p_user AND (p_method IS NULL OR m.id = p_method) AND m.state IN ('active', 'expired')
		RETURNING m.id, m.user_id, m.provider;
END
$$;

-- What a deleted account leaves: the consents without their person, the methods without their labels, and the references
-- the provider has to be asked with.
CREATE OR REPLACE FUNCTION payments.forget_person(p_user text)
RETURNS TABLE (gone_id text, gone_user text, gone_provider text) LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM payments.purge_user(p_user);
	RETURN QUERY SELECT * FROM payments.take_out(p_user, NULL);
	UPDATE payments.methods SET brand = NULL, last_four = NULL, expiry_month = NULL, expiry_year = NULL
	 WHERE user_id = p_user;
	UPDATE payments.consents SET user_id = NULL, saving_id = NULL WHERE user_id = p_user;
	UPDATE payments.customers SET state = 'removing', state_since = now() WHERE user_id = p_user AND state = 'kept';
END
$$;

-- The provider holds these methods no more. The caller holds the person's lock.
CREATE OR REPLACE FUNCTION payments.mark_removed(p_ids text[])
RETURNS TABLE (gone_id text, gone_user text, gone_provider text) LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	DELETE FROM payments.removal_tries WHERE id = ANY (p_ids);
	RETURN QUERY
		WITH was AS (
			SELECT id, state FROM payments.methods WHERE id = ANY (p_ids) AND state <> 'removed' FOR UPDATE
		), marked AS (
			UPDATE payments.methods m SET state = 'removed', state_since = now() FROM was WHERE m.id = was.id
			RETURNING m.id, m.user_id, m.provider, was.state AS before
		)
		SELECT id, user_id, provider FROM marked WHERE before IN ('active', 'expired');
END
$$;

-- The provider told that it removed the method p_ref.
CREATE OR REPLACE FUNCTION payments.method_gone(p_provider text, p_account text, p_mode text, p_ref text)
RETURNS TABLE (gone_id text, gone_user text, gone_provider text) LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_id text;
BEGIN
	SELECT id INTO v_id FROM payments.methods
	 WHERE (provider, account, mode, method_ref) = (p_provider, p_account, p_mode, p_ref);
	PERFORM payments.lock_user(user_id) FROM payments.methods WHERE id = v_id;
	RETURN QUERY SELECT * FROM payments.mark_removed(ARRAY[v_id]);
END
$$;

-- The provider holds the customer p_ref of the saving no more, nor its methods: the next saving makes a new one.
CREATE OR REPLACE FUNCTION payments.customer_gone(p_saving text, p_ref text)
RETURNS TABLE (gone_id text, gone_user text, gone_provider text) LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_user     text;
	v_customer text;
BEGIN
	SELECT user_id INTO v_user FROM payments.savings WHERE id = p_saving;
	PERFORM payments.lock_user(v_user);
	UPDATE payments.customers c SET customer_ref = NULL, founding_saving = NULL
	  FROM payments.savings s WHERE s.id = p_saving AND c.id = s.customer_id AND c.customer_ref = p_ref
	RETURNING c.id INTO v_customer;
	RETURN QUERY SELECT * FROM payments.mark_removed(ARRAY(
		SELECT id FROM payments.methods
		 WHERE user_id = v_user AND customer_id = v_customer AND customer_ref = p_ref));
END
$$;

-- A card is good to the end of its month.
CREATE OR REPLACE FUNCTION payments.expire_method(p_method text)
RETURNS TABLE (gone_id text, gone_user text, gone_provider text) LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM payments.lock_user(user_id) FROM payments.methods WHERE id = p_method;
	RETURN QUERY
		UPDATE payments.methods m SET state = 'expired', state_since = now()
		 WHERE m.id = p_method AND m.state = 'active'
		   AND make_date(m.expiry_year, m.expiry_month, 1) + interval '1 month' <= now() AT TIME ZONE 'UTC'
		RETURNING m.id, m.user_id, m.provider;
END
$$;

-- The provider holds the method or the customer p_id no more. With a customer go its savings: nobody asks about them.
CREATE OR REPLACE FUNCTION payments.removal_done(p_id text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_user text;
BEGIN
	SELECT user_id INTO v_user FROM payments.customers WHERE id = p_id;
	IF v_user IS NULL THEN
		PERFORM payments.lock_user(user_id) FROM payments.methods WHERE id = p_id;
		PERFORM payments.mark_removed(ARRAY[p_id]);
		RETURN;
	END IF;
	PERFORM payments.lock_user(v_user);
	UPDATE payments.customers SET state = 'removed', state_since = now() WHERE id = p_id AND state = 'removing';
	DELETE FROM payments.savings WHERE user_id = v_user AND customer_id = p_id;
	DELETE FROM payments.removal_tries WHERE id = p_id;
END
$$;
"#;

pub(crate) fn with_table(ddl: Ddl) -> Ddl {
    ddl.sql(TABLE_DDL)
        .sql(FUNCTIONS_DDL)
        .index(
            "payments.customers_removing_idx",
            "CREATE INDEX customers_removing_idx ON payments.customers (provider) WHERE state = 'removing'",
        )
        .index(
            "payments.methods_expiry_idx",
            "CREATE INDEX methods_expiry_idx ON payments.methods (expiry_year, expiry_month) WHERE state = 'active'",
        )
        .index(
            "payments.savings_settled_idx",
            "CREATE INDEX savings_settled_idx ON payments.savings (settled_at) WHERE settled_at IS NOT NULL",
        )
}
