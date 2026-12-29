//! Schema `giftcards` and the rules every writer of it keeps.
//!
//! A restarted older process writes its own version of the functions it knows again, so a new rule goes into a
//! function with a new name, and a new consequence of a deleted account into a subscription of its own.
//!
//! **Locks.** First the lock of the account (`giftcards.lock_user`), for a writer that gives an account something, then
//! the row of a hold or a purchase, then the rows of `cards`, several in the order of their ids. A writer that only changes what is on a card needs
//! no lock of the account.
//!
//! - `settings`: what the operator set, a JSON value per name; `giftcards.switched_on` says what a missing one means,
//!   and `selling::Sold` is what is under `selling`. Every change of a row adds one to `version` and names who made it (`updated_by`), and a writer names the version
//!   it saw.
//! - `cards`: a card, made once per `key`, which its maker names. `origin` is an open list. `number` is what people call
//!   it by, and random, so it does not tell how many there are. `value` is what it was made with and never changes.
//!   `user_id` is the account it belongs to, since `owned_since`; it is set once and goes only with the account. A card
//!   nobody has yet is opened by the code whose digest is `code_digest`, or by nothing while that is empty; a new digest
//!   ends the old code. The digest stays when the card is added, so the owner can repeat the call. The card is stopped while `blocked_at` is
//!   set, and for good once `closed_at` is.
//! - `movements`: the ledger of the cards. A row is only added, through `giftcards.add_movement`, which changes `balance`
//!   with it: the movements of a card always add up to its balance. `key` makes a movement happen once. `kind` is an
//!   open list. `order_id` names the order it belongs to. `reason` and `made_by` are for the operators alone. The
//!   movements of a card are added under its row, so their ids rise in the order they are committed.
//! - `holds`: what an order holds of a card, once per `key`, which the caller names. The columns up to `least_left` are what
//!   was asked for and are empty when the key was released before any hold; `card_id` can name a card that is not there.
//!   `held` ends as `released` or `spent` and never changes again. A refused hold is `released` from the start, with the
//!   answer in `refusal`. `amount` is off the balance while the hold is not released.
//! - `returns`: what was given back of a spent hold, together never more than its `amount`; written under its row.
//! - `operator_changes`: that an operator blocked or unblocked a card, and why; a row is only added, under the card's row,
//!   and the page that changes a card names the last one it saw (`admin_schema`).
//! - `wrong_codes`: how many wrong codes an account tried in the hour that began with the first of them, written under
//!   the account's lock. It goes with the account.
//! - `purchases`: the cards people bought for somebody (`sales_schema`).
//! - `sale_returns` and `sale_reversals`: sales taken back, and money of a sale that went back by itself (`returns_schema`).
//! - `purged_users`: the tombstone of a deleted account, planted under the account's lock (`giftcards.lock_user`).
//!   A writer that keeps something for an account takes that lock first and checks the tombstone under it, so nothing
//!   is stored for a deleted account, in either order.

use lifecycle::Ddl;
use sqlx::PgPool;

const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS giftcards;

CREATE TABLE IF NOT EXISTS giftcards.settings (
	name       text        CONSTRAINT settings_pkey PRIMARY KEY CHECK (name <> ''),
	value      jsonb       NOT NULL,
	version    bigint      NOT NULL DEFAULT 1,
	updated_by text        NOT NULL,
	updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS giftcards.cards (
	id          text        CONSTRAINT cards_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	key         text        NOT NULL CONSTRAINT cards_key UNIQUE CHECK (key <> ''),
	number      text        NOT NULL CONSTRAINT cards_number_key UNIQUE CHECK (number <> ''),
	origin      text        NOT NULL CHECK (origin <> ''),
	currency    text        NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
	value       bigint      NOT NULL CHECK (value > 0),
	balance     bigint      NOT NULL DEFAULT 0 CONSTRAINT cards_balance_check CHECK (balance >= 0),
	code_digest bytea       CONSTRAINT cards_code_key UNIQUE CHECK (octet_length(code_digest) = 32),
	user_id     text        CHECK (user_id <> ''),
	owned_since timestamptz,
	blocked_at  timestamptz,
	closed_at   timestamptz,
	created_at  timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT cards_owner_check CHECK ((user_id IS NULL) = (owned_since IS NULL))
);

CREATE TABLE IF NOT EXISTS giftcards.movements (
	id       bigint      GENERATED ALWAYS AS IDENTITY CONSTRAINT movements_pkey PRIMARY KEY,
	key      text        NOT NULL CONSTRAINT movements_key UNIQUE CHECK (key <> ''),
	card_id  text        NOT NULL REFERENCES giftcards.cards (id),
	kind     text        NOT NULL CHECK (kind <> ''),
	amount   bigint      NOT NULL CHECK (amount <> 0),
	order_id text,
	reason   text,
	made_by  text,
	at       timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS giftcards.holds (
	key        text        CONSTRAINT holds_pkey PRIMARY KEY CHECK (key <> ''),
	card_id    text,
	order_id   text,
	currency   text,
	at_most    bigint      CHECK (at_most > 0),
	least_left bigint      CHECK (least_left >= 0),
	state      text        NOT NULL CHECK (state IN ('held', 'released', 'spent')),
	refusal    text        CHECK (refusal <> ''),
	amount     bigint      NOT NULL DEFAULT 0 CHECK (amount >= 0),
	created_at timestamptz NOT NULL DEFAULT now(),
	ended_at   timestamptz,
	CONSTRAINT holds_standing_check CHECK (state = 'released' OR (amount > 0 AND card_id IS NOT NULL AND refusal IS NULL)),
	CONSTRAINT holds_end_check CHECK ((state = 'held') = (ended_at IS NULL))
);

CREATE TABLE IF NOT EXISTS giftcards.returns (
	hold_key text        NOT NULL REFERENCES giftcards.holds (key),
	key      text        NOT NULL CHECK (key <> ''),
	amount   bigint      NOT NULL CHECK (amount > 0),
	at       timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT returns_pkey PRIMARY KEY (hold_key, key)
);

CREATE TABLE IF NOT EXISTS giftcards.wrong_codes (
	user_id           text        CONSTRAINT wrong_codes_pkey PRIMARY KEY,
	window_started_at timestamptz NOT NULL,
	tries             integer     NOT NULL
);

CREATE TABLE IF NOT EXISTS giftcards.purged_users (
	user_id    text        CONSTRAINT purged_users_pkey PRIMARY KEY,
	created_at timestamptz NOT NULL DEFAULT now()
);
"#;

const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION giftcards.lock_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT pg_advisory_xact_lock(hashtextextended('giftcards.user/' || p_user, 0))
$$;

CREATE OR REPLACE FUNCTION giftcards.purge_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT giftcards.lock_user(p_user);
	INSERT INTO giftcards.purged_users (user_id) VALUES (p_user) ON CONFLICT (user_id) DO NOTHING
$$;

-- Whether the operator has gift cards on; they are off until somebody switches them on.
CREATE OR REPLACE FUNCTION giftcards.switched_on() RETURNS boolean
LANGUAGE sql STABLE AS $$
	SELECT EXISTS (SELECT 1 FROM giftcards.settings WHERE name = 'cards' AND value -> 'enabled' = 'true'::jsonb)
$$;

-- A card as its owner sees it (giftcardsapi::Card).
CREATE OR REPLACE FUNCTION giftcards.card_shown(c giftcards.cards) RETURNS json
LANGUAGE sql STABLE AS $$
	SELECT json_build_object(
		'id', c.id, 'number', c.number, 'currency', c.currency, 'value', c.value, 'balance', c.balance, 'held', 0,
		'state', CASE WHEN c.closed_at IS NOT NULL THEN 'closed' WHEN c.blocked_at IS NOT NULL THEN 'blocked'
		              ELSE 'active' END,
		'since', to_char(c.owned_since AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"'))
$$;

-- Adds a line to the ledger of a card and changes its balance with it; the balance after it. A line that would bring the
-- balance below zero and a key that is there already are errors.
CREATE OR REPLACE FUNCTION giftcards.add_movement(p_card text, p_key text, p_kind text, p_amount bigint, p_order text,
	p_reason text, p_by text) RETURNS bigint
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_balance bigint;
BEGIN
	UPDATE giftcards.cards c SET balance = c.balance + p_amount WHERE c.id = p_card RETURNING c.balance INTO v_balance;
	IF NOT FOUND THEN
		RAISE EXCEPTION 'giftcards: no card %', p_card;
	END IF;
	INSERT INTO giftcards.movements (key, card_id, kind, amount, order_id, reason, made_by)
	VALUES (p_key, p_card, p_kind, p_amount, p_order, p_reason, p_by);
	RETURN v_balance;
END
$$;

-- Makes a card once per key: for the account p_user, or else for whoever has the code of p_digest. 'made'; 'repeated' with
-- the card that was made under the key before; 'key taken' when that is another card than asked for; 'deleted' for a
-- deleted account.
CREATE OR REPLACE FUNCTION giftcards.make_card(p_key text, p_user text, p_digest bytea, p_origin text, p_currency text,
	p_value bigint, p_reason text, p_by text, OUT outcome text, OUT card_id text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_there giftcards.cards;
BEGIN
	IF p_user IS NOT NULL THEN
		PERFORM giftcards.lock_user(p_user);
		IF EXISTS (SELECT 1 FROM giftcards.purged_users u WHERE u.user_id = p_user) THEN
			outcome := 'deleted';
			RETURN;
		END IF;
	END IF;
	-- Another turn only when the random number belongs to another card.
	FOR turn IN 1..20 LOOP
		INSERT INTO giftcards.cards AS c (key, number, origin, currency, value, code_digest, user_id, owned_since)
		VALUES (p_key, (100000000 + floor(random() * 900000000))::bigint::text, p_origin, p_currency, p_value,
		        CASE WHEN p_user IS NULL THEN p_digest END, p_user, CASE WHEN p_user IS NOT NULL THEN now() END)
		ON CONFLICT DO NOTHING RETURNING c.id INTO card_id;
		IF FOUND THEN
			PERFORM giftcards.add_movement(card_id, 'loaded/' || card_id, 'loaded', p_value, NULL, p_reason, p_by);
			outcome := 'made';
			RETURN;
		END IF;
		SELECT * INTO v_there FROM giftcards.cards c WHERE c.key = p_key;
		IF FOUND THEN
			IF (v_there.origin, v_there.currency, v_there.value) = (p_origin, p_currency, p_value)
			   AND (CASE WHEN p_user IS NULL THEN v_there.code_digest IS NOT NULL OR v_there.user_id IS NULL
			             ELSE v_there.code_digest IS NULL AND v_there.user_id = p_user END) THEN
				outcome := 'repeated';
				card_id := v_there.id;
			ELSE
				outcome := 'key taken';
			END IF;
			RETURN;
		END IF;
	END LOOP;
	RAISE EXCEPTION 'giftcards: no free number for a card, or its code is there already';
END
$$;

-- Gives the card that a code opens to the account. 'added' or, when it was theirs already, 'there', both with the card;
-- 'off'; 'deleted' for a deleted account; 'too many tries' after p_tries wrong codes in an hour; 'no such code', which is
-- counted; 'too many cards'.
CREATE OR REPLACE FUNCTION giftcards.add_card(p_user text, p_digest bytea, p_tries integer, p_cards bigint,
	OUT outcome text, OUT card json)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_card giftcards.cards;
BEGIN
	IF NOT giftcards.switched_on() THEN
		outcome := 'off';
		RETURN;
	END IF;
	PERFORM giftcards.lock_user(p_user);
	IF EXISTS (SELECT 1 FROM giftcards.purged_users u WHERE u.user_id = p_user) THEN
		outcome := 'deleted';
		RETURN;
	END IF;
	IF EXISTS (SELECT 1 FROM giftcards.wrong_codes w WHERE w.user_id = p_user AND w.tries >= p_tries
	              AND w.window_started_at > now() - interval '1 hour') THEN
		outcome := 'too many tries';
		RETURN;
	END IF;
	SELECT * INTO v_card FROM giftcards.cards c
	 WHERE c.code_digest = p_digest AND c.closed_at IS NULL
	   AND (c.user_id = p_user OR (c.user_id IS NULL AND c.blocked_at IS NULL))
	   FOR UPDATE;
	IF NOT FOUND THEN
		INSERT INTO giftcards.wrong_codes AS w (user_id, window_started_at, tries) VALUES (p_user, now(), 1)
		ON CONFLICT (user_id) DO UPDATE
		   SET tries = CASE WHEN w.window_started_at <= now() - interval '1 hour' THEN 1 ELSE w.tries + 1 END,
		       window_started_at = CASE WHEN w.window_started_at <= now() - interval '1 hour' THEN now()
		                                ELSE w.window_started_at END;
		outcome := 'no such code';
		RETURN;
	END IF;
	IF v_card.user_id IS NOT NULL THEN
		outcome := 'there';
	ELSIF (SELECT count(*) FROM giftcards.cards c WHERE c.user_id = p_user AND c.balance > 0) >= p_cards THEN
		outcome := 'too many cards';
		RETURN;
	ELSE
		UPDATE giftcards.cards c SET user_id = p_user, owned_since = now() WHERE c.id = v_card.id RETURNING * INTO v_card;
		outcome := 'added';
	END IF;
	card := giftcards.card_shown(v_card);
END
$$;

-- Marks a deleted account, takes what is left off its cards and closes them.
CREATE OR REPLACE FUNCTION giftcards.close_cards(p_user text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_card record;
BEGIN
	PERFORM giftcards.purge_user(p_user);
	FOR v_card IN SELECT c.id, c.balance FROM giftcards.cards c WHERE c.user_id = p_user ORDER BY c.id FOR UPDATE LOOP
		IF v_card.balance > 0 THEN
			PERFORM giftcards.add_movement(v_card.id, 'account deleted/' || v_card.id, 'removed', -v_card.balance, NULL,
			                               NULL, NULL);
		END IF;
	END LOOP;
	UPDATE giftcards.cards SET closed_at = COALESCE(closed_at, now()), user_id = NULL, owned_since = NULL
	 WHERE user_id = p_user;
	DELETE FROM giftcards.wrong_codes WHERE user_id = p_user;
END
$$;
"#;

pub(crate) fn ddl(pool: &PgPool) -> Ddl {
    Ddl::new(pool)
        .sql(SCHEMA_DDL)
        .sql(FUNCTIONS_DDL)
        .sql(crate::holding::FUNCTIONS_DDL)
        .sql(crate::admin_schema::TABLES_DDL)
        .sql(crate::admin_schema::FUNCTIONS_DDL)
        .sql(crate::sales_schema::TABLES_DDL)
        .sql(crate::sales_schema::FUNCTIONS_DDL)
        .index(crate::sales_schema::DUE_INDEX, crate::sales_schema::DUE_INDEX_DDL)
        .sql(crate::returns_schema::TABLES_DDL)
        .sql(crate::returns_schema::FUNCTIONS_DDL)
        .index(crate::returns_schema::DUE_INDEX, crate::returns_schema::DUE_INDEX_DDL)
        .index(
            crate::returns_schema::STRANDED_INDEX,
            crate::returns_schema::STRANDED_INDEX_DDL,
        )
        .index(
            "giftcards.cards_created_at",
            "CREATE INDEX cards_created_at ON giftcards.cards (created_at DESC, id DESC)",
        )
        .index(
            "giftcards.operator_changes_card_id",
            "CREATE INDEX operator_changes_card_id ON giftcards.operator_changes (card_id, id)",
        )
        .index(
            "giftcards.cards_user_id",
            "CREATE INDEX cards_user_id ON giftcards.cards (user_id)",
        )
        .index(
            "giftcards.movements_card_id",
            "CREATE INDEX movements_card_id ON giftcards.movements (card_id, id)",
        )
        .index(
            "giftcards.holds_standing",
            "CREATE INDEX holds_standing ON giftcards.holds (card_id) WHERE state = 'held'",
        )
}
