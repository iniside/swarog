//! Schema `loyalty` and the rules every writer of it keeps.
//!
//! A restarted older process writes its own version of the functions it knows again, so a new rule goes into a
//! function with a new name, and a new consequence of a deleted account into a subscription of its own.
//!
//! - `settings`: what the operator set, a JSON value per name; `settings` (the file) says what a missing one means.
//!   Every change of a row adds one to `version` and names who made it (`updated_by`), and a writer names the version
//!   it saw.
//! - `orders`: one row per order, opened by whichever news of it comes first. `paid_at` is empty until the payment is
//!   heard, and what the payment decides is written once, with it: the person, and for an order that earns also
//!   `goods_amount` (the lines in grosze, without the delivery) and the rate. An order that is paid and has no rate
//!   earns nothing. `given_back_at` is for a refund of the whole order or a chargeback. A row with `closed_at` belonged
//!   to a deleted account, holds nothing of it and is never opened again.
//!   Closing it also deletes its `partial_refunds`.
//!   A writer of the movements of an order holds the order's row, and takes the person's lock, if it needs it, before.
//! - `partial_refunds`: money given back for a part of an order, each with its last outcome, also for an order whose
//!   payment is not heard of yet. A failed one of which a share stays on a gift card is kept as made, for that share. What the movements of an order add up to follows from its row and these (`refunds`).
//! - `movements`: the ledger. A row is only added, and deleted only with its account. `key` makes a movement happen
//!   once. `kind` is an open list. `order_id` is set on the points of an order alone, and they wait and become usable
//!   with it; a movement without one is usable at once. `level_at` is the time at which it counts towards a level, the
//!   payment of its order, and is empty for what does not count: corrections and spending. `reason` and `made_by` are
//!   set on corrections, for the operators alone. As a row is only added, the number of a person's movements tells
//!   whether anything came since it was read; the highest `id` does not, for a lower one may be committed later.
//! - `purged_users`: the tombstone of a deleted account, planted under the account's lock (`loyalty.lock_user`).
//!   A writer that keeps something for an account takes that lock first and checks the tombstone under it, so nothing
//!   is stored for a deleted account, in either order.

use lifecycle::Ddl;
use sqlx::PgPool;

const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS loyalty;

CREATE TABLE IF NOT EXISTS loyalty.settings (
	name       text        CONSTRAINT settings_pkey PRIMARY KEY CHECK (name <> ''),
	value      jsonb       NOT NULL,
	version    bigint      NOT NULL DEFAULT 1,
	updated_by text        NOT NULL,
	updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS loyalty.orders (
	order_id          text        CONSTRAINT orders_pkey PRIMARY KEY CHECK (order_id <> ''),
	user_id           text,
	paid_at           timestamptz,
	goods_amount      bigint      CHECK (goods_amount >= 0),
	points_per_100_zl bigint      CHECK (points_per_100_zl >= 0),
	delivered_at      timestamptz,
	usable_from       date,
	given_back_at     timestamptz,
	closed_at         timestamptz,
	created_at        timestamptz NOT NULL DEFAULT now(),
	CHECK (num_nonnulls(goods_amount, points_per_100_zl) <> 1),
	CHECK (num_nonnulls(delivered_at, usable_from) <> 1),
	CHECK (paid_at IS NOT NULL OR num_nonnulls(user_id, goods_amount) = 0),
	CHECK (closed_at IS NULL OR num_nonnulls(user_id, goods_amount) = 0)
);

CREATE TABLE IF NOT EXISTS loyalty.partial_refunds (
	refund_id    text        CONSTRAINT partial_refunds_pkey PRIMARY KEY CHECK (refund_id <> ''),
	order_id     text        NOT NULL,
	made         boolean     NOT NULL,
	lines_amount bigint      NOT NULL,
	created_at   timestamptz NOT NULL DEFAULT now(),
	updated_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS loyalty.movements (
	id       bigint      GENERATED ALWAYS AS IDENTITY CONSTRAINT movements_pkey PRIMARY KEY,
	key      text        NOT NULL CONSTRAINT movements_key UNIQUE CHECK (key <> ''),
	user_id  text        NOT NULL,
	kind     text        NOT NULL CHECK (kind <> ''),
	points   bigint      NOT NULL CHECK (points <> 0),
	order_id text,
	level_at timestamptz,
	reason   text,
	made_by  text,
	at       timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS loyalty.purged_users (
	user_id    text        CONSTRAINT purged_users_pkey PRIMARY KEY,
	created_at timestamptz NOT NULL DEFAULT now()
);
"#;

const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION loyalty.lock_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT pg_advisory_xact_lock(hashtextextended('loyalty.user/' || p_user, 0))
$$;

CREATE OR REPLACE FUNCTION loyalty.purge_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT loyalty.lock_user(p_user);
	INSERT INTO loyalty.purged_users (user_id) VALUES (p_user) ON CONFLICT (user_id) DO NOTHING
$$;

-- Marks a deleted account and takes its points out. The orders' rows are locked first, so a refund that holds one ends
-- before its movements are deleted, and one that waits for it finds the row closed.
CREATE OR REPLACE FUNCTION loyalty.clear_points(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT loyalty.purge_user(p_user);
	SELECT 1 FROM loyalty.orders WHERE user_id = p_user FOR UPDATE;
	DELETE FROM loyalty.partial_refunds r USING loyalty.orders o WHERE o.order_id = r.order_id AND o.user_id = p_user;
	DELETE FROM loyalty.movements WHERE user_id = p_user;
	UPDATE loyalty.orders SET user_id = NULL, goods_amount = NULL, points_per_100_zl = NULL, closed_at = now()
	 WHERE user_id = p_user
$$;

-- The first day in UTC on which the points of an order can be used: after the day of the delivery and p_days more
-- have ended, and the day of the delivery itself when p_days is zero.
CREATE OR REPLACE FUNCTION loyalty.usable_from(p_delivered timestamptz, p_days bigint) RETURNS date
LANGUAGE sql IMMUTABLE AS $$
	SELECT (p_delivered AT TIME ZONE 'UTC')::date + CASE WHEN p_days = 0 THEN 0 ELSE p_days::int + 1 END
$$;

CREATE OR REPLACE FUNCTION loyalty.is_usable(p_usable_from date, p_at timestamptz) RETURNS boolean
LANGUAGE sql IMMUTABLE AS $$
	SELECT COALESCE(p_usable_from <= (p_at AT TIME ZONE 'UTC')::date, false)
$$;

-- What a person earned in the 12 months before p_at, waiting points included: it decides the level.
CREATE OR REPLACE FUNCTION loyalty.year_points(p_user text, p_at timestamptz) RETURNS bigint
LANGUAGE sql STABLE AS $$
	SELECT COALESCE(sum(points), 0)::bigint FROM loyalty.movements
	 WHERE user_id = p_user
	   AND level_at > ((p_at AT TIME ZONE 'UTC') - interval '12 months') AT TIME ZONE 'UTC'
$$;

-- Adds a correction of the operator who saw p_seen movements of the person, once per key. Tells what came of it, and how
-- many movements the person has then and which balance.
CREATE OR REPLACE FUNCTION loyalty.correct_points(p_user text, p_key text, p_points bigint, p_reason text, p_by text,
	p_seen bigint, OUT outcome text, OUT movements bigint, OUT balance bigint)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	earlier loyalty.movements;
BEGIN
	PERFORM loyalty.lock_user(p_user);
	SELECT * INTO earlier FROM loyalty.movements m WHERE m.key = p_key;
	IF EXISTS (SELECT 1 FROM loyalty.purged_users u WHERE u.user_id = p_user) THEN
		outcome := 'deleted';
	ELSIF earlier.id IS NOT NULL THEN
		outcome := CASE WHEN (earlier.user_id, earlier.points, earlier.reason) = (p_user, p_points, p_reason)
			THEN 'repeated' ELSE 'key_taken' END;
	ELSIF (SELECT count(*) FROM loyalty.movements m WHERE m.user_id = p_user) <> p_seen THEN
		outcome := 'changed';
	ELSE
		INSERT INTO loyalty.movements (key, user_id, kind, points, reason, made_by)
		VALUES (p_key, p_user, 'correction', p_points, p_reason, p_by);
		outcome := 'made';
	END IF;
	SELECT count(*), COALESCE(sum(m.points) FILTER (
	           WHERE m.order_id IS NULL OR loyalty.is_usable(o.usable_from, now())), 0)::bigint
	  INTO movements, balance
	  FROM loyalty.movements m LEFT JOIN loyalty.orders o ON o.order_id = m.order_id
	 WHERE m.user_id = p_user;
END
$$;
"#;

pub(crate) fn ddl(pool: &PgPool) -> Ddl {
    Ddl::new(pool)
        .sql(SCHEMA_DDL)
        .sql(FUNCTIONS_DDL)
        .index(
            "loyalty.orders_user_id",
            "CREATE INDEX orders_user_id ON loyalty.orders (user_id)",
        )
        .index(
            "loyalty.partial_refunds_order_id",
            "CREATE INDEX partial_refunds_order_id ON loyalty.partial_refunds (order_id)",
        )
        .index(
            "loyalty.movements_user_id",
            "CREATE INDEX movements_user_id ON loyalty.movements (user_id, id)",
        )
        .index(
            "loyalty.movements_order_id",
            "CREATE INDEX movements_order_id ON loyalty.movements (order_id)",
        )
}
