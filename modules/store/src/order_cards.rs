//! The part of an order that is paid with a gift card, and what is then left for a provider outside. A card is a means of
//! payment: the total of the order stays what it is, and only the amount a provider is asked for gets smaller.

/// The name the payment with a card has in the tables of payments. No customer sees or chooses it.
pub(crate) const BY_CARD: &str = "giftcards";

/// `order_cards`: a card put on an order; a new row for each attempt, and its `id` is the key of the hold at `giftcards`.
/// A repeated call must ask the same, so what was asked stays: `user_id`, `card_id`, `currency`, `at_most`, `least_left`.
/// `card_number` is what people call the card by. `reason` is why the attempt was refused or the card released.
/// `asking`: the hold has no answer yet. `held`: `amount` is off the card. `removing`: the customer takes the card off and the
/// session at the provider is being closed. `spending`: the order is paid and `giftcards` is still to be told. `releasing`: the
/// card no longer pays and `giftcards` is still to be told. `spent` and `released` are ends, and so is `refused`: the order is
/// paid, but `giftcards` says that the hold is not there or of another amount, which an operator has to settle. Nothing is to be asked while
/// `next_attempt_at` is null. The words have no closed list, as a constraint of a table that is there cannot be widened.
///
/// `payment_session_amounts`: what each session was opened for. A session of an older store has no row and was opened for
/// the total.
pub(crate) const ORDER_CARDS_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.order_cards (
	id              text        CONSTRAINT order_cards_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	order_id        text        NOT NULL REFERENCES store.orders (id),
	user_id         text        NOT NULL,
	card_id         text        NOT NULL,
	card_number     text,
	currency        text        NOT NULL,
	at_most         bigint      NOT NULL CHECK (at_most > 0),
	least_left      bigint      NOT NULL CHECK (least_left >= 0),
	state           text        NOT NULL DEFAULT 'asking',
	amount          bigint,
	reason          text,
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz,
	last_error      text,
	held_at         timestamptz,
	spent_at        timestamptz,
	released_at     timestamptz,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT order_cards_amount_check CHECK (amount BETWEEN 1 AND at_most),
	CONSTRAINT order_cards_counted_check CHECK (amount IS NOT NULL OR state IN ('asking', 'releasing', 'released'))
);

CREATE TABLE IF NOT EXISTS store.payment_session_amounts (
	order_id   text        NOT NULL REFERENCES store.orders (id) ON DELETE CASCADE,
	provider   text        NOT NULL,
	session_id text        NOT NULL,
	amount     bigint      NOT NULL,
	created_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT payment_session_amounts_pkey PRIMARY KEY (order_id, provider, session_id)
);
"#;

/// A caller that decides by an amount reads it in a statement after the one that takes the order's lock: a snapshot older
/// than the lock misses the card its last holder put on.
pub(crate) const ORDER_CARDS_FUNCTIONS_DDL: &str = r#"
-- What the card on the order pays, NULL without one. Every state but these three counts.
CREATE OR REPLACE FUNCTION store.card_part(p_order text) RETURNS bigint
LANGUAGE sql STABLE AS $fn$
	SELECT c.amount FROM store.order_cards c
	 WHERE c.order_id = p_order AND c.state NOT IN ('asking', 'releasing', 'released')
$fn$;

-- What a provider outside is asked for: the total less what the card pays.
CREATE OR REPLACE FUNCTION store.provider_due(p_order text) RETURNS bigint
LANGUAGE sql STABLE AS $fn$
	SELECT o.total - COALESCE(store.card_part(o.id), 0) FROM store.orders o WHERE o.id = p_order
$fn$;

-- What the payment that paid the order at this provider was worth. Without a card it is the total.
CREATE OR REPLACE FUNCTION store.payment_amount(p_order text, p_provider text) RETURNS bigint
LANGUAGE sql STABLE AS $fn$
	SELECT COALESCE(CASE WHEN p_provider = 'giftcards' THEN store.card_part(p_order) END, store.provider_due(p_order))
$fn$;

-- Locks the products of the order in the order of their ids and then the order, as every writer of a paid order does.
CREATE OR REPLACE FUNCTION store.lock_order_with_products(p_order text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $fn$
BEGIN
	PERFORM 1 FROM store.products p
	 WHERE p.id IN (SELECT l.product_id FROM store.order_lines l WHERE l.order_id = p_order)
	 ORDER BY p.id FOR NO KEY UPDATE;
	PERFORM 1 FROM store.orders o WHERE o.id = p_order FOR UPDATE;
END
$fn$;
"#;

/// At most one card of an order is not released.
pub(crate) const ONE_CARD_INDEX: &str = "store.order_cards_standing_key";
pub(crate) const ONE_CARD_INDEX_DDL: &str =
    "CREATE UNIQUE INDEX order_cards_standing_key ON store.order_cards (order_id) WHERE state <> 'released'";

pub(crate) const ORDER_INDEX: &str = "store.order_cards_order_idx";
pub(crate) const ORDER_INDEX_DDL: &str =
    "CREATE INDEX order_cards_order_idx ON store.order_cards (order_id, created_at)";

pub(crate) const DUE_INDEX: &str = "store.order_cards_due_idx";
pub(crate) const DUE_INDEX_DDL: &str =
    "CREATE INDEX order_cards_due_idx ON store.order_cards (next_attempt_at) WHERE next_attempt_at IS NOT NULL";

#[cfg(test)]
#[path = "order_cards_tests.rs"]
pub(crate) mod tests;
