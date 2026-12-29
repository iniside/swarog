//! When a row of `subscriptions.mails` is still true, how a worker takes it, and the rows that nobody else writes.
//!
//! - The kinds are `started`, `coming`, `skipped`, `charge_failed`, `customer_needed`, `cannot_deliver`, `card_unusable`,
//!   `not_delivered`, `paused` and `ended`. `mail_is_true` decides whether one still holds, and
//!   answers NULL for a kind it does not know: a newer process has that mail.
//! - `started`, `paused` and `ended` are written in the transaction that gives the subscription the state, so a row is of the
//!   state that holds when `created_at` is `state_since`. Of a pause and an end of one reason at most one mail goes out in a day,
//!   however often the person changes their mind.
//! - `cannot_deliver` tells an obstacle of the open period, each once per period unless its mail was dropped. There is none for
//!   `email_not_verified`. `card_unusable` tells the obstacle of the subscription, with or without an open period; whichever of the
//!   two comes first tells that a card is gone.
//! - `not_delivered` tells of a period that an obstacle closed (`obstacles_schema`), and `paused` of the second one in a row.
//! - A mail that is no longer true, or a week old, gets `dropped_at`. One of the kind `coming` has no such age: its period waits
//!   for it.
//! - A worker takes a mail by `leased_until` and names that moment in all it writes. `next_at` is when a mail may be taken,
//!   `tries` how often it was, `last_error` why it did not go. No address is kept here.
//! - A `coming` mail nobody can get, as the person has no verified address, gives its period the obstacle `email_not_verified`
//!   until it is handed over.
//! - `mail_quota` counts the mails of the deployment's hour, which starts with its first mail. It belongs to no person.
//! - The functions with `_and_tell` do what the one they are named after does and write the mail of it. For a turn of a period
//!   those are `put_off_and_follow` (`put_off_and_note` in `admin_schema`) and `end_try_and_follow` in `obstacles_schema`.

use lifecycle::Ddl;

const TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS subscriptions.mail_quota (
	id                boolean     CONSTRAINT mail_quota_pkey PRIMARY KEY CHECK (id),
	window_started_at timestamptz NOT NULL,
	mails             integer     NOT NULL
);
"#;

const WRITING_DDL: &str = r#"
-- Tells of the pause or the end this transaction made. The caller holds the person's lock.
CREATE OR REPLACE FUNCTION subscriptions.write_state_mail(p_id text) RETURNS void LANGUAGE sql VOLATILE AS $$
	INSERT INTO subscriptions.mails (subscription_id, kind, telling, facts)
	SELECT s.id, s.state, s.version, jsonb_build_object('reason', s.state_reason)
	  FROM subscriptions.subscriptions s
	 WHERE s.id = p_id AND s.state IN ('paused', 'ended') AND s.state_since = now()
	   AND NOT EXISTS (SELECT 1 FROM subscriptions.mails m
	                    WHERE m.subscription_id = s.id AND m.kind = s.state AND m.facts ->> 'reason' = s.state_reason
	                      AND m.sent_at > now() - interval '1 day')
$$;

-- Whether a mail said, or is about to say, that the card is gone since it is.
CREATE OR REPLACE FUNCTION subscriptions.card_told(p_id text) RETURNS boolean LANGUAGE sql STABLE AS $$
	SELECT EXISTS (SELECT 1 FROM subscriptions.subscriptions s JOIN subscriptions.mails m ON m.subscription_id = s.id
	                WHERE s.id = p_id AND s.obstacle = 'method_unusable' AND m.kind = 'card_unusable'
	                  AND m.created_at >= s.obstacle_since AND m.dropped_at IS NULL)
	    OR EXISTS (SELECT 1 FROM subscriptions.periods p JOIN subscriptions.mails m
	                    ON (m.subscription_id, m.kind, m.period) = (p.subscription_id, 'cannot_deliver', p.number)
	                WHERE p.subscription_id = p_id AND p.closed_at IS NULL AND p.obstacle = 'method_unusable'
	                  AND m.facts ->> 'obstacle' = p.obstacle AND m.created_at >= p.obstacle_since AND m.dropped_at IS NULL)
$$;

-- Tells that the card of an active subscription is gone, unless it was told. The caller holds the person's lock.
CREATE OR REPLACE FUNCTION subscriptions.tell_card(p_id text) RETURNS void LANGUAGE sql VOLATILE AS $$
	INSERT INTO subscriptions.mails (subscription_id, kind, telling, facts)
	SELECT s.id, 'card_unusable', s.version, '{}'::jsonb FROM subscriptions.subscriptions s
	 WHERE s.id = p_id AND (s.state, s.obstacle) = ('active', 'method_unusable') AND NOT subscriptions.card_told(p_id)
	ON CONFLICT ON CONSTRAINT mails_once_key DO NOTHING
$$;

-- Tells what is in the way of the open period, unless it was told. The caller holds the person's lock.
CREATE OR REPLACE FUNCTION subscriptions.tell_obstacle(p_id text, p_number bigint) RETURNS void
LANGUAGE sql VOLATILE AS $$
	INSERT INTO subscriptions.mails (subscription_id, kind, period, telling, facts)
	SELECT p_id, 'cannot_deliver', p_number, count(m.id) + 1, jsonb_build_object('day', p.day, 'obstacle', p.obstacle)
	  FROM subscriptions.periods p
	  LEFT JOIN subscriptions.mails m ON (m.subscription_id, m.kind, m.period) = (p.subscription_id, 'cannot_deliver', p.number)
	 WHERE (p.subscription_id, p.number) = (p_id, p_number) AND p.state = 'open' AND p.closed_at IS NULL
	   AND p.obstacle NOT IN ('email_not_verified', 'charge_declined', 'customer_needed')
	   AND (p.obstacle <> 'method_unusable' OR NOT subscriptions.card_told(p_id))
	 GROUP BY p.day, p.obstacle
	HAVING count(*) FILTER (WHERE m.facts ->> 'obstacle' = p.obstacle AND m.dropped_at IS NULL) = 0
$$;

CREATE OR REPLACE FUNCTION subscriptions.settle_start_and_tell(p_id text, p_next date, p_days_ahead integer, p_refused text)
RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_answer jsonb := subscriptions.settle_start(p_id, p_next, p_days_ahead, p_refused);
BEGIN
	INSERT INTO subscriptions.mails (subscription_id, kind, period, facts)
	SELECT s.id, 'started', 1, jsonb_build_object('total', p.told_total, 'currency', p.currency)
	  FROM subscriptions.subscriptions s JOIN subscriptions.periods p ON (p.subscription_id, p.number) = (s.id, 1)
	 WHERE s.id = p_id AND s.state = 'active' AND s.state_since = now()
	ON CONFLICT ON CONSTRAINT mails_once_key DO NOTHING;
	RETURN v_answer;
END
$$;

CREATE OR REPLACE FUNCTION subscriptions.set_state_and_tell(
	p_user text, p_id text, p_state text, p_days_ahead integer, p_take_up integer, p_most bigint
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_answer jsonb := subscriptions.set_state(p_user, p_id, p_state, p_days_ahead, p_take_up, p_most);
BEGIN
	IF v_answer ? 'kept' THEN
		PERFORM subscriptions.write_state_mail(p_id);
	END IF;
	RETURN v_answer;
END
$$;
"#;

const SENDING_DDL: &str = r#"
-- Whether a mail that was not sent still says what is true. NULL for an unknown kind.
CREATE OR REPLACE FUNCTION subscriptions.mail_is_true(m subscriptions.mails) RETURNS boolean LANGUAGE sql STABLE AS $$
	SELECT CASE WHEN m.kind NOT IN ('started', 'coming', 'skipped', 'charge_failed', 'customer_needed', 'cannot_deliver',
	                                'card_unusable', 'not_delivered', 'paused', 'ended') THEN NULL
	ELSE EXISTS (
		SELECT 1 FROM subscriptions.subscriptions s
		  LEFT JOIN subscriptions.periods p ON (p.subscription_id, p.number) = (s.id, m.period) AND p.closed_at IS NULL
		 WHERE s.id = m.subscription_id AND (m.kind = 'coming' OR m.created_at > now() - interval '7 days')
		   AND NOT EXISTS (SELECT 1 FROM subscriptions.purged_users u WHERE u.user_id = s.user_id)
		   AND s.state = CASE WHEN m.kind IN ('paused', 'ended') THEN m.kind ELSE 'active' END
		   AND CASE m.kind
			WHEN 'skipped' THEN true
			WHEN 'not_delivered' THEN true
			WHEN 'card_unusable' THEN s.obstacle = 'method_unusable' AND m.created_at >= s.obstacle_since
			WHEN 'coming' THEN p.state = 'open' AND p.told_at IS NOT NULL AND p.tellings = m.telling AND p.charge_from IS NULL
			WHEN 'charge_failed' THEN p.state = 'open' AND p.attempt = m.telling + 1 AND p.obstacle = 'charge_declined'
				AND subscriptions.shown_moment(p.next_at) = m.facts ->> 'next_try'
			WHEN 'customer_needed' THEN p.state = 'charging' AND p.attempt = m.telling AND p.obstacle = 'customer_needed'
			WHEN 'cannot_deliver' THEN p.state = 'open' AND p.obstacle = m.facts ->> 'obstacle'
			ELSE m.created_at = s.state_since
		END)
	END
$$;

-- Drops up to p_most of the mails that are due and no longer true.
CREATE OR REPLACE FUNCTION subscriptions.drop_false_mails(p_most bigint) RETURNS void LANGUAGE sql VOLATILE AS $$
	UPDATE subscriptions.mails SET dropped_at = now()
	 WHERE id IN (SELECT m.id FROM subscriptions.mails m
	               WHERE m.sent_at IS NULL AND m.dropped_at IS NULL AND m.next_at <= now()
	                 AND (m.leased_until IS NULL OR m.leased_until <= now()) AND NOT subscriptions.mail_is_true(m)
	               ORDER BY m.next_at LIMIT p_most FOR UPDATE SKIP LOCKED)
$$;

-- Takes the mail of p_kinds that is due the longest for p_lease; none while the deployment has sent p_per_hour in this hour.
CREATE OR REPLACE FUNCTION subscriptions.take_mail(p_kinds text[], p_lease interval, p_per_hour integer) RETURNS SETOF jsonb
LANGUAGE sql VOLATILE AS $$
	WITH due AS (
		SELECT id FROM subscriptions.mails
		 WHERE sent_at IS NULL AND dropped_at IS NULL AND next_at <= now() AND kind = ANY (p_kinds)
		   AND (leased_until IS NULL OR leased_until <= now())
		   AND NOT EXISTS (SELECT 1 FROM subscriptions.mail_quota
		                    WHERE mails >= p_per_hour AND window_started_at > now() - interval '1 hour')
		 ORDER BY next_at, created_at, id LIMIT 1 FOR UPDATE SKIP LOCKED
	), taken AS (
		UPDATE subscriptions.mails m SET leased_until = now() + p_lease, tries = m.tries + 1
		  FROM due WHERE m.id = due.id
		RETURNING m.*
	)
	SELECT jsonb_build_object('id', m.id, 'lease', m.leased_until, 'kind', m.kind, 'user_id', s.user_id,
		'product_id', s.product_id, 'language', s.language)
	  FROM taken m JOIN subscriptions.subscriptions s ON s.id = m.subscription_id
$$;

-- Ends the lease of a mail that did not go, with a pause that doubles from a minute to p_longest. p_no_address is whether the
-- person has no verified address.
CREATE OR REPLACE FUNCTION subscriptions.delay_mail(
	p_mail text, p_lease timestamptz, p_longest interval, p_error text, p_no_address boolean
) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	m subscriptions.mails;
BEGIN
	PERFORM subscriptions.lock_user(s.user_id)
	   FROM subscriptions.mails w JOIN subscriptions.subscriptions s ON s.id = w.subscription_id WHERE w.id = p_mail;
	UPDATE subscriptions.mails
	   SET leased_until = NULL, last_error = p_error,
	       next_at = now() + least(p_longest, interval '1 minute' * power(2, least(tries - 1, 20)))
	 WHERE id = p_mail AND leased_until = p_lease AND sent_at IS NULL RETURNING * INTO m;
	IF p_no_address AND m.kind = 'coming' AND subscriptions.mail_is_true(m) THEN
		UPDATE subscriptions.periods
		   SET obstacle = 'email_not_verified',
		       obstacle_since = CASE WHEN obstacle = 'email_not_verified' THEN obstacle_since ELSE now() END
		 WHERE (subscription_id, number) = (m.subscription_id, m.period);
	END IF;
END
$$;

-- Marks a mail as handed over and answers what it says, as that is now; NULL when somebody else has it or it is not true any
-- more, and then it is dropped. The caller hands it over in the same transaction.
CREATE OR REPLACE FUNCTION subscriptions.write_out_mail(
	p_mail text, p_lease timestamptz, p_days_ahead integer, p_take_up integer
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	m       subscriptions.mails;
	s       subscriptions.subscriptions;
	p       subscriptions.periods;
	v_holds boolean;
	v_zone  text;
BEGIN
	PERFORM subscriptions.lock_user(o.user_id)
	   FROM subscriptions.mails w JOIN subscriptions.subscriptions o ON o.id = w.subscription_id WHERE w.id = p_mail;
	SELECT * INTO m FROM subscriptions.mails
	 WHERE id = p_mail AND leased_until = p_lease AND sent_at IS NULL AND dropped_at IS NULL FOR UPDATE;
	IF NOT FOUND THEN
		RETURN NULL;
	END IF;
	v_holds := subscriptions.mail_is_true(m);
	IF v_holds IS NOT TRUE THEN
		UPDATE subscriptions.mails SET dropped_at = now(), leased_until = NULL WHERE id = p_mail AND NOT v_holds;
		RETURN NULL;
	END IF;
	PERFORM subscriptions.mail_handed_over(p_mail, p_days_ahead);
	IF m.kind = 'coming' THEN
		UPDATE subscriptions.periods SET obstacle = NULL, obstacle_since = NULL
		 WHERE (subscription_id, number) = (m.subscription_id, m.period) AND obstacle = 'email_not_verified';
	END IF;
	SELECT * INTO s FROM subscriptions.subscriptions WHERE id = m.subscription_id;
	SELECT * INTO p FROM subscriptions.periods WHERE (subscription_id, number) = (m.subscription_id, m.period);
	SELECT zone INTO v_zone FROM subscriptions.periods WHERE subscription_id = s.id ORDER BY number DESC LIMIT 1;
	RETURN m.facts || jsonb_build_object('kind', m.kind, 'quantity', coalesce(p.quantity, s.quantity),
		'rhythm_months', s.rhythm_months, 'delivery_method', coalesce(p.delivery_method, s.delivery_method),
		'next_day', CASE WHEN m.kind = 'charge_failed' THEN (p.next_at AT TIME ZONE v_zone)::date
		                 WHEN s.skip_period IS NULL THEN s.next_delivery END,
		'take_up_day', (subscriptions.take_up_until(s, p_take_up) AT TIME ZONE v_zone)::date,
		'charging_day', (SELECT c.day FROM subscriptions.periods c
			JOIN subscriptions.orders o ON (o.subscription_id, o.number, o.attempt) = (c.subscription_id, c.number, c.attempt)
			WHERE c.subscription_id = s.id AND c.state = 'charging' AND o.charging_since IS NOT NULL))
		-- One that is handed over late is charged later than on its planned day.
		|| CASE m.kind WHEN 'coming' THEN jsonb_build_object('day', (p.charge_from AT TIME ZONE v_zone)::date) ELSE '{}' END;
END
$$;

-- Counts one mail of the deployment's hour; NULL when p_per_hour are counted already.
CREATE OR REPLACE FUNCTION subscriptions.count_mail(p_per_hour integer) RETURNS integer LANGUAGE sql VOLATILE AS $$
	INSERT INTO subscriptions.mail_quota AS q (id, window_started_at, mails) VALUES (true, now(), 1)
	ON CONFLICT (id) DO UPDATE
	   SET mails = CASE WHEN q.window_started_at <= now() - interval '1 hour' THEN 1 ELSE q.mails + 1 END,
	       window_started_at = CASE WHEN q.window_started_at <= now() - interval '1 hour' THEN now()
	                                ELSE q.window_started_at END
	 WHERE q.mails < p_per_hour OR q.window_started_at <= now() - interval '1 hour'
	RETURNING mails
$$;
"#;

pub(crate) fn with_mails(ddl: Ddl) -> Ddl {
    ddl.sql(TABLE_DDL).sql(WRITING_DDL).sql(SENDING_DDL)
}
