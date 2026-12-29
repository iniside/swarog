//! What the operator does and sees (`admin_subscriptions`).
//!
//! - An operator changes the state of a subscription for a customer who asks, so it is the change the customer would make:
//!   `set_state_by_operator` goes through `set_state_and_tell`, with the `state_reason` `customer`, the same mails and the same
//!   days to take an ended one up again. `state_by` names the operator until the next change of the state.
//! - `operator_changes` has one row per change with why it was made, under the `version` the change gave. The reason is free text
//!   and can tell of the customer, so it is emptied with the account.
//! - `what_needs_attention` has one row per subscription and reason. The reasons are the obstacles, `starting`, `clock`
//!   (`payments` was not told), `overdue` (the day passed and no period was opened), `step_failed`, `order_stands`, `mail_waits`,
//!   and `paused_` with the reason of the shop's own pause.
//! - `failing_steps` has since when the steps of a period fail. It counts only while the period has a `last_error`.

use lifecycle::Ddl;

const TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS subscriptions.operator_changes (
	subscription_id text        NOT NULL REFERENCES subscriptions.subscriptions (id),
	version         bigint      NOT NULL,
	state           text        NOT NULL,
	operator        text        NOT NULL,
	reason          text        NOT NULL,
	made_at         timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT operator_changes_pkey PRIMARY KEY (subscription_id, version)
);

CREATE TABLE IF NOT EXISTS subscriptions.failing_steps (
	subscription_id text        NOT NULL,
	number          bigint      NOT NULL,
	since           timestamptz NOT NULL,
	CONSTRAINT failing_steps_pkey PRIMARY KEY (subscription_id, number)
);
"#;

const FUNCTIONS_DDL: &str = r#"
-- Pauses, ends or resumes a subscription for its owner. p_version is the one the operator saw. The state it has already is no
-- change, whatever was seen.
CREATE OR REPLACE FUNCTION subscriptions.set_state_by_operator(
	p_id text, p_version bigint, p_state text, p_operator text, p_reason text, p_days_ahead integer, p_take_up integer,
	p_most bigint
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s        subscriptions.subscriptions;
	v_user   text;
	v_answer jsonb;
BEGIN
	SELECT user_id INTO v_user FROM subscriptions.subscriptions WHERE id = p_id;
	s := subscriptions.hold_subscription(v_user, p_id);
	IF s.state = p_state THEN
		RETURN to_jsonb('already'::text);
	ELSIF s.version <> p_version THEN
		RETURN jsonb_build_object('changed_meanwhile', s.version);
	END IF;
	v_answer := subscriptions.set_state_and_tell(v_user, p_id, p_state, p_days_ahead, p_take_up, p_most);
	IF NOT v_answer ? 'kept' THEN
		RETURN v_answer;
	END IF;
	UPDATE subscriptions.subscriptions SET state_by = p_operator WHERE id = p_id RETURNING * INTO s;
	INSERT INTO subscriptions.operator_changes (subscription_id, version, state, operator, reason)
	VALUES (p_id, s.version, s.state, p_operator, p_reason);
	RETURN to_jsonb('changed'::text);
END
$$;

CREATE OR REPLACE FUNCTION subscriptions.forget_reasons(p_user text) RETURNS void LANGUAGE sql VOLATILE AS $$
	SELECT subscriptions.purge_user(p_user);
	UPDATE subscriptions.operator_changes SET reason = ''
	 WHERE subscription_id IN (SELECT id FROM subscriptions.subscriptions WHERE user_id = p_user)
$$;

-- `put_off_and_follow`, which also keeps since when the steps of the period fail.
CREATE OR REPLACE FUNCTION subscriptions.put_off_and_note(
	p_id text, p_number bigint, p_lease timestamptz, p_after interval, p_obstacle text, p_error text
) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_first boolean := p_error IS NOT NULL AND EXISTS (
		SELECT 1 FROM subscriptions.periods
		 WHERE (subscription_id, number) = (p_id, p_number) AND leased_until = p_lease AND last_error IS NULL);
BEGIN
	PERFORM subscriptions.put_off_and_follow(p_id, p_number, p_lease, p_after, p_obstacle, p_error);
	IF v_first THEN
		INSERT INTO subscriptions.failing_steps (subscription_id, number, since) VALUES (p_id, p_number, now())
		ON CONFLICT ON CONSTRAINT failing_steps_pkey DO UPDATE SET since = EXCLUDED.since;
	END IF;
END
$$;

-- A single SELECT, so that a condition on the subscription reaches the indexes.
CREATE OR REPLACE FUNCTION subscriptions.what_needs_attention()
RETURNS TABLE (subscription_id text, reason text, since timestamptz, detail text) LANGUAGE sql STABLE AS $$
	SELECT s.id, 'starting', s.created_at, s.last_error FROM subscriptions.subscriptions s
	 WHERE s.schedule_ask_at IS NOT NULL AND s.state = 'starting' AND s.created_at < now() - interval '10 minutes'
	UNION ALL
	SELECT s.id, 'clock', NULL, s.last_error FROM subscriptions.subscriptions s
	 WHERE s.schedule_ask_at IS NOT NULL AND s.state <> 'starting' AND s.schedule_asks >= 6 AND s.last_error IS NOT NULL
	UNION ALL
	SELECT s.id, s.obstacle, s.obstacle_since, NULL FROM subscriptions.subscriptions s
	 WHERE s.state = 'active' AND s.obstacle IS NOT NULL
	UNION ALL
	SELECT p.subscription_id, p.obstacle, p.obstacle_since, NULL
	  FROM subscriptions.periods p JOIN subscriptions.subscriptions s ON s.id = p.subscription_id
	 WHERE p.closed_at IS NULL AND (p.state = 'open' OR p.obstacle = 'customer_needed') AND p.obstacle IS NOT NULL
	   AND s.state = 'active' AND p.obstacle IS DISTINCT FROM s.obstacle
	UNION ALL
	SELECT s.id, 'overdue', (s.next_delivery + 1)::timestamp AT TIME ZONE 'UTC', NULL FROM subscriptions.subscriptions s
	 WHERE s.state = 'active' AND s.next_delivery <= (now() AT TIME ZONE 'UTC')::date
	   AND s.next_delivery < subscriptions.today_of(s.id)
	   AND NOT EXISTS (SELECT 1 FROM subscriptions.periods p WHERE p.subscription_id = s.id AND p.closed_at IS NULL)
	UNION ALL
	SELECT p.subscription_id, 'step_failed', coalesce(f.since, p.opened_at), p.last_error
	  FROM subscriptions.periods p
	  LEFT JOIN subscriptions.failing_steps f ON (f.subscription_id, f.number) = (p.subscription_id, p.number)
	 WHERE p.closed_at IS NULL AND p.last_error IS NOT NULL
	   AND coalesce(f.since, p.opened_at) < now() - interval '1 hour'
	UNION ALL
	SELECT p.subscription_id, 'order_stands', o.created_at, o.order_id
	  FROM subscriptions.periods p
	  JOIN subscriptions.orders o ON (o.subscription_id, o.number, o.attempt) = (p.subscription_id, p.number, p.attempt)
	 WHERE p.closed_at IS NULL AND p.state = 'charging' AND p.obstacle IS DISTINCT FROM 'customer_needed'
	   AND o.ended_at IS NULL AND o.created_at < now() - interval '1 day'
	UNION ALL
	SELECT m.subscription_id, 'mail_waits', min(m.created_at), coalesce(min(m.last_error), 'nobody took it')
	  FROM subscriptions.mails m
	 WHERE m.sent_at IS NULL AND m.dropped_at IS NULL AND m.created_at < now() - interval '1 hour'
	   AND (m.last_error IS NOT NULL OR (m.next_at < now() - interval '1 hour' AND subscriptions.mail_is_true(m)))
	 GROUP BY m.subscription_id
	UNION ALL
	SELECT s.id, 'paused_' || s.state_reason, s.state_since, NULL FROM subscriptions.subscriptions s
	 WHERE s.state = 'paused' AND s.state_reason IN ('charge_failed', 'not_delivered')
	   AND s.state_since > now() - interval '30 days'
$$;
"#;

pub(crate) fn with_admin(ddl: Ddl) -> Ddl {
    ddl.sql(TABLE_DDL)
        .index(
            "subscriptions.subscriptions_state_idx",
            "CREATE INDEX subscriptions_state_idx ON subscriptions.subscriptions (state, created_at DESC, id DESC)",
        )
        .index(
            "subscriptions.subscriptions_created_idx",
            "CREATE INDEX subscriptions_created_idx ON subscriptions.subscriptions (created_at DESC, id DESC)",
        )
        .index(
            "subscriptions.subscriptions_paused_idx",
            "CREATE INDEX subscriptions_paused_idx ON subscriptions.subscriptions (state_since) WHERE state = 'paused'",
        )
        .index(
            "subscriptions.subscriptions_next_idx",
            "CREATE INDEX subscriptions_next_idx ON subscriptions.subscriptions (next_delivery) WHERE state = 'active'",
        )
        .sql(FUNCTIONS_DDL)
}
