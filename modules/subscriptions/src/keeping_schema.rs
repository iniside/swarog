//! What a person changes about a subscription, and what `payments` is told of it.
//!
//! The row of the subscription decides. A change is written there under the person's lock and is complete with that:
//! `payments` only keeps a clock, which is told of it afterwards (`telling`), as often as it takes.
//!
//! - So a period is opened from the row, never from what the clock said: when it strikes, an active subscription whose
//!   `next_delivery` is at most the days of the notice ahead opens its next number, and any other strike opens nothing and
//!   sets `schedule_ask_at`. The numbers are counted here, one more than the last row of `periods`; those of
//!   the schedule can be ahead of them.
//! - Whoever opens a period writes the `next_delivery` after it (`day_following`) and sets `schedule_ask_at`, since the clock
//!   counts from its own days.
//! - Whoever sets `schedule_ask_at` raises `version`: a telling in flight clears the request otherwise.
//! - `wished_days` keeps the day of the month the person moved a delivery to. Without a row it is that of the first period.
//!   So a day that was cut to the end of a month does not stay cut. A delivery put off by at most the days of the notice, as
//!   after a pause, still counts as the one of its wished day (`day_following`).
//! - A period that is not closed is `open` or `skipped` until something of it is on its way: whoever opens its order gives it
//!   another word before that, under the person's lock. As long as it has one of the two, the person changes it here.
//! - A `skipped` one is closed on its day. A `skip_period` that is opened becomes one.
//! - `charge_from` is NULL while the person was not told the period as it is; it is not charged then.
//!   A total and a `charge_from` are written only while the contents they were asked and told for still hold.
//! - After a try that brought nothing the period is `open` again, so that the person can change it, the card first of all. Before
//!   the next one the state is read under the lock: of one that is paused or ended the period is closed.
//! - `told_total` is the total of the contents that were told: after a change it is not shown until the next telling.
//! - To choose the card that holds again is a change only while it is in the way (`method_unusable`): it can be good again.
//! - A pause and an end close the period that waits and give its day back to `next_delivery`, unless it was to be skipped.
//!
//! `schedule_ask_at` of a subscription that is not `starting` belongs to `take_tellings`.

use lifecycle::Ddl;

const TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS subscriptions.wished_days (
	subscription_id text    CONSTRAINT wished_days_pkey PRIMARY KEY REFERENCES subscriptions.subscriptions (id),
	day_of_month    integer NOT NULL CHECK (day_of_month BETWEEN 1 AND 31)
);
"#;

const READING_DDL: &str = r#"
-- The day p_months after the month of p_day, on p_wished or the last day of a shorter month.
CREATE OR REPLACE FUNCTION subscriptions.day_after(p_day date, p_months bigint, p_wished integer) RETURNS date
LANGUAGE sql IMMUTABLE AS $$
	SELECT least(m + p_wished - 1, (m + interval '1 month')::date - 1)
	  FROM (SELECT (date_trunc('month', p_day::timestamp) + make_interval(months => p_months::integer))::date AS m) month
$$;

-- The day of the delivery after the one of p_day, counted from the wished day p_day stands for: itself, or one it was put off
-- from by at most p_days_ahead days.
CREATE OR REPLACE FUNCTION subscriptions.day_following(p_day date, p_months bigint, p_wished integer, p_days_ahead integer)
RETURNS date LANGUAGE sql IMMUTABLE AS $$
	SELECT subscriptions.day_after(
		CASE WHEN subscriptions.day_after(p_day - p_days_ahead, 0, p_wished) BETWEEN p_day - p_days_ahead AND p_day
		     THEN p_day - p_days_ahead ELSE p_day END, p_months, p_wished)
$$;

CREATE OR REPLACE FUNCTION subscriptions.wished_day(p_id text) RETURNS integer LANGUAGE sql STABLE AS $$
	SELECT coalesce((SELECT day_of_month FROM subscriptions.wished_days WHERE subscription_id = p_id),
		(SELECT extract(day FROM day)::integer FROM subscriptions.periods WHERE (subscription_id, number) = (p_id, 1)))
$$;

-- Today, in the zone of the last period.
CREATE OR REPLACE FUNCTION subscriptions.today_of(p_id text) RETURNS date LANGUAGE sql STABLE AS $$
	SELECT (now() AT TIME ZONE zone)::date FROM subscriptions.periods
	 WHERE subscription_id = p_id ORDER BY number DESC LIMIT 1
$$;

-- The day a subscription that stood still goes on with: its next one, or the first after it that is not past, and never
-- sooner than it can be told.
CREATE OR REPLACE FUNCTION subscriptions.going_on_day(
	s subscriptions.subscriptions, p_today date, p_days_ahead integer
) RETURNS date LANGUAGE plpgsql STABLE AS $$
DECLARE
	v_day    date := s.next_delivery;
	v_wished integer := subscriptions.wished_day(s.id);
BEGIN
	WHILE v_day < p_today LOOP
		v_day := subscriptions.day_following(v_day, s.rhythm_months, v_wished, p_days_ahead);
	END LOOP;
	RETURN greatest(v_day, p_today + p_days_ahead);
END
$$;

-- The next delivery if the rhythm were p_months. Another rhythm counts from the last delivery, or, before the first one,
-- leaves the day.
CREATE OR REPLACE FUNCTION subscriptions.rhythm_day(
	s subscriptions.subscriptions, p_months bigint, p_today date, p_days_ahead integer
) RETURNS date LANGUAGE plpgsql STABLE AS $$
DECLARE
	v_day    date;
	v_wished integer := subscriptions.wished_day(s.id);
BEGIN
	IF p_months <> s.rhythm_months THEN
		SELECT day INTO v_day FROM subscriptions.periods
		 WHERE subscription_id = s.id AND state NOT IN ('paused', 'ended') ORDER BY number DESC LIMIT 1;
	END IF;
	IF v_day IS NULL THEN
		RETURN CASE s.state WHEN 'paused' THEN subscriptions.going_on_day(s, p_today, p_days_ahead)
		                    ELSE s.next_delivery END;
	END IF;
	LOOP
		v_day := subscriptions.day_following(v_day, p_months, v_wished, p_days_ahead);
		EXIT WHEN v_day >= p_today + p_days_ahead;
	END LOOP;
	RETURN v_day;
END
$$;

CREATE OR REPLACE FUNCTION subscriptions.shown_moment(p_at timestamptz) RETURNS text LANGUAGE sql STABLE AS $$
	SELECT to_char(p_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
$$;

CREATE OR REPLACE FUNCTION subscriptions.next_number(p_id text) RETURNS bigint LANGUAGE sql STABLE AS $$
	SELECT max(number) + 1 FROM subscriptions.periods WHERE subscription_id = p_id
$$;

-- Until when it can be taken up again: only what the person ended.
CREATE OR REPLACE FUNCTION subscriptions.take_up_until(s subscriptions.subscriptions, p_days integer)
RETURNS timestamptz LANGUAGE sql STABLE AS $$
	SELECT s.state_since + make_interval(days => p_days)
	 WHERE s.state = 'ended' AND s.state_reason = 'customer' AND s.state_since + make_interval(days => p_days) > now()
$$;

-- A subscription as its owner manages it.
CREATE OR REPLACE FUNCTION subscriptions.kept_subscription(
	s subscriptions.subscriptions, p_days_ahead integer, p_take_up integer
) RETURNS jsonb LANGUAGE sql STABLE AS $$
	SELECT jsonb_build_object(
		'subscription', subscriptions.shown_subscription(s) || jsonb_build_object('next_delivery',
			CASE WHEN s.state <> 'ended' THEN subscriptions.rhythm_day(s, s.rhythm_months, t.today, p_days_ahead) END),
		'version', s.version, 'created_at', subscriptions.shown_moment(s.created_at),
		'state_since', subscriptions.shown_moment(s.state_since), 'state_reason', s.state_reason,
		'take_up_until', subscriptions.shown_moment(subscriptions.take_up_until(s, p_take_up)),
		'open', (SELECT jsonb_build_object('number', p.number, 'day', p.day, 'skipped', p.state = 'skipped',
				'charging', p.state NOT IN ('open', 'skipped'), 'told', p.charge_from IS NOT NULL,
				'next_try', CASE WHEN (p.state, p.obstacle) = ('open', 'charge_declined')
				                 THEN subscriptions.shown_moment(p.next_at) END,
				'order_to_pay', (SELECT o.order_id FROM subscriptions.orders o
				                  WHERE (o.subscription_id, o.number, o.attempt) = (p.subscription_id, p.number, p.attempt)
				                    AND (p.state, p.obstacle) = ('charging', 'customer_needed')))
			FROM subscriptions.periods p WHERE p.subscription_id = s.id AND p.closed_at IS NULL),
		'next_number', n.number, 'next_skipped', s.skip_period IS NOT DISTINCT FROM n.number,
		'obstacle', coalesce(s.obstacle, (SELECT p.obstacle FROM subscriptions.periods p
			WHERE p.subscription_id = s.id AND p.closed_at IS NULL AND (p.state = 'open' OR p.obstacle = 'customer_needed'))),
		'skipped', s.skipped,
		'rhythm_days', (SELECT coalesce(jsonb_agg(jsonb_build_object('rhythm_months', m,
				'next_delivery', subscriptions.rhythm_day(s, m, t.today, p_days_ahead)) ORDER BY m), '[]')
			FROM unnest(ARRAY[1, 2, 3, 6]::bigint[]) m WHERE s.state <> 'ended'))
	  FROM (SELECT subscriptions.today_of(s.id) AS today) t, (SELECT subscriptions.next_number(s.id) AS number) n
$$;

-- The subscriptions of a person, or the one p_id. None once the account was deleted.
CREATE OR REPLACE FUNCTION subscriptions.subscriptions_of(
	p_user text, p_id text, p_days_ahead integer, p_take_up integer
) RETURNS jsonb LANGUAGE sql STABLE AS $$
	SELECT coalesce(jsonb_agg(subscriptions.kept_subscription(s, p_days_ahead, p_take_up)
	                          ORDER BY s.state = 'ended', s.created_at DESC, s.id), '[]')
	  FROM (SELECT * FROM subscriptions.subscriptions
	         WHERE user_id = p_user AND (p_id IS NULL OR id = p_id)
	           AND NOT EXISTS (SELECT 1 FROM subscriptions.purged_users WHERE user_id = p_user)
	         ORDER BY state = 'ended', created_at DESC, id LIMIT 100) s
$$;
"#;

const SHOWING_DDL: &str = r#"
-- A kept_subscription with whether its told_total is of what it holds now, the soonest day change_kept takes, and the days of
-- its moments in the zone of the last period. VOLATILE, so that it sees what the call that made the argument wrote.
CREATE OR REPLACE FUNCTION subscriptions.shown_to_person(p_kept jsonb, p_days_ahead integer) RETURNS jsonb
LANGUAGE sql VOLATILE AS $$
	SELECT p_kept || jsonb_build_object(
		'told_total_holds', coalesce((
			SELECT p.charge_from IS NOT NULL AND (p.quantity, p.delivery_method) = (s.quantity, s.delivery_method)
			  FROM subscriptions.periods p WHERE p.subscription_id = s.id AND p.told_total IS NOT NULL
			 ORDER BY p.number DESC LIMIT 1), false),
		'nearest_day', greatest(subscriptions.today_of(s.id) + p_days_ahead, (
			SELECT max(p.day) + 1 FROM subscriptions.periods p
			 WHERE p.subscription_id = s.id AND p.state NOT IN ('paused', 'ended'))),
		'take_up_until_day', ((p_kept ->> 'take_up_until')::timestamptz AT TIME ZONE z.zone)::date,
		'next_try_day', ((p_kept -> 'open' ->> 'next_try')::timestamptz AT TIME ZONE z.zone)::date)
	  FROM subscriptions.subscriptions s
	  CROSS JOIN LATERAL (SELECT zone FROM subscriptions.periods WHERE subscription_id = s.id ORDER BY number DESC LIMIT 1) z
	 WHERE s.id = p_kept -> 'subscription' ->> 'id'
$$;

CREATE OR REPLACE FUNCTION subscriptions.answer_shown(p_answer jsonb, p_days_ahead integer) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	IF p_answer ? 'kept' THEN
		RETURN jsonb_build_object('kept', subscriptions.shown_to_person(p_answer -> 'kept', p_days_ahead));
	END IF;
	RETURN p_answer;
END
$$;

CREATE OR REPLACE FUNCTION subscriptions.subscriptions_shown(
	p_user text, p_id text, p_days_ahead integer, p_take_up integer
) RETURNS jsonb LANGUAGE sql VOLATILE AS $$
	SELECT coalesce(jsonb_agg(subscriptions.shown_to_person(k.kept, p_days_ahead) ORDER BY k.place), '[]')
	  FROM jsonb_array_elements(subscriptions.subscriptions_of(p_user, p_id, p_days_ahead, p_take_up))
	       WITH ORDINALITY k(kept, place)
$$;
"#;

const CHANGING_DDL: &str = r#"
-- The subscription of the person, held with the person's lock; a row of NULLs when they have none of that id.
CREATE OR REPLACE FUNCTION subscriptions.hold_subscription(p_user text, p_id text) RETURNS subscriptions.subscriptions
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s subscriptions.subscriptions;
BEGIN
	PERFORM subscriptions.lock_user(p_user);
	SELECT * INTO s FROM subscriptions.subscriptions
	 WHERE id = p_id AND user_id = p_user
	   AND NOT EXISTS (SELECT 1 FROM subscriptions.purged_users WHERE user_id = p_user) FOR UPDATE;
	RETURN s;
END
$$;

-- Changes what p_wish names. p_version is the one the person saw.
CREATE OR REPLACE FUNCTION subscriptions.change_kept(
	p_user text, p_id text, p_version bigint, p_wish jsonb, p_days_ahead integer, p_most_days integer, p_take_up integer
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s          subscriptions.subscriptions := subscriptions.hold_subscription(p_user, p_id);
	w          subscriptions.subscriptions;
	v_today    date := subscriptions.today_of(p_id);
	v_day      date;
	v_stands   date;
	v_computed date;
	v_next     date;
	v_contents boolean;
	v_card     boolean;
BEGIN
	IF s.id IS NULL THEN
		RETURN jsonb_build_object('refused', 'no_such_subscription');
	ELSIF s.state IN ('starting', 'ended') THEN
		RETURN jsonb_build_object('refused', s.state);
	END IF;
	BEGIN
		v_day := (p_wish ->> 'next_day')::date;
	EXCEPTION WHEN datetime_field_overflow OR invalid_datetime_format THEN
		RETURN jsonb_build_object('refused', 'day_not_possible');
	END;
	w := jsonb_populate_record(s, p_wish - 'next_day');
	v_stands := subscriptions.rhythm_day(s, s.rhythm_months, v_today, p_days_ahead);
	v_computed := subscriptions.rhythm_day(s, w.rhythm_months, v_today, p_days_ahead);
	v_next := coalesce(v_day, v_computed);
	v_contents := (w.quantity, w.delivery_method, w.address_id)
		IS DISTINCT FROM (s.quantity, s.delivery_method, s.address_id);
	v_card := w.method_id IS DISTINCT FROM s.method_id OR (p_wish ? 'method_id' AND (s.obstacle = 'method_unusable' OR EXISTS (
		SELECT 1 FROM subscriptions.periods
		 WHERE subscription_id = p_id AND closed_at IS NULL AND (state, obstacle) = ('open', 'method_unusable'))) IS TRUE);
	IF NOT v_contents AND NOT v_card AND v_next = v_stands AND w.rhythm_months = s.rhythm_months THEN
		RETURN jsonb_build_object('kept', subscriptions.kept_subscription(s, p_days_ahead, p_take_up));
	ELSIF s.version <> p_version THEN
		RETURN jsonb_build_object('refused', 'changed_meanwhile');
	ELSIF EXISTS (SELECT 1 FROM subscriptions.periods
	               WHERE subscription_id = p_id AND closed_at IS NULL AND state NOT IN ('open', 'skipped')) THEN
		RETURN jsonb_build_object('refused', 'charge_on_its_way');
	END IF;
	IF v_next <> v_computed THEN
		IF v_next NOT BETWEEN v_today + p_days_ahead AND v_today + p_most_days
		   OR EXISTS (SELECT 1 FROM subscriptions.periods
		               WHERE subscription_id = p_id AND state NOT IN ('paused', 'ended') AND day >= v_next) THEN
			RETURN jsonb_build_object('refused', 'day_not_possible');
		END IF;
		INSERT INTO subscriptions.wished_days (subscription_id, day_of_month)
		VALUES (p_id, extract(day FROM v_next)::integer)
		ON CONFLICT (subscription_id) DO UPDATE SET day_of_month = EXCLUDED.day_of_month;
	END IF;
	IF v_contents THEN
		UPDATE subscriptions.periods
		   SET quantity = w.quantity, delivery_method = w.delivery_method, address_id = w.address_id, told_at = NULL,
		       charge_from = NULL, next_at = CASE state WHEN 'open' THEN now() ELSE next_at END
		 WHERE subscription_id = p_id AND closed_at IS NULL;
	END IF;
	IF v_card THEN
		UPDATE subscriptions.periods
		   SET next_at = now(), obstacle_since = CASE WHEN obstacle <> 'method_unusable' THEN obstacle_since END,
		       obstacle = nullif(obstacle, 'method_unusable')
		 WHERE subscription_id = p_id AND closed_at IS NULL AND state = 'open';
		IF s.obstacle = 'method_unusable' THEN
			w.obstacle := NULL;
			w.obstacle_since := NULL;
		END IF;
	END IF;
	UPDATE subscriptions.subscriptions
	   SET quantity = w.quantity, rhythm_months = w.rhythm_months, delivery_method = w.delivery_method,
	       address_id = w.address_id, method_id = w.method_id, obstacle = w.obstacle, obstacle_since = w.obstacle_since,
	       next_delivery = CASE WHEN v_next = v_stands THEN next_delivery ELSE v_next END,
	       skip_period = CASE WHEN v_next = v_stands THEN skip_period END,
	       version = version + 1, schedule_ask_at = now(), schedule_asks = 0
	 WHERE id = p_id RETURNING * INTO s;
	RETURN jsonb_build_object('kept', subscriptions.kept_subscription(s, p_days_ahead, p_take_up));
END
$$;

-- Marks the open or the next period as unwanted, or takes the mark off before its day.
CREATE OR REPLACE FUNCTION subscriptions.skip_delivery(
	p_user text, p_id text, p_number bigint, p_skip boolean, p_days_ahead integer, p_take_up integer
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s       subscriptions.subscriptions := subscriptions.hold_subscription(p_user, p_id);
	p       subscriptions.periods;
	v_today date := subscriptions.today_of(p_id);
	v_day   date;
	v_is    boolean;
BEGIN
	IF s.id IS NULL THEN
		RETURN jsonb_build_object('refused', 'no_such_subscription');
	ELSIF s.state <> 'active' THEN
		RETURN jsonb_build_object('refused', s.state);
	END IF;
	SELECT * INTO p FROM subscriptions.periods WHERE subscription_id = p_id AND closed_at IS NULL;
	IF p.number = p_number THEN
		IF p.state NOT IN ('open', 'skipped') THEN
			RETURN jsonb_build_object('refused', 'charge_on_its_way');
		END IF;
		v_day := p.day;
		v_is := p.state = 'skipped';
	ELSIF p_number = subscriptions.next_number(p_id) THEN
		v_day := s.next_delivery;
		v_is := s.skip_period IS NOT DISTINCT FROM p_number;
	ELSE
		RETURN jsonb_build_object('refused', 'delivery_passed');
	END IF;
	IF v_is <> p_skip THEN
		IF NOT p_skip AND v_day <= v_today THEN
			RETURN jsonb_build_object('refused', 'delivery_passed');
		END IF;
		UPDATE subscriptions.periods
		   SET state = CASE WHEN p_skip THEN 'skipped' ELSE 'open' END,
		       next_at = CASE WHEN p_skip THEN greatest(now(), day::timestamp AT TIME ZONE zone) ELSE now() END
		 WHERE subscription_id = p_id AND number = p_number;
		UPDATE subscriptions.subscriptions
		   SET version = version + 1,
		       skip_period = CASE WHEN p.number = p_number THEN skip_period WHEN p_skip THEN p_number END
		 WHERE id = p_id RETURNING * INTO s;
	END IF;
	RETURN jsonb_build_object('kept', subscriptions.kept_subscription(s, p_days_ahead, p_take_up));
END
$$;

-- Stops a subscription: p_state is paused or ended. Its period that waits is closed; one on its way goes on.
CREATE OR REPLACE FUNCTION subscriptions.stop_subscription(p_id text, p_state text, p_reason text)
RETURNS subscriptions.subscriptions LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s subscriptions.subscriptions;
	p subscriptions.periods;
BEGIN
	UPDATE subscriptions.periods
	   SET state = CASE state WHEN 'skipped' THEN state ELSE p_state END, state_reason = p_reason, closed_at = now()
	 WHERE subscription_id = p_id AND closed_at IS NULL AND state IN ('open', 'skipped') RETURNING * INTO p;
	UPDATE subscriptions.subscriptions
	   SET state = p_state, state_since = now(), state_reason = p_reason, state_by = NULL, version = version + 1,
	       next_delivery = CASE WHEN p.state = p_state THEN p.day ELSE next_delivery END,
	       skip_period = CASE WHEN p.state = p_state THEN NULL ELSE skip_period END,
	       skipped = skipped + CASE WHEN p.state = 'skipped' THEN 1 ELSE 0 END,
	       schedule_ask_at = now(), schedule_asks = 0
	 WHERE id = p_id RETURNING * INTO s;
	RETURN s;
END
$$;

-- Pauses, ends or resumes a subscription for its owner. One that ended is resumed within p_take_up days, if the person
-- has fewer than p_most others.
CREATE OR REPLACE FUNCTION subscriptions.set_state(
	p_user text, p_id text, p_state text, p_days_ahead integer, p_take_up integer, p_most bigint
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s     subscriptions.subscriptions := subscriptions.hold_subscription(p_user, p_id);
	v_day date;
BEGIN
	IF s.id IS NULL THEN
		RETURN jsonb_build_object('refused', 'no_such_subscription');
	ELSIF s.state = 'starting' THEN
		RETURN jsonb_build_object('refused', 'starting');
	ELSIF s.state <> p_state THEN
		IF s.state = 'ended' THEN
			IF p_state <> 'active' OR subscriptions.take_up_until(s, p_take_up) IS NULL THEN
				RETURN jsonb_build_object('refused', 'ended');
			ELSIF (SELECT count(*) FROM subscriptions.subscriptions WHERE user_id = p_user AND state <> 'ended')
			      >= p_most THEN
				RETURN jsonb_build_object('refused', 'too_many');
			END IF;
		END IF;
		IF p_state = 'active' THEN
			v_day := subscriptions.going_on_day(s, subscriptions.today_of(p_id), p_days_ahead);
			UPDATE subscriptions.subscriptions
			   SET state = p_state, state_since = now(), state_reason = 'customer', state_by = NULL,
			       version = version + 1, skip_period = CASE WHEN next_delivery = v_day THEN skip_period END,
			       next_delivery = v_day, skipped_in_row = 0, schedule_ask_at = now(), schedule_asks = 0
			 WHERE id = p_id RETURNING * INTO s;
		ELSE
			s := subscriptions.stop_subscription(p_id, p_state, 'customer');
		END IF;
	END IF;
	RETURN jsonb_build_object('kept', subscriptions.kept_subscription(s, p_days_ahead, p_take_up));
END
$$;

-- The account was deleted: its subscriptions end and what they keep of the person is emptied. `payments` hears of the
-- account itself. A period on its way keeps its state, and its order the address it was given.
CREATE OR REPLACE FUNCTION subscriptions.end_person(p_user text) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM subscriptions.purge_user(p_user);
	PERFORM subscriptions.stop_subscription(id, 'ended', 'account_deleted')
	   FROM subscriptions.subscriptions WHERE user_id = p_user AND state <> 'ended';
	UPDATE subscriptions.periods SET address_id = NULL, last_error = NULL
	 WHERE subscription_id IN (SELECT id FROM subscriptions.subscriptions WHERE user_id = p_user);
	UPDATE subscriptions.subscriptions
	   SET start_key = id, asked = NULL, consent_text = '', address_id = NULL, method_id = NULL, skip_period = NULL,
	       obstacle = NULL, obstacle_since = NULL, last_error = NULL, schedule_ask_at = NULL,
	       schedule_asking_until = NULL, version = version + 1
	 WHERE user_id = p_user;
END
$$;
"#;

const TELLING_DDL: &str = r#"
-- Takes up to p_most subscriptions whose schedule in payments is to be brought to what they are.
CREATE OR REPLACE FUNCTION subscriptions.take_tellings(p_most bigint, p_lease interval) RETURNS SETOF jsonb
LANGUAGE sql VOLATILE AS $$
	UPDATE subscriptions.subscriptions s
	   SET schedule_asking_until = now() + p_lease, schedule_asks = schedule_asks + 1
	  FROM (SELECT id FROM subscriptions.subscriptions
	         WHERE state <> 'starting' AND schedule_ask_at <= now()
	           AND (schedule_asking_until IS NULL OR schedule_asking_until <= now())
	         ORDER BY schedule_ask_at LIMIT p_most FOR UPDATE SKIP LOCKED) due
	 WHERE s.id = due.id
	RETURNING jsonb_build_object('id', s.id, 'version', s.version, 'state', s.state, 'schedule_ref', s.schedule_ref,
		'user_id', s.user_id, 'method_id', s.method_id, 'rhythm_months', s.rhythm_months,
		'next_delivery', s.next_delivery, 'next_number', subscriptions.next_number(s.id))
$$;

-- Payments gave no answer. The lease stays, so that a call that is still on its way does not come after a newer one.
CREATE OR REPLACE FUNCTION subscriptions.put_off_telling(p_id text, p_version bigint, p_error text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	UPDATE subscriptions.subscriptions
	   SET last_error = p_error,
	       schedule_ask_at = now() + least(interval '1 hour', interval '5 seconds' * power(2, least(schedule_asks, 12)))
	 WHERE id = p_id AND version = p_version
$$;
"#;

pub(crate) fn with_keeping(ddl: Ddl) -> Ddl {
    ddl.sql(TABLE_DDL)
        .sql(READING_DDL)
        .sql(SHOWING_DDL)
        .sql(CHANGING_DDL)
        .sql(TELLING_DDL)
}
