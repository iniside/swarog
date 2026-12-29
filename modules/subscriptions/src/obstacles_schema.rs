//! How what is in the way of a delivery ends.
//!
//! - An obstacle of a period is looked at again each day. When one has stood for a week the period is closed as `skipped` with the
//!   obstacle as its reason; nothing was charged, since only a period that is `open`, whose last order was given up, is closed. The
//!   second one in a row (`skipped_in_row`) pauses the subscription for `not_delivered`. A failed charge has rules of its own
//!   (`periods_schema`).
//! - Only the turn that found the obstacle closes: a change of the person meanwhile gives the period another look.
//! - A card that is gone is the `obstacle` of the subscription as well, from the moment `payments` tells of it or a period finds
//!   it. `payments` decides: whoever hears of a card sets `schedule_ask_at`, and the telling answers whether the schedule has a
//!   method that can be charged. A schedule without one tells no period, so meanwhile the periods are opened from here
//!   (`periods_without_card`), and end as those with any other obstacle.
//!
//! The functions of a turn take the person's lock and name its lease, as those of `periods_schema`.

use lifecycle::Ddl;

const OBSTACLES_DDL: &str = r#"
-- Closes the period when its obstacle has stood for a week, and pauses after the second one in a row.
CREATE OR REPLACE FUNCTION subscriptions.skip_hindered(p_id text, p_number bigint) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s subscriptions.subscriptions;
	p subscriptions.periods;
BEGIN
	UPDATE subscriptions.periods
	   SET state = 'skipped', state_reason = obstacle, closed_at = now(), leased_until = NULL
	 WHERE (subscription_id, number) = (p_id, p_number) AND state = 'open' AND closed_at IS NULL
	   AND obstacle NOT IN ('charge_declined', 'customer_needed') AND obstacle_since <= now() - interval '7 days'
	   AND EXISTS (SELECT 1 FROM subscriptions.subscriptions WHERE id = p_id AND state = 'active')
	RETURNING * INTO p;
	IF NOT FOUND THEN
		RETURN;
	END IF;
	UPDATE subscriptions.subscriptions
	   SET skipped = skipped + 1, skipped_in_row = skipped_in_row + 1, version = version + 1
	 WHERE id = p_id RETURNING * INTO s;
	IF s.skipped_in_row >= 2 THEN
		PERFORM subscriptions.stop_subscription(p_id, 'paused', 'not_delivered');
	END IF;
	INSERT INTO subscriptions.mails (subscription_id, kind, period, facts)
	VALUES (p_id, CASE WHEN s.skipped_in_row >= 2 THEN 'paused' ELSE 'not_delivered' END, p_number,
		jsonb_build_object('day', p.day, 'reason', 'not_delivered', 'obstacle', p.obstacle));
END
$$;

-- What follows from the obstacle a turn left behind. The caller holds the person's lock.
CREATE OR REPLACE FUNCTION subscriptions.follow_obstacle(p_id text, p_number bigint) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM subscriptions.skip_hindered(p_id, p_number);
	PERFORM subscriptions.tell_obstacle(p_id, p_number);
	UPDATE subscriptions.subscriptions s SET version = version + 1, schedule_ask_at = now(), schedule_asks = 0
	 WHERE id = p_id AND state = 'active' AND obstacle IS DISTINCT FROM 'method_unusable'
	   AND EXISTS (SELECT 1 FROM subscriptions.periods
	                WHERE (subscription_id, number, state, obstacle) = (p_id, p_number, 'open', 'method_unusable'));
END
$$;

-- `put_off_period` with what follows from the obstacle. An error is no look at the obstacle that stands.
CREATE OR REPLACE FUNCTION subscriptions.leave_period(
	p_id text, p_number bigint, p_lease timestamptz, p_after interval, p_obstacle text, p_error text
) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_looked boolean;
BEGIN
	PERFORM subscriptions.lock_user(user_id) FROM subscriptions.subscriptions WHERE id = p_id;
	v_looked := p_error IS NULL AND EXISTS (SELECT 1 FROM subscriptions.periods
		WHERE (subscription_id, number) = (p_id, p_number) AND leased_until = p_lease AND next_at = p_lease);
	PERFORM subscriptions.put_off_period(p_id, p_number, p_lease, p_after, p_obstacle, p_error);
	IF v_looked THEN
		PERFORM subscriptions.follow_obstacle(p_id, p_number);
	END IF;
END
$$;

-- `end_try` with what follows from the obstacle.
CREATE OR REPLACE FUNCTION subscriptions.leave_try(
	p_id text, p_number bigint, p_lease timestamptz, p_outcome text, p_obstacle text, p_after interval, p_tell_anew boolean,
	p_days_ahead integer
) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_mine boolean;
BEGIN
	PERFORM subscriptions.lock_user(user_id) FROM subscriptions.subscriptions WHERE id = p_id;
	v_mine := EXISTS (SELECT 1 FROM subscriptions.periods
		WHERE (subscription_id, number) = (p_id, p_number) AND leased_until = p_lease);
	PERFORM subscriptions.end_try(p_id, p_number, p_lease, p_outcome, p_obstacle, p_after, p_tell_anew, p_days_ahead);
	IF v_mine THEN
		PERFORM subscriptions.follow_obstacle(p_id, p_number);
	END IF;
END
$$;

-- What `payments` told of a method: its subscriptions ask how their schedules stand.
CREATE OR REPLACE FUNCTION subscriptions.ask_about_method(p_user text, p_method text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT subscriptions.lock_user(p_user);
	UPDATE subscriptions.subscriptions SET version = version + 1, schedule_ask_at = now(), schedule_asks = 0
	 WHERE user_id = p_user AND method_id = p_method AND state IN ('active', 'paused')
$$;

-- What became of a telling of the row at p_version; a row changed since is told again. 'told', 'method_usable' or
-- 'method_unusable' when the schedule showed which, or 'schedule_ended', after which it gets a schedule under a new reference.
CREATE OR REPLACE FUNCTION subscriptions.settle_told(p_id text, p_version bigint, p_outcome text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_was text;
BEGIN
	PERFORM subscriptions.lock_user(user_id) FROM subscriptions.subscriptions WHERE id = p_id;
	UPDATE subscriptions.subscriptions SET schedule_asking_until = NULL WHERE id = p_id;
	SELECT obstacle INTO v_was FROM subscriptions.subscriptions WHERE id = p_id AND version = p_version;
	IF NOT FOUND THEN
		RETURN;
	END IF;
	UPDATE subscriptions.subscriptions
	   SET schedule_asks = 0, last_error = NULL,
	       schedule_ask_at = CASE p_outcome WHEN 'schedule_ended' THEN now() END,
	       schedule_ref = CASE p_outcome WHEN 'schedule_ended' THEN gen_random_uuid()::text ELSE schedule_ref END,
	       obstacle = CASE p_outcome WHEN 'method_unusable' THEN p_outcome WHEN 'method_usable' THEN NULL ELSE obstacle END,
	       obstacle_since = CASE p_outcome
	           WHEN 'method_unusable' THEN CASE WHEN v_was = p_outcome THEN obstacle_since ELSE now() END
	           WHEN 'method_usable' THEN NULL ELSE obstacle_since END
	 WHERE id = p_id;
	IF p_outcome = 'method_unusable' THEN
		PERFORM subscriptions.tell_card(p_id);
	ELSIF p_outcome = 'method_usable' AND v_was = 'method_unusable' THEN
		UPDATE subscriptions.periods SET next_at = now()
		 WHERE subscription_id = p_id AND closed_at IS NULL AND (state, obstacle) = ('open', 'method_unusable');
	END IF;
END
$$;

-- The schedules, with the zone of their days, of up to p_most subscriptions without a card whose next delivery is near.
CREATE OR REPLACE FUNCTION subscriptions.periods_without_card(p_days_ahead integer, p_most bigint)
RETURNS TABLE (schedule_ref text, zone text) LANGUAGE sql STABLE AS $$
	SELECT s.schedule_ref, (SELECT p.zone FROM subscriptions.periods p WHERE p.subscription_id = s.id ORDER BY number DESC LIMIT 1)
	  FROM subscriptions.subscriptions s
	 WHERE (s.state, s.obstacle) = ('active', 'method_unusable') AND s.next_delivery <= current_date + p_days_ahead + 1
	   AND s.next_delivery <= subscriptions.today_of(s.id) + p_days_ahead
	 ORDER BY s.next_delivery LIMIT p_most
$$;
"#;

pub(crate) fn with_obstacles(ddl: Ddl) -> Ddl {
    ddl.sql(OBSTACLES_DDL).index(
        "subscriptions.subscriptions_hindered_idx",
        "CREATE INDEX subscriptions_hindered_idx ON subscriptions.subscriptions (next_delivery) \
          WHERE state = 'active' AND obstacle IS NOT NULL",
    )
}
