//! The tables of the subscriptions and their periods, and the functions that start one.
//!
//! `subscriptions` is what a person wants delivered and when:
//! - `(user_id, start_key)` decides that a start happens once. `asked` is what it named, to know a repeated one by.
//! - `state`: `starting` until `payments` keeps the schedule, then `active`, `paused` or `ended`, with `state_reason` and
//!   `state_by` (the operator, if one did it). Only an active subscription is delivered. `version` grows with every change.
//! - `product_id` to `method_id` are the wishes that hold now; `discount_percent` is the one agreed to at the start.
//!   `language` and `consent_*` are what the person agreed to. `asked`, `address_id` and `method_id` can be emptied with the
//!   account.
//! - `schedule_ref` names the schedule in `payments`, where an ended one never starts again: a subscription that is taken up
//!   again needs a new one. `schedule_first_day` and `schedule_first_period` are what it is started with.
//! - `schedule_ask_at` is when `payments` is to be told next, NULL when there is nothing to tell; until
//!   `schedule_asking_until` somebody is telling it. `schedule_asks` and `last_error` are of the tries since it last answered.
//! - `next_delivery` is the day of the first delivery without a period here. The schedule runs some days ahead of it.
//! - `skip_period` is the number of a period the person does not want, before it is opened (`keeping_schema`).
//! - `obstacle` says since `obstacle_since` why nothing can be delivered, as a card that is gone.
//! - `skipped` counts the periods without a delivery; `skipped_in_row` those since the last one that the shop could not deliver.
//!
//! `periods` has one row per subscription and number, and one open (`closed_at` is NULL) at a time:
//! - `day` is the day of its delivery, of the time zone `zone`. `state` is `open` and then how it closed, with `state_reason`.
//! - `quantity`, `delivery_method` and `address_id` are what it delivers: those of the subscription when it was told.
//! - `told_total` is the largest amount it may be charged, told at `told_at` for the `tellings`th time, and `charge_from` the
//!   moment before which it is not charged. For the first period that is the agreement at the start.
//! - `attempt` is the number of the order that is tried, from 1; the key of an order is made of the subscription, the number
//!   and the attempt.
//! - `next_at` is when a worker looks at it next and `leased_until` keeps others away meanwhile. `obstacle` and
//!   `obstacle_since` say why it waits, `last_error` why its last step failed.
//!
//! The words have no closed list here, as a constraint of a table that is there cannot be widened. A writer of more than
//! the times and errors of the asking holds the person's lock (`subscriptions.lock_user`) before it takes a row.

use lifecycle::Ddl;

const TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS subscriptions.subscriptions (
	id                    text        CONSTRAINT subscriptions_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	user_id               text        NOT NULL,
	start_key             text        NOT NULL,
	asked                 jsonb,
	state                 text        NOT NULL DEFAULT 'starting',
	state_since           timestamptz NOT NULL DEFAULT now(),
	state_reason          text,
	state_by              text,
	version               bigint      NOT NULL DEFAULT 1,
	product_id            text        NOT NULL,
	quantity              bigint      NOT NULL CHECK (quantity > 0),
	rhythm_months         bigint      NOT NULL CHECK (rhythm_months > 0),
	discount_percent      bigint      NOT NULL CHECK (discount_percent BETWEEN 0 AND 100),
	delivery_method       text        NOT NULL,
	address_id            text,
	method_id             text,
	language              text        NOT NULL,
	consent_version       text        NOT NULL,
	consent_text          text        NOT NULL,
	consent_at            timestamptz NOT NULL DEFAULT now(),
	schedule_ref          text        NOT NULL DEFAULT gen_random_uuid()::text,
	schedule_first_day    date        NOT NULL,
	schedule_first_period bigint      NOT NULL,
	schedule_ask_at       timestamptz,
	schedule_asking_until timestamptz,
	schedule_asks         integer     NOT NULL DEFAULT 0,
	last_error            text,
	next_delivery         date,
	skip_period           bigint,
	obstacle              text,
	obstacle_since        timestamptz,
	skipped               bigint      NOT NULL DEFAULT 0,
	skipped_in_row        bigint      NOT NULL DEFAULT 0,
	created_at            timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT subscriptions_start_key UNIQUE (user_id, start_key),
	CONSTRAINT subscriptions_schedule_ref_key UNIQUE (schedule_ref)
);

CREATE TABLE IF NOT EXISTS subscriptions.periods (
	subscription_id text        NOT NULL REFERENCES subscriptions.subscriptions (id),
	number          bigint      NOT NULL CHECK (number > 0),
	day             date        NOT NULL,
	zone            text        NOT NULL,
	state           text        NOT NULL DEFAULT 'open',
	state_reason    text,
	quantity        bigint      NOT NULL CHECK (quantity > 0),
	delivery_method text        NOT NULL,
	address_id      text,
	told_total      bigint      CHECK (told_total > 0),
	currency        text,
	told_at         timestamptz,
	tellings        bigint      NOT NULL DEFAULT 0,
	charge_from     timestamptz,
	attempt         bigint      NOT NULL DEFAULT 1,
	next_at         timestamptz NOT NULL DEFAULT now(),
	leased_until    timestamptz,
	obstacle        text,
	obstacle_since  timestamptz,
	last_error      text,
	opened_at       timestamptz NOT NULL DEFAULT now(),
	closed_at       timestamptz,
	CONSTRAINT periods_pkey PRIMARY KEY (subscription_id, number)
);
"#;

const FUNCTIONS_DDL: &str = r#"
-- A subscription as its owner is told of it.
CREATE OR REPLACE FUNCTION subscriptions.shown_subscription(s subscriptions.subscriptions) RETURNS jsonb
LANGUAGE sql STABLE AS $$
	SELECT jsonb_build_object('id', s.id, 'state', s.state, 'product_id', s.product_id, 'quantity', s.quantity,
		'rhythm_months', s.rhythm_months, 'discount_percent', s.discount_percent, 'delivery_method', s.delivery_method,
		'address_id', s.address_id, 'method_id', s.method_id, 'told_total', p.told_total, 'currency', p.currency,
		'next_delivery', s.next_delivery)
	  FROM subscriptions.periods p WHERE p.subscription_id = s.id AND p.told_total IS NOT NULL
	 ORDER BY p.number DESC LIMIT 1
$$;

-- Takes subscriptions whose schedule is to be started: p_id at once, or up to p_most that are due. One somebody else is
-- asking for is left out. The answer is what payments is asked.
CREATE OR REPLACE FUNCTION subscriptions.take_starts(p_id text, p_most bigint, p_lease interval) RETURNS SETOF jsonb
LANGUAGE sql VOLATILE AS $$
	UPDATE subscriptions.subscriptions s
	   SET schedule_asking_until = now() + p_lease, schedule_asks = schedule_asks + 1
	  FROM (SELECT id FROM subscriptions.subscriptions
	         WHERE state = 'starting' AND (schedule_asking_until IS NULL OR schedule_asking_until <= now())
	           AND CASE WHEN p_id IS NULL THEN schedule_ask_at <= now() ELSE id = p_id END
	         ORDER BY schedule_ask_at LIMIT p_most FOR UPDATE SKIP LOCKED) due
	 WHERE s.id = due.id
	RETURNING jsonb_build_object('id', s.id, 'schedule_ref', s.schedule_ref, 'user_id', s.user_id,
		'method_id', s.method_id, 'rhythm_months', s.rhythm_months, 'first_day', s.schedule_first_day,
		'first_period', s.schedule_first_period)
$$;

-- The start under a key, taken if its schedule is still to be started; NULL when the key is new.
CREATE OR REPLACE FUNCTION subscriptions.known_start(p_user text, p_key text, p_asked jsonb, p_lease interval)
RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s subscriptions.subscriptions;
BEGIN
	SELECT * INTO s FROM subscriptions.subscriptions WHERE (user_id, start_key) = (p_user, p_key);
	IF NOT FOUND THEN
		RETURN NULL;
	END IF;
	IF s.asked IS DISTINCT FROM p_asked THEN
		RETURN jsonb_build_object('refused', 'key_used');
	END IF;
	RETURN jsonb_build_object('subscription', subscriptions.shown_subscription(s), 'reason', s.state_reason,
		'ask', (SELECT subscriptions.take_starts(s.id, 1, p_lease)));
END
$$;

-- Keeps a start with its first period, once per key: whoever waited for the person's lock looks for it again.
CREATE OR REPLACE FUNCTION subscriptions.begin_subscription(
	p_user text, p_key text, p_asked jsonb, p_discount bigint, p_total bigint, p_currency text, p_language text,
	p_consent_version text, p_consent_text text, p_zone text, p_days_ahead integer, p_most bigint, p_lease interval
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_today date := (now() AT TIME ZONE p_zone)::date;
	v_known jsonb;
	s       subscriptions.subscriptions;
BEGIN
	PERFORM subscriptions.lock_user(p_user);
	v_known := subscriptions.known_start(p_user, p_key, p_asked, p_lease);
	IF v_known IS NOT NULL THEN
		RETURN v_known;
	END IF;
	IF EXISTS (SELECT 1 FROM subscriptions.purged_users WHERE user_id = p_user) THEN
		RETURN jsonb_build_object('refused', 'account_deleted');
	END IF;
	IF (SELECT count(*) FROM subscriptions.subscriptions WHERE user_id = p_user AND state <> 'ended') >= p_most THEN
		RETURN jsonb_build_object('refused', 'too_many');
	END IF;
	s := jsonb_populate_record(NULL::subscriptions.subscriptions, p_asked);
	s.next_delivery := (v_today + make_interval(months => s.rhythm_months::integer))::date;
	INSERT INTO subscriptions.subscriptions (user_id, start_key, asked, product_id, quantity, rhythm_months,
		discount_percent, delivery_method, address_id, method_id, language, consent_version, consent_text,
		schedule_first_day, schedule_first_period, schedule_ask_at, next_delivery)
	VALUES (p_user, p_key, p_asked, s.product_id, s.quantity, s.rhythm_months, p_discount, s.delivery_method, s.address_id,
		s.method_id, p_language, p_consent_version, p_consent_text, s.next_delivery - p_days_ahead, 2, now(),
		s.next_delivery)
	RETURNING * INTO s;
	INSERT INTO subscriptions.periods (subscription_id, number, day, zone, quantity, delivery_method, address_id,
		told_total, currency, told_at, tellings, charge_from)
	VALUES (s.id, 1, v_today, p_zone, s.quantity, s.delivery_method, s.address_id, p_total, p_currency, now(), 1, now());
	RETURN subscriptions.known_start(p_user, p_key, p_asked, p_lease);
END
$$;

-- What payments answered: p_next is the next day of the schedule it keeps, p_refused why it keeps none. A subscription
-- that starts no more stays as it is. The answer is how it stands then.
CREATE OR REPLACE FUNCTION subscriptions.settle_start(p_id text, p_next date, p_days_ahead integer, p_refused text)
RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s subscriptions.subscriptions;
BEGIN
	PERFORM subscriptions.lock_user(user_id) FROM subscriptions.subscriptions WHERE id = p_id;
	UPDATE subscriptions.subscriptions
	   SET state = CASE WHEN p_refused IS NULL THEN 'active' ELSE 'ended' END, state_since = now(),
	       state_reason = p_refused, version = version + 1, next_delivery = p_next + p_days_ahead,
	       schedule_ask_at = NULL, schedule_asking_until = NULL, schedule_asks = 0, last_error = NULL
	 WHERE id = p_id AND state = 'starting';
	IF FOUND AND p_refused IS NOT NULL THEN
		UPDATE subscriptions.periods SET state = 'ended', state_reason = p_refused, closed_at = now()
		 WHERE subscription_id = p_id AND closed_at IS NULL;
	END IF;
	SELECT * INTO s FROM subscriptions.subscriptions WHERE id = p_id;
	RETURN jsonb_build_object('subscription', subscriptions.shown_subscription(s), 'reason', s.state_reason);
END
$$;

-- Payments gave no answer: it is asked again after 10 s, then after twice as long each time, up to an hour.
CREATE OR REPLACE FUNCTION subscriptions.put_off_start(p_id text, p_error text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	UPDATE subscriptions.subscriptions
	   SET schedule_asking_until = NULL, last_error = p_error,
	       schedule_ask_at = now() + least(interval '1 hour', interval '5 seconds' * power(2, least(schedule_asks, 12)))
	 WHERE id = p_id AND state = 'starting'
$$;
"#;

pub(crate) fn with_tables(ddl: Ddl) -> Ddl {
    ddl.sql(TABLES_DDL)
        .index(
            "subscriptions.subscriptions_ask_idx",
            "CREATE INDEX subscriptions_ask_idx ON subscriptions.subscriptions (schedule_ask_at) \
              WHERE schedule_ask_at IS NOT NULL",
        )
        .index(
            "subscriptions.periods_open_key",
            "CREATE UNIQUE INDEX periods_open_key ON subscriptions.periods (subscription_id) WHERE closed_at IS NULL",
        )
        .index(
            "subscriptions.periods_due_idx",
            "CREATE INDEX periods_due_idx ON subscriptions.periods (next_at) WHERE closed_at IS NULL",
        )
        .sql(FUNCTIONS_DDL)
}
