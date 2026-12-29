//! The table of schedules and the functions that write it.
//!
//! - `first_day`, `interval_unit` and `interval_count` make the dates. `next_offset` is how many units after `first_day` the next date
//!   is, so every date is counted from the first day and one at the end of a month keeps the day wished for. `next_day` is
//!   the same as a date, written with it.
//! - `period` is the number the next period told will have; it only grows, by one with each. `told_day` is the date of the last
//!   one told. `skipped` counts the dates that were due and passed over, because a later one was due too when a period was told.
//! - `state`: `active`, `paused` or `ended`, which never changes. The dates of a paused one stand still and may be past.
//! - `method_id` is the last method given. Whether it can be charged is asked of `methods` each time (`method_refused`), so a
//!   renewed card needs nothing here.
//! - `asked` is what the schedule was started with, to know a repeated start by.
//!
//! The words have no closed list here, as a constraint of a table that is there cannot be widened. The days are those of
//! one time zone, which the caller of the functions knows: they take today's date.
//!
//! Every writer holds the person's lock, as those of the methods do, then takes the row.

use lifecycle::Ddl;

const TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS payments.schedules (
	id             text        CONSTRAINT schedules_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	caller         text        NOT NULL,
	reference      text        NOT NULL,
	user_id        text        NOT NULL,
	method_id      text        NOT NULL,
	interval_unit  text        NOT NULL,
	interval_count integer     NOT NULL CHECK (interval_count > 0),
	first_day      date        NOT NULL,
	next_offset    integer     NOT NULL DEFAULT 0,
	next_day       date        NOT NULL,
	period         bigint      NOT NULL,
	told_day       date,
	told_at        timestamptz,
	skipped        bigint      NOT NULL DEFAULT 0,
	state          text        NOT NULL DEFAULT 'active',
	state_since    timestamptz NOT NULL DEFAULT now(),
	asked          jsonb       NOT NULL,
	created_at     timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT schedules_reference_key UNIQUE (caller, reference)
);
"#;

const FUNCTIONS_DDL: &str = r#"
-- The day p_offset units after the first one, or the last day of that month when it is shorter.
CREATE OR REPLACE FUNCTION payments.schedule_day(p_first date, p_unit text, p_offset integer) RETURNS date
LANGUAGE sql IMMUTABLE AS $$
	SELECT (p_first + CASE p_unit WHEN 'week' THEN make_interval(weeks => p_offset)
	                              WHEN 'month' THEN make_interval(months => p_offset) END)::date
$$;

-- The offset of the first date from the one at p_offset on that is not before p_day.
CREATE OR REPLACE FUNCTION payments.schedule_offset_from(
	p_first date, p_unit text, p_count integer, p_offset integer, p_day date
) RETURNS integer LANGUAGE plpgsql IMMUTABLE AS $$
BEGIN
	WHILE payments.schedule_day(p_first, p_unit, p_offset) < p_day LOOP
		p_offset := p_offset + p_count;
	END LOOP;
	RETURN p_offset;
END
$$;

-- Why the method cannot be charged for the person now; NULL when it can.
CREATE OR REPLACE FUNCTION payments.method_refused(p_user text, p_method text) RETURNS text LANGUAGE sql STABLE AS $$
	SELECT CASE WHEN count(*) = 0 THEN 'no_such_method'
	            WHEN bool_or(state = 'expired' OR make_date(expiry_year, expiry_month, 1) + interval '1 month'
	                                              <= now() AT TIME ZONE 'UTC') THEN 'method_expired' END
	  FROM payments.methods WHERE id = p_method AND user_id = p_user AND state IN ('active', 'expired')
$$;

-- A schedule as it is answered. A paused one names the date it would go on with today, an ended one none.
CREATE OR REPLACE FUNCTION payments.shown_schedule(s payments.schedules, p_today date) RETURNS jsonb
LANGUAGE sql STABLE AS $$
	SELECT to_jsonb(s) || jsonb_build_object(
		'every', jsonb_build_object('unit', s.interval_unit, 'count', s.interval_count),
		'next_day', CASE s.state
			WHEN 'active' THEN s.next_day
			WHEN 'paused' THEN payments.schedule_day(s.first_day, s.interval_unit, payments.schedule_offset_from(
				s.first_day, s.interval_unit, s.interval_count, s.next_offset, p_today)) END,
		'method_state', CASE payments.method_refused(s.user_id, s.method_id)
			WHEN 'no_such_method' THEN 'removed' WHEN 'method_expired' THEN 'expired' ELSE 'active' END)
$$;

-- The answer to a reference that is known, NULL for a new one.
CREATE OR REPLACE FUNCTION payments.known_schedule(p_caller text, p_reference text, p_asked jsonb, p_today date)
RETURNS jsonb LANGUAGE sql STABLE AS $$
	SELECT CASE WHEN s.asked = p_asked THEN jsonb_build_object('schedule', payments.shown_schedule(s, p_today))
	            ELSE jsonb_build_object('refused', 'other_contents') END
	  FROM payments.schedules s WHERE (caller, reference) = (p_caller, p_reference)
$$;

-- Starts a schedule, once per reference: whoever waited for the person's lock looks for it again.
CREATE OR REPLACE FUNCTION payments.start_schedule(
	p_caller text, p_reference text, p_user text, p_method text, p_unit text, p_count integer, p_first date,
	p_period bigint, p_today date
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_asked   jsonb := jsonb_build_object('user_id', p_user, 'method_id', p_method, 'unit', p_unit, 'count', p_count,
	                                      'first_day', p_first, 'first_period', p_period);
	v_answer  jsonb := payments.known_schedule(p_caller, p_reference, v_asked, p_today);
	v_refused text;
BEGIN
	IF v_answer IS NOT NULL THEN
		RETURN v_answer;
	END IF;
	PERFORM payments.lock_user(p_user);
	v_answer := payments.known_schedule(p_caller, p_reference, v_asked, p_today);
	IF v_answer IS NOT NULL THEN
		RETURN v_answer;
	END IF;
	v_refused := CASE WHEN EXISTS (SELECT 1 FROM payments.purged_users WHERE user_id = p_user) THEN 'account_deleted'
	                  WHEN p_first < p_today THEN 'day_passed'
	                  ELSE payments.method_refused(p_user, p_method) END;
	IF v_refused IS NOT NULL THEN
		RETURN jsonb_build_object('refused', v_refused);
	END IF;
	INSERT INTO payments.schedules (caller, reference, user_id, method_id, interval_unit, interval_count, first_day,
	                                next_day, period, asked)
	VALUES (p_caller, p_reference, p_user, p_method, p_unit, p_count, p_first, p_first, p_period, v_asked)
	ON CONFLICT ON CONSTRAINT schedules_reference_key DO NOTHING;
	RETURN payments.known_schedule(p_caller, p_reference, v_asked, p_today);
END
$$;

-- Changes a schedule; again is no change. p_what says which of the other values counts.
CREATE OR REPLACE FUNCTION payments.change_schedule(
	p_caller text, p_reference text, p_what text, p_state text, p_method text, p_unit text, p_count integer,
	p_first date, p_today date
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s         payments.schedules;
	v_refused text;
	v_stands  boolean;
BEGIN
	PERFORM payments.lock_user(user_id) FROM payments.schedules WHERE (caller, reference) = (p_caller, p_reference);
	SELECT * INTO s FROM payments.schedules WHERE (caller, reference) = (p_caller, p_reference) FOR UPDATE;
	IF NOT FOUND THEN
		RETURN jsonb_build_object('refused', 'no_such_schedule');
	END IF;
	IF s.state = 'ended' AND p_state IS DISTINCT FROM 'ended' THEN
		RETURN jsonb_build_object('refused', 'ended');
	END IF;
	CASE p_what
	WHEN 'state' THEN
		IF s.state = 'paused' AND p_state = 'active' THEN
			s.next_offset := payments.schedule_offset_from(s.first_day, s.interval_unit, s.interval_count, s.next_offset,
			                                               p_today);
		END IF;
		s.state_since := CASE WHEN s.state = p_state THEN s.state_since ELSE now() END;
		s.state := p_state;
	WHEN 'method' THEN
		v_refused := payments.method_refused(s.user_id, p_method);
		s.method_id := p_method;
	WHEN 'first_day' THEN
		-- The same day again is a repeated call: its period may have been told since.
		IF p_first <> s.first_day THEN
			v_refused := CASE WHEN p_first < p_today OR p_first <= s.told_day THEN 'day_passed' END;
			s.first_day := p_first;
			s.next_offset := 0;
		END IF;
	WHEN 'every' THEN
		IF (p_unit, p_count) <> (s.interval_unit, s.interval_count) THEN
			-- The first date of all and one that is due stay. Any other is counted anew from the date before it.
			v_stands := s.next_offset = 0 OR (s.state = 'active' AND s.next_day <= p_today);
			IF NOT v_stands THEN
				s.next_offset := s.next_offset - s.interval_count;
			END IF;
			IF p_unit <> s.interval_unit THEN
				s.first_day := payments.schedule_day(s.first_day, s.interval_unit, s.next_offset);
				s.next_offset := 0;
			END IF;
			s.interval_unit := p_unit;
			s.interval_count := p_count;
			IF NOT v_stands THEN
				s.next_offset := payments.schedule_offset_from(s.first_day, p_unit, p_count, s.next_offset + p_count,
				                                               p_today);
			END IF;
		END IF;
	END CASE;
	IF v_refused IS NOT NULL THEN
		RETURN jsonb_build_object('refused', v_refused);
	END IF;
	UPDATE payments.schedules
	   SET state = s.state, state_since = s.state_since, method_id = s.method_id, interval_unit = s.interval_unit,
	       interval_count = s.interval_count, first_day = s.first_day, next_offset = s.next_offset,
	       next_day = payments.schedule_day(s.first_day, s.interval_unit, s.next_offset)
	 WHERE id = s.id RETURNING * INTO s;
	RETURN jsonb_build_object('schedule', payments.shown_schedule(s, p_today));
END
$$;

-- Moves a schedule that is due past p_today. The period to be told, which is the one of the latest date that is due;
-- NULL when none is.
CREATE OR REPLACE FUNCTION payments.take_period(p_id text, p_today date, p_zone text) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	s         payments.schedules;
	v_offset  integer;
	v_skipped integer;
BEGIN
	PERFORM payments.lock_user(user_id) FROM payments.schedules WHERE id = p_id;
	SELECT * INTO s FROM payments.schedules
	 WHERE id = p_id AND state = 'active' AND next_day <= p_today AND payments.method_refused(user_id, method_id) IS NULL
	   AND NOT EXISTS (SELECT 1 FROM payments.purged_users u WHERE u.user_id = schedules.user_id)
	   FOR UPDATE;
	IF NOT FOUND THEN
		RETURN NULL;
	END IF;
	v_offset := payments.schedule_offset_from(s.first_day, s.interval_unit, s.interval_count, s.next_offset, p_today + 1);
	v_skipped := (v_offset - s.next_offset) / s.interval_count - 1;
	UPDATE payments.schedules
	   SET next_offset = v_offset, next_day = payments.schedule_day(first_day, interval_unit, v_offset),
	       told_day = payments.schedule_day(first_day, interval_unit, v_offset - interval_count), told_at = now(),
	       period = period + 1, skipped = skipped + v_skipped
	 WHERE id = p_id RETURNING * INTO s;
	RETURN jsonb_build_object('schedule_id', s.id, 'caller', s.caller, 'reference', s.reference, 'user_id', s.user_id,
		'method_id', s.method_id, 'period', s.period - 1, 'day', s.told_day, 'skipped', v_skipped,
		'next_day', s.next_day, 'zone', p_zone);
END
$$;

-- The schedules of a deleted account end; nobody is told, as everyone hears of the account itself.
CREATE OR REPLACE FUNCTION payments.end_schedules_of(p_user text) RETURNS void LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM payments.purge_user(p_user);
	UPDATE payments.schedules SET state = 'ended', state_since = now() WHERE user_id = p_user AND state <> 'ended';
END
$$;
"#;

pub(crate) fn with_table(ddl: Ddl) -> Ddl {
    ddl.sql(TABLE_DDL)
        .sql(FUNCTIONS_DDL)
        .index(
            "payments.schedules_due_idx",
            "CREATE INDEX schedules_due_idx ON payments.schedules (next_day) WHERE state = 'active'",
        )
        .index(
            "payments.schedules_method_idx",
            "CREATE INDEX schedules_method_idx ON payments.schedules (method_id) WHERE state <> 'ended'",
        )
        .index(
            "payments.schedules_person_idx",
            "CREATE INDEX schedules_person_idx ON payments.schedules (user_id)",
        )
        .index(
            "payments.schedules_created_idx",
            "CREATE INDEX schedules_created_idx ON payments.schedules (created_at)",
        )
}
