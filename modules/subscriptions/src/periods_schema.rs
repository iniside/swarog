//! How a period comes to its paid order.
//!
//! **What decides.** The row of the period says how far it is, and `attempt` which order is tried: the key of the order is made
//! of the subscription, the number and the attempt, and `store` makes one order per key and one charge per order. So a call
//! whose answer was lost is repeated and ends in the same order and the same charge.
//!
//! - `open` becomes `charging` before its order is asked for. `orders` keeps the order of each attempt. One with `give_up` is
//!   never charged; that is decided under the person's lock, together with whether the subscription is still active, right before
//!   the charge is asked for. `charging_since` is there while `store` says that the charge stands: until then a pause or an end
//!   has the order given up at the next turn, whether or not the request had been sent, and later the charge goes on.
//! - What a worker read when it took the period can be changed until the period is `charging`: `begin_charging` begins only if
//!   the period is chargeable as it was read and the card is still the one that was checked.
//! - `charging` ends in `paid`, or the period is `open` again with the next attempt, once `store` says that no charge or
//!   checkout can pay the order of the last one any more. When the subscription is no longer active the period is closed instead.
//! - `outcome` of an order is `paid` or why it was not: `declined_` and the reason of the bank, `unpaid_by_hand`, an
//!   obstacle, `stopped`, `told_anew`, `unpaid`.
//! - The first two are failed tries (`failed_tries`), and leave the obstacle `charge_declined`. The next try is 3 days after
//!   the first one and 4 after the second, or as soon as the person takes another card. The third one of a period pauses the
//!   subscription for `charge_failed` and closes the period, whichever cards were tried.
//! - `obstacle_since` stays through the tries that end with the same obstacle, so it tells how long that has been in the way.
//! - A delivery that was late, and the next one, are at least half a rhythm apart: a nearer day is passed over and told
//!   (`keep_apart`). A day the person moved it to is measured from the planned day of the late one, so it stays after a
//!   delivery in time, and can be passed over after one that came late.
//! - With the obstacle `customer_needed` the order waits to be paid by hand, and the period is `charging`. No other try has it:
//!   `end_try` tells by it an order that ran out so from one that was never charged.
//! - A worker takes a period by `leased_until` and names that moment in all it writes, so one whose lease was taken over writes
//!   nothing. It sets `next_at` only while that is still the end of its lease: a change of the person makes the period due
//!   meanwhile.
//! - `mails` has one row per mail, once per subscription, kind, period and telling, with what its text names in `facts`. One of
//!   the kind `coming` holds while its period is `open`, its `telling` is the last one and `told_at` is there. It makes the
//!   period chargeable only when it was handed over (`mail_handed_over`). `skipped` tells of a day that is passed over: of a
//!   period that came due while an earlier one was open, or of one too near after the period it names.
//! - Of a try the `telling` is its attempt. `charge_failed` names the `next_try` and holds while the period is `open` with the
//!   next attempt. `customer_needed` names the order to be paid and holds while the period is `charging` with that attempt and
//!   that obstacle. `paused` after the third try holds while the subscription is paused for its `reason`.

use lifecycle::Ddl;

const TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS subscriptions.orders (
	subscription_id text        NOT NULL,
	number          bigint      NOT NULL,
	attempt         bigint      NOT NULL,
	order_id        text        NOT NULL,
	total           bigint      NOT NULL,
	currency        text        NOT NULL,
	give_up         text,
	charging_since  timestamptz,
	outcome         text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	ended_at        timestamptz,
	CONSTRAINT orders_pkey PRIMARY KEY (subscription_id, number, attempt),
	CONSTRAINT orders_order_id_key UNIQUE (order_id),
	CONSTRAINT orders_period_fkey FOREIGN KEY (subscription_id, number)
		REFERENCES subscriptions.periods (subscription_id, number)
);

CREATE TABLE IF NOT EXISTS subscriptions.mails (
	id              text        CONSTRAINT mails_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	subscription_id text        NOT NULL REFERENCES subscriptions.subscriptions (id),
	kind            text        NOT NULL,
	period          bigint      NOT NULL DEFAULT 0,
	telling         bigint      NOT NULL DEFAULT 0,
	facts           jsonb       NOT NULL,
	created_at      timestamptz NOT NULL DEFAULT now(),
	next_at         timestamptz NOT NULL DEFAULT now(),
	leased_until    timestamptz,
	tries           integer     NOT NULL DEFAULT 0,
	last_error      text,
	sent_at         timestamptz,
	dropped_at      timestamptz,
	CONSTRAINT mails_once_key UNIQUE (subscription_id, kind, period, telling)
);
"#;

const OPENING_DDL: &str = r#"
-- Closes the period the person skipped, once its day is there. The caller holds the person's lock.
CREATE OR REPLACE FUNCTION subscriptions.close_skipped(p_id text) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	UPDATE subscriptions.periods SET closed_at = now(), state_reason = 'customer', leased_until = NULL
	 WHERE subscription_id = p_id AND closed_at IS NULL AND state = 'skipped'
	   AND day <= (now() AT TIME ZONE zone)::date;
	IF FOUND THEN
		UPDATE subscriptions.subscriptions SET skipped = skipped + 1 WHERE id = p_id;
	END IF;
END
$$;

-- Passes over the next delivery while it is nearer than half a rhythm to the period p_number, which was planned for p_planned and
-- comes on p_real. The caller holds the person's lock.
CREATE OR REPLACE FUNCTION subscriptions.keep_apart(
	p_id text, p_number bigint, p_planned date, p_real date, p_days_ahead integer
) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s      subscriptions.subscriptions;
	v_next date;
	v_half numeric;
BEGIN
	SELECT * INTO s FROM subscriptions.subscriptions WHERE id = p_id;
	v_half := least(s.next_delivery - p_planned, 30 * s.rhythm_months) / 2.0;
	WHILE s.next_delivery - p_real < v_half LOOP
		v_next := subscriptions.day_following(s.next_delivery, s.rhythm_months, subscriptions.wished_day(p_id), p_days_ahead);
		INSERT INTO subscriptions.mails (subscription_id, kind, period, telling, facts)
		SELECT p_id, 'skipped', p_number, count(*), jsonb_build_object('day', s.next_delivery, 'next_delivery', v_next)
		  FROM subscriptions.mails WHERE (subscription_id, kind, period) = (p_id, 'skipped', p_number);
		UPDATE subscriptions.subscriptions
		   SET next_delivery = v_next, skip_period = NULL, skipped = skipped + 1, version = version + 1,
		       schedule_ask_at = now(), schedule_asks = 0
		 WHERE id = p_id RETURNING * INTO s;
	END LOOP;
END
$$;

-- The clock of a subscription struck: opens its next period if its delivery is near, and has the clock set to the one after
-- it. Of several days that passed the last one is opened and the others are counted.
CREATE OR REPLACE FUNCTION subscriptions.open_period(p_schedule_ref text, p_zone text, p_days_ahead integer) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s         subscriptions.subscriptions;
	v_near    date := (now() AT TIME ZONE p_zone)::date + p_days_ahead;
	v_number  bigint;
	v_wished  integer;
	v_day     date;
	v_next    date;
	v_missed  bigint := 0;
	v_busy    boolean;
	v_skipped boolean;
BEGIN
	PERFORM subscriptions.lock_user(user_id) FROM subscriptions.subscriptions WHERE schedule_ref = p_schedule_ref;
	SELECT * INTO s FROM subscriptions.subscriptions WHERE schedule_ref = p_schedule_ref FOR UPDATE;
	IF NOT FOUND OR s.state = 'starting' THEN
		RETURN;
	END IF;
	IF s.state = 'active' AND s.next_delivery <= v_near THEN
		PERFORM subscriptions.close_skipped(s.id);
		v_number := subscriptions.next_number(s.id);
		v_wished := subscriptions.wished_day(s.id);
		v_day := s.next_delivery;
		LOOP
			v_next := subscriptions.day_following(v_day, s.rhythm_months, v_wished, p_days_ahead);
			EXIT WHEN v_next > v_near;
			v_day := v_next;
			v_missed := v_missed + 1;
		END LOOP;
		v_busy := EXISTS (SELECT 1 FROM subscriptions.periods WHERE subscription_id = s.id AND closed_at IS NULL);
		-- The person skipped the first of the days that passed, not the one that is opened.
		v_skipped := v_busy OR (s.skip_period IS NOT DISTINCT FROM v_number AND v_missed = 0);
		INSERT INTO subscriptions.periods (subscription_id, number, day, zone, state, state_reason, quantity,
			delivery_method, address_id, next_at, closed_at)
		VALUES (s.id, v_number, v_near, p_zone, CASE WHEN v_skipped THEN 'skipped' ELSE 'open' END,
			CASE WHEN v_busy THEN 'earlier_open' END, s.quantity, s.delivery_method, s.address_id,
			CASE WHEN v_skipped THEN v_near::timestamp AT TIME ZONE p_zone ELSE now() END,
			CASE WHEN v_busy THEN now() END);
		IF v_busy THEN
			INSERT INTO subscriptions.mails (subscription_id, kind, period, facts)
			VALUES (s.id, 'skipped', v_number, jsonb_build_object('day', v_near, 'next_delivery', v_next));
		END IF;
		UPDATE subscriptions.subscriptions
		   SET next_delivery = v_next, skip_period = NULL, skipped = skipped + v_missed + v_busy::integer
		 WHERE id = s.id;
		IF NOT v_skipped THEN
			PERFORM subscriptions.keep_apart(s.id, v_number, v_day, v_near, p_days_ahead);
		END IF;
	END IF;
	UPDATE subscriptions.subscriptions SET version = version + 1, schedule_ask_at = now(), schedule_asks = 0
	 WHERE id = s.id;
END
$$;
"#;

const WORKING_DDL: &str = r#"
-- Takes up to p_most periods that are due, each for p_lease, with what is to be done about it.
CREATE OR REPLACE FUNCTION subscriptions.take_periods(p_most bigint, p_lease interval) RETURNS SETOF jsonb
LANGUAGE sql VOLATILE AS $$
	WITH due AS (
		SELECT p.subscription_id, p.number
		  FROM subscriptions.periods p JOIN subscriptions.subscriptions s ON s.id = p.subscription_id
		 WHERE p.closed_at IS NULL AND p.next_at <= now() AND (p.leased_until IS NULL OR p.leased_until <= now())
		   AND s.state <> 'starting'
		 ORDER BY p.next_at LIMIT p_most FOR UPDATE OF p SKIP LOCKED
	), taken AS (
		UPDATE subscriptions.periods p SET leased_until = now() + p_lease, next_at = now() + p_lease
		  FROM due WHERE (p.subscription_id, p.number) = (due.subscription_id, due.number)
		RETURNING p.*
	)
	SELECT jsonb_build_object('subscription_id', s.id, 'number', p.number, 'attempt', p.attempt, 'lease', p.leased_until,
		'todo', CASE WHEN p.state = 'skipped' THEN 'close'
		             WHEN p.state = 'charging' THEN 'go_on'
		             WHEN p.charge_from <= now() THEN 'charge'
		             WHEN p.charge_from IS NOT NULL OR (p.told_at IS NOT NULL AND EXISTS (
		                  SELECT 1 FROM subscriptions.mails m
		                   WHERE (m.subscription_id, m.kind, m.period, m.telling) = (s.id, 'coming', p.number, p.tellings)
		                     AND m.sent_at IS NULL AND m.dropped_at IS NULL)) THEN 'wait'
		             ELSE 'tell' END,
		'user_id', s.user_id, 'product_id', s.product_id, 'discount_percent', s.discount_percent, 'language', s.language,
		'method_id', s.method_id, 'quantity', p.quantity, 'delivery_method', p.delivery_method, 'address_id', p.address_id,
		'told_total', p.told_total, 'charge_in', extract(epoch FROM p.charge_from - now())::double precision,
		'order', CASE WHEN o.order_id IS NOT NULL THEN jsonb_build_object('id', o.order_id, 'give_up', o.give_up,
			'stands', o.charging_since IS NOT NULL, 'age', extract(epoch FROM now() - o.created_at)::double precision) END)
	  FROM taken p JOIN subscriptions.subscriptions s ON s.id = p.subscription_id
	  LEFT JOIN subscriptions.orders o ON (o.subscription_id, o.number, o.attempt) = (p.subscription_id, p.number, p.attempt)
$$;

-- Ends the turn of a worker that changed nothing: the period is due again after p_after. Without p_obstacle the old one stays.
-- What it heard of a period the person changed meanwhile is of the one before.
CREATE OR REPLACE FUNCTION subscriptions.put_off_period(
	p_id text, p_number bigint, p_lease timestamptz, p_after interval, p_obstacle text, p_error text
) RETURNS void LANGUAGE sql VOLATILE AS $$
	UPDATE subscriptions.periods
	   SET leased_until = NULL, next_at = CASE WHEN next_at = p_lease THEN now() + p_after ELSE next_at END,
	       last_error = p_error, obstacle = CASE WHEN next_at = p_lease THEN coalesce(p_obstacle, obstacle) ELSE obstacle END,
	       obstacle_since = CASE WHEN next_at = p_lease AND p_obstacle IS DISTINCT FROM obstacle AND p_obstacle IS NOT NULL
	                             THEN now() ELSE obstacle_since END
	 WHERE (subscription_id, number) = (p_id, p_number) AND leased_until = p_lease
$$;

CREATE OR REPLACE FUNCTION subscriptions.close_skipped_period(p_id text) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM subscriptions.lock_user(user_id) FROM subscriptions.subscriptions WHERE id = p_id;
	PERFORM subscriptions.close_skipped(p_id);
END
$$;

-- Writes what a period costs and the mail that tells it, unless the period is no longer the one p_total was asked for.
CREATE OR REPLACE FUNCTION subscriptions.tell_period(
	p_id text, p_number bigint, p_lease timestamptz, p_quantity bigint, p_method text, p_total bigint, p_currency text,
	p_look_again interval
) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	p subscriptions.periods;
BEGIN
	PERFORM subscriptions.lock_user(user_id) FROM subscriptions.subscriptions WHERE id = p_id;
	UPDATE subscriptions.periods
	   SET told_total = p_total, currency = p_currency, told_at = now(), tellings = tellings + 1, next_at = now() + p_look_again,
	       obstacle = NULL, obstacle_since = NULL, last_error = NULL
	 WHERE (subscription_id, number) = (p_id, p_number) AND leased_until = p_lease AND state = 'open'
	   AND charge_from IS NULL AND (quantity, delivery_method) = (p_quantity, p_method)
	RETURNING * INTO p;
	IF FOUND THEN
		INSERT INTO subscriptions.mails (subscription_id, kind, period, telling, facts)
		VALUES (p_id, 'coming', p_number, p.tellings, jsonb_build_object('day', p.day, 'quantity', p.quantity,
			'total', p.told_total, 'currency', p.currency));
	END IF;
	UPDATE subscriptions.periods SET leased_until = NULL
	 WHERE (subscription_id, number) = (p_id, p_number) AND leased_until = p_lease;
END
$$;

-- The mail was handed over. If it still says what holds, its period is charged on its day, but not before p_days_ahead full
-- days from now. One that is skipped stays so.
CREATE OR REPLACE FUNCTION subscriptions.mail_handed_over(p_mail text, p_days_ahead integer) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	m subscriptions.mails;
BEGIN
	PERFORM subscriptions.lock_user(s.user_id)
	   FROM subscriptions.mails w JOIN subscriptions.subscriptions s ON s.id = w.subscription_id WHERE w.id = p_mail;
	UPDATE subscriptions.mails SET sent_at = now(), leased_until = NULL, last_error = NULL
	 WHERE id = p_mail AND sent_at IS NULL RETURNING * INTO m;
	IF m.kind = 'coming' THEN
		UPDATE subscriptions.periods p
		   SET charge_from = c.moment, next_at = CASE state WHEN 'open' THEN c.moment ELSE next_at END
		  FROM (SELECT greatest(day::timestamp AT TIME ZONE zone, now() + make_interval(hours => 24 * p_days_ahead)) AS moment
		          FROM subscriptions.periods WHERE (subscription_id, number) = (m.subscription_id, m.period)) c
		 WHERE (p.subscription_id, p.number) = (m.subscription_id, m.period) AND state IN ('open', 'skipped')
		   AND tellings = m.telling AND told_at IS NOT NULL AND charge_from IS NULL;
	END IF;
END
$$;

-- Whether the period is to be charged now with p_card, the method that was checked: from then on the person cannot change
-- either. If not, it is due again at once.
CREATE OR REPLACE FUNCTION subscriptions.begin_charging(p_id text, p_number bigint, p_lease timestamptz, p_card text)
RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_begun boolean;
BEGIN
	PERFORM subscriptions.lock_user(user_id) FROM subscriptions.subscriptions WHERE id = p_id;
	UPDATE subscriptions.periods SET state = 'charging', last_error = NULL
	 WHERE (subscription_id, number) = (p_id, p_number) AND leased_until = p_lease AND state = 'open'
	   AND charge_from <= now()
	   AND EXISTS (SELECT 1 FROM subscriptions.subscriptions s WHERE s.id = p_id AND s.state = 'active' AND s.method_id = p_card);
	v_begun := FOUND;
	IF NOT v_begun THEN
		UPDATE subscriptions.periods SET leased_until = NULL, next_at = CASE WHEN next_at = p_lease THEN now() ELSE next_at END
		 WHERE (subscription_id, number) = (p_id, p_number) AND leased_until = p_lease;
	END IF;
	RETURN v_begun;
END
$$;

-- Keeps the order of the period's attempt and decides whether it is charged: the answer has why not in give_up. NULL when
-- somebody else has the period.
CREATE OR REPLACE FUNCTION subscriptions.keep_order(
	p_id text, p_number bigint, p_lease timestamptz, p_order text, p_total bigint, p_currency text, p_give_up text
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s subscriptions.subscriptions;
	p subscriptions.periods;
	o subscriptions.orders;
BEGIN
	PERFORM subscriptions.lock_user(user_id) FROM subscriptions.subscriptions WHERE id = p_id;
	SELECT * INTO s FROM subscriptions.subscriptions WHERE id = p_id;
	SELECT * INTO p FROM subscriptions.periods
	 WHERE (subscription_id, number) = (p_id, p_number) AND leased_until = p_lease AND state = 'charging' FOR UPDATE;
	IF NOT FOUND THEN
		RETURN NULL;
	END IF;
	INSERT INTO subscriptions.orders (subscription_id, number, attempt, order_id, total, currency, give_up)
	VALUES (p_id, p_number, p.attempt, p_order, p_total, p_currency,
		CASE WHEN s.state <> 'active' OR s.method_id IS NULL THEN 'stopped'
		     WHEN p_give_up IS NOT NULL THEN p_give_up
		     WHEN p_total > p.told_total OR p_currency <> p.currency THEN 'told_anew' END)
	RETURNING * INTO o;
	RETURN jsonb_build_object('id', o.order_id, 'give_up', o.give_up, 'stands', false, 'age', 0);
END
$$;

-- Decides anew whether an order that was kept in an earlier turn is charged, as long as no charge of it is known to stand.
-- NULL when somebody else has the period, else whether it is.
CREATE OR REPLACE FUNCTION subscriptions.may_be_charged(p_id text, p_number bigint, p_lease timestamptz) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	p subscriptions.periods;
BEGIN
	PERFORM subscriptions.lock_user(user_id) FROM subscriptions.subscriptions WHERE id = p_id;
	SELECT * INTO p FROM subscriptions.periods
	 WHERE (subscription_id, number) = (p_id, p_number) AND leased_until = p_lease AND state = 'charging';
	IF NOT FOUND THEN
		RETURN NULL;
	END IF;
	UPDATE subscriptions.orders SET give_up = 'stopped'
	 WHERE (subscription_id, number, attempt) = (p_id, p_number, p.attempt) AND give_up IS NULL AND charging_since IS NULL
	   AND NOT EXISTS (SELECT 1 FROM subscriptions.subscriptions WHERE id = p_id AND state = 'active');
	RETURN NOT FOUND;
END
$$;

-- Ends a turn after which store still waits: p_stands is whether for a charge, and not for the customer.
CREATE OR REPLACE FUNCTION subscriptions.wait_for_order(
	p_id text, p_number bigint, p_lease timestamptz, p_after interval, p_obstacle text, p_stands boolean
) RETURNS void LANGUAGE sql VOLATILE AS $$
	UPDATE subscriptions.orders o SET charging_since = CASE WHEN p_stands THEN coalesce(o.charging_since, now()) END
	  FROM subscriptions.periods p
	 WHERE (p.subscription_id, p.number) = (p_id, p_number) AND p.leased_until = p_lease
	   AND (o.subscription_id, o.number, o.attempt) = (p_id, p_number, p.attempt);
	SELECT subscriptions.put_off_period(p_id, p_number, p_lease, p_after, p_obstacle, NULL)
$$;

-- Ends a turn after which store waits for the customer to pay by hand, who is told once.
CREATE OR REPLACE FUNCTION subscriptions.wait_for_customer(
	p_id text, p_number bigint, p_lease timestamptz, p_after interval
) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM subscriptions.lock_user(user_id) FROM subscriptions.subscriptions WHERE id = p_id;
	INSERT INTO subscriptions.mails (subscription_id, kind, period, telling, facts)
	SELECT p_id, 'customer_needed', p_number, p.attempt, jsonb_build_object('day', p.day, 'order_id', o.order_id,
		'total', o.total, 'currency', o.currency)
	  FROM subscriptions.periods p
	  JOIN subscriptions.orders o ON (o.subscription_id, o.number, o.attempt) = (p.subscription_id, p.number, p.attempt)
	  JOIN subscriptions.subscriptions s ON s.id = p.subscription_id
	 WHERE (p.subscription_id, p.number) = (p_id, p_number) AND p.leased_until = p_lease AND p.state = 'charging'
	   AND s.state = 'active'
	ON CONFLICT ON CONSTRAINT mails_once_key DO NOTHING;
	PERFORM subscriptions.wait_for_order(p_id, p_number, p_lease, p_after, 'customer_needed', false);
END
$$;

-- How many tries of the period the bank declined or the customer left unpaid.
CREATE OR REPLACE FUNCTION subscriptions.failed_tries(p_id text, p_number bigint) RETURNS bigint LANGUAGE sql STABLE AS $$
	SELECT count(*) FROM subscriptions.orders
	 WHERE (subscription_id, number) = (p_id, p_number) AND (outcome LIKE 'declined_%' OR outcome = 'unpaid_by_hand')
$$;

-- The attempt is over: paid, or its order is there no more and cannot be paid. A period that is open again is due after
-- p_after, or after a failed try when the next one is; p_tell_anew has it told and wait for its mail first.
CREATE OR REPLACE FUNCTION subscriptions.end_try(
	p_id text, p_number bigint, p_lease timestamptz, p_outcome text, p_obstacle text, p_after interval, p_tell_anew boolean,
	p_days_ahead integer
) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s        subscriptions.subscriptions;
	p        subscriptions.periods;
	o        subscriptions.orders;
	v_failed boolean;
	v_pause  boolean := false;
BEGIN
	PERFORM subscriptions.lock_user(user_id) FROM subscriptions.subscriptions WHERE id = p_id;
	SELECT * INTO s FROM subscriptions.subscriptions WHERE id = p_id FOR UPDATE;
	SELECT * INTO p FROM subscriptions.periods
	 WHERE (subscription_id, number) = (p_id, p_number) AND leased_until = p_lease AND state = 'charging' FOR UPDATE;
	IF NOT FOUND THEN
		RETURN;
	END IF;
	IF p_outcome = 'unpaid' AND p.obstacle = 'customer_needed' THEN
		p_outcome := 'unpaid_by_hand';
		p_obstacle := 'charge_declined';
	END IF;
	v_failed := p_outcome LIKE 'declined_%' OR p_outcome = 'unpaid_by_hand';
	UPDATE subscriptions.orders SET outcome = p_outcome, ended_at = now()
	 WHERE (subscription_id, number, attempt) = (p_id, p_number, p.attempt) RETURNING * INTO o;
	p.leased_until := NULL;
	p.last_error := NULL;
	p.obstacle_since := CASE WHEN p_outcome <> 'paid' AND p_obstacle IS NOT NULL THEN
		CASE WHEN p.obstacle = p_obstacle THEN p.obstacle_since ELSE now() END END;
	p.obstacle := CASE WHEN p_outcome <> 'paid' THEN p_obstacle END;
	IF p_outcome = 'paid' THEN
		p.state := 'paid';
		p.closed_at := now();
		UPDATE subscriptions.subscriptions SET skipped_in_row = 0 WHERE id = p_id;
		IF s.state = 'active' THEN
			PERFORM subscriptions.keep_apart(p_id, p_number, p.day, (now() AT TIME ZONE p.zone)::date, p_days_ahead);
		END IF;
	ELSIF s.state <> 'active' THEN
		p.state := s.state;
		p.state_reason := s.state_reason;
		p.closed_at := now();
		UPDATE subscriptions.subscriptions SET next_delivery = p.day, skip_period = NULL, version = version + 1 WHERE id = p_id;
	ELSIF v_failed AND subscriptions.failed_tries(p_id, p_number) >= 3 THEN
		p.state := 'open';
		v_pause := true;
	ELSE
		p.state := 'open';
		p.attempt := p.attempt + 1;
		p.next_at := now() + CASE WHEN NOT v_failed THEN p_after
		                          WHEN subscriptions.failed_tries(p_id, p_number) = 1 THEN interval '3 days'
		                          ELSE interval '4 days' END;
		IF v_failed THEN
			INSERT INTO subscriptions.mails (subscription_id, kind, period, telling, facts)
			VALUES (p_id, 'charge_failed', p_number, o.attempt, jsonb_build_object('day', p.day, 'total', o.total,
				'currency', o.currency, 'outcome', p_outcome, 'next_try', subscriptions.shown_moment(p.next_at)));
		END IF;
		IF p_tell_anew THEN
			p.told_at := NULL;
			p.charge_from := NULL;
		END IF;
	END IF;
	UPDATE subscriptions.periods
	   SET state = p.state, state_reason = p.state_reason, closed_at = p.closed_at, attempt = p.attempt, next_at = p.next_at,
	       told_at = p.told_at, charge_from = p.charge_from, obstacle = p.obstacle, obstacle_since = p.obstacle_since,
	       last_error = p.last_error, leased_until = p.leased_until
	 WHERE (subscription_id, number) = (p_id, p_number);
	IF v_pause THEN
		PERFORM subscriptions.stop_subscription(p_id, 'paused', 'charge_failed');
		INSERT INTO subscriptions.mails (subscription_id, kind, period, telling, facts)
		VALUES (p_id, 'paused', p_number, o.attempt, jsonb_build_object('day', p.day, 'reason', 'charge_failed',
			'outcome', p_outcome));
	END IF;
END
$$;
"#;

pub(crate) fn with_orders(ddl: Ddl) -> Ddl {
    ddl.sql(TABLES_DDL).index(
        "subscriptions.mails_due_idx",
        "CREATE INDEX mails_due_idx ON subscriptions.mails (next_at) WHERE sent_at IS NULL AND dropped_at IS NULL",
    )
}

pub(crate) fn with_periods(ddl: Ddl) -> Ddl {
    ddl.sql(OPENING_DDL).sql(WORKING_DDL)
}
