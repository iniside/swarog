//! `store` — the real-world shop: catalog products keyed `(source, external_ref)` with one
//! offer each, the families a feeder groups them in, per-product stock levels with a feeder-monotonic `source_rev`, and stock
//! reservations with an expiry, orders with their lines and the paid transition, payment
//! providers behind one trait (a registry keyed by name), the `fake` and `stripe` providers, the payment
//! job outbox (refunds, checkout expiry), partial refunds with their limits and worker, the webhook ingress with its inbox, the
//! reconciliation worker, the price lists a feeder keeps for companies and what they make a cart cost, promo codes with the rule that prices a cart with one, product sets with theirs, and the customer's choice on an order with
//! a problem, the orders a subscription makes for a person, charged through `payments`, and what the providers paid out, matched to the orders.
//!
//! Available stock is `store.available(product_id)`: the level minus the live (unexpired)
//! reservations minus the committed paid lines. A reservation takes the product row locks in product-id order inside
//! `store.reserve`, so two checkouts racing for the last unit cannot both win.

mod admin;
mod capabilities;
mod card_on_order;
mod card_payment;
mod card_returns;
mod card_shares;
mod card_words;
mod card_worker;
mod cart_products;
mod cart_rule;
mod catalog;
mod charge_returns;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "no caller outside the tests until the admin saves the setting")
)]
mod code_with_sets;
mod codes;
mod company_approval_decisions;
mod company_approval_fit;
mod company_approval_purge;
mod company_approval_read;
mod company_approval_tables;
mod company_approvals;
mod company_checkout;
mod company_obstacle;
mod company_orders;
mod company_prices;
mod company_quote;
pub mod conformance;
mod delivery;
mod extra_offers;
mod facets;
mod fake;
mod fake_parts;
mod families;
mod family_cards;
mod family_reads;
mod family_sets;
mod fulfillment;
mod listing;
mod listing_read;
mod media;
mod media_lists;
mod media_route;
mod media_types;
mod method_change;
mod order_cards;
mod order_choices;
mod order_company;
mod order_delivery;
mod order_extras;
mod order_number;
mod order_promo;
mod order_read;
mod order_sets;
mod orders;
mod partial_refund_calls;
mod partial_refund_events;
mod partial_refund_worker;
mod partial_refunds;
mod payment_methods;
mod payments;
mod payout_checks;
mod payouts;
mod pretended_payout;
mod price_lists;
mod prices;
mod product_check;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "no caller outside the tests until the admin saves sets")
)]
mod product_sets;
mod promo_codes;
mod promo_rule;
mod providers;
mod quote;
mod ratings;
mod received;
mod reconcile;
mod recurring;
mod recurring_charges;
mod refund_problems;
mod refunds;
mod return_url;
mod returned_payments;
mod rfc3339;
mod search;
mod secrets;
mod service;
mod session_end;
mod set_rule;
mod shop_texts;
mod short_orders;
mod stock;
mod sweep;
mod vat;
mod webhooks;

pub use fake::{FakeAction, FakeProvider, HostedPage, FAKE};
pub use fake_parts::RefundAnswers;
pub use method_change::SessionState;
pub use orders::{PaidOutcome, VerifiedPayment, CHECKOUT_TTL};
pub use payment_methods::Method;
pub use payments::{
    CheckoutOrder, PartRefusal, PaymentProvider, PaymentStatus, ProviderError, ProviderFact, ProviderRefund,
    ProviderSession, RefundQuery, RefundRequest, RefundStanding, SignedWebhook, StatusQuery, VerifiedEvent,
    VerifiedReversal, WebhookSink,
};
pub use providers::stripe::{StripeProvider, STRIPE};
pub use refunds::{JobOutcome, ReversalOutcome, AUTO_REFUND_AFTER_ENV};
pub use return_url::{ReturnOrigins, RETURN_ORIGINS_ENV};
pub(crate) use service::Service;
pub use webhooks::WebhookOutcome;

use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use companiesapi::CompanyDirectory;
use giftcardsapi::Holds;
use lifecycle::{Context, Ddl, Module};
use paymentsapi::{Charges, Payouts};
use promo_rule::SMALLEST_PAYABLE_ENV;
use sealing::Kek;
use storeapi::{
    CatalogFeed, Fulfillment, OrderProblems, Orders, PartialRefunds, PriceLists, RecurringOrders, Storefront,
};

/// `offers_window_check` is matched by name in `catalog.rs` to answer `Status::Invalid`.
const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS store;

CREATE TABLE IF NOT EXISTS store.products (
	id           text        CONSTRAINT products_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	source       text        NOT NULL CHECK (octet_length(source) BETWEEN 1 AND 32),
	external_ref text        NOT NULL CHECK (octet_length(external_ref) BETWEEN 1 AND 128),
	kind         text        NOT NULL CHECK (kind IN ('physical')),
	title        text        NOT NULL CHECK (octet_length(title) BETWEEN 1 AND 200),
	description  text        NOT NULL CHECK (octet_length(description) <= 4096),
	retired_at   timestamptz,
	created_at   timestamptz NOT NULL DEFAULT now(),
	updated_at   timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT products_source_ref_key UNIQUE (source, external_ref)
);

CREATE TABLE IF NOT EXISTS store.offers (
	product_id      text        CONSTRAINT offers_pkey PRIMARY KEY REFERENCES store.products (id),
	price           bigint      NOT NULL CHECK (price BETWEEN 0 AND 1000000000),
	price_source    text        NOT NULL CHECK (price_source IN ('fiat')),
	currency        text        NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
	available_from  timestamptz,
	available_until timestamptz,
	active          boolean     NOT NULL,
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT offers_window_check
		CHECK (available_from IS NULL OR available_until IS NULL OR available_from < available_until)
);

CREATE TABLE IF NOT EXISTS store.stock_levels (
	product_id text        CONSTRAINT stock_levels_pkey PRIMARY KEY REFERENCES store.products (id),
	level      bigint      NOT NULL CHECK (level >= 0),
	source_rev bigint      NOT NULL,
	updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS store.reservations (
	hold_id    text        NOT NULL CHECK (octet_length(hold_id) BETWEEN 1 AND 128),
	product_id text        NOT NULL REFERENCES store.products (id),
	quantity   bigint      NOT NULL CHECK (quantity > 0),
	expires_at timestamptz NOT NULL,
	CONSTRAINT reservations_pkey PRIMARY KEY (hold_id, product_id)
);

CREATE TABLE IF NOT EXISTS store.orders (
	id              text        CONSTRAINT orders_pkey PRIMARY KEY,
	user_id         text        NOT NULL CHECK (octet_length(user_id) BETWEEN 1 AND 128),
	idempotency_key text        NOT NULL CHECK (octet_length(idempotency_key) BETWEEN 1 AND 128),
	source          text        NOT NULL CHECK (octet_length(source) BETWEEN 1 AND 32),
	state           text        NOT NULL
		CHECK (state IN ('pending', 'paid', 'fulfilled', 'refunded', 'chargeback', 'cancelled')),
	currency        text        NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
	total           bigint      NOT NULL CHECK (total >= 0),
	expires_at      timestamptz NOT NULL,
	paid_provider   text,
	payment_ref     text,
	paid_at         timestamptz,
	cancelled_at    timestamptz,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT orders_user_key_key UNIQUE (user_id, idempotency_key)
);

CREATE TABLE IF NOT EXISTS store.order_attention (
	order_id text        NOT NULL REFERENCES store.orders (id),
	reason   text        NOT NULL
		CHECK (reason IN ('out_of_stock', 'paid_after_cancel', 'refund_failed', 'payment_mismatch')),
	since    timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT order_attention_pkey PRIMARY KEY (order_id, reason)
);

CREATE TABLE IF NOT EXISTS store.payment_mismatches (
	provider    text        NOT NULL,
	payment_ref text        NOT NULL,
	order_id    text        NOT NULL REFERENCES store.orders (id),
	amount      bigint      NOT NULL,
	currency    text        NOT NULL,
	created_at  timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT payment_mismatches_pkey PRIMARY KEY (provider, payment_ref)
);

CREATE TABLE IF NOT EXISTS store.secrets (
	name       text        CONSTRAINT secrets_pkey PRIMARY KEY,
	nonce      bytea       NOT NULL,
	sealed     bytea       NOT NULL,
	updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS store.payment_sessions (
	order_id     text        CONSTRAINT payment_sessions_pkey PRIMARY KEY REFERENCES store.orders (id),
	provider     text        NOT NULL,
	session_id   text,
	redirect_url text,
	created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS store.payment_jobs (
	id              text        CONSTRAINT payment_jobs_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	kind            text        NOT NULL CHECK (kind IN ('refund', 'expire_checkout')),
	order_id        text        NOT NULL REFERENCES store.orders (id),
	provider        text        NOT NULL,
	ref             text        NOT NULL,
	amount          bigint,
	currency        text,
	state           text        NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'done', 'parked')),
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT payment_jobs_key UNIQUE (kind, provider, ref)
);

CREATE TABLE IF NOT EXISTS store.order_reversals (
	order_id     text        NOT NULL REFERENCES store.orders (id),
	reason       text        NOT NULL CHECK (reason IN ('refund', 'chargeback')),
	provider     text        NOT NULL,
	reversal_ref text        NOT NULL,
	created_at   timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT order_reversals_pkey PRIMARY KEY (order_id, reason)
);

CREATE TABLE IF NOT EXISTS store.fulfillments (
	order_id        text        CONSTRAINT fulfillments_pkey PRIMARY KEY REFERENCES store.orders (id),
	fulfiller       text        NOT NULL,
	idempotency_key text        NOT NULL,
	created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS store.fake_sessions (
	id         text        CONSTRAINT fake_sessions_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	order_id   text        NOT NULL,
	amount     bigint      NOT NULL,
	currency   text        NOT NULL,
	expires_at timestamptz NOT NULL,
	state      text        NOT NULL DEFAULT 'open'
		CHECK (state IN ('open', 'paid', 'expired', 'refunded', 'chargeback')),
	return_url text,
	created_at timestamptz NOT NULL DEFAULT now(),
	updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS store.fake_refunds (
	idempotency_key text        CONSTRAINT fake_refunds_pkey PRIMARY KEY,
	session_id      text        NOT NULL,
	reversal_ref    text,
	rejected        text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	CHECK ((reversal_ref IS NULL) <> (rejected IS NULL))
);

CREATE TABLE IF NOT EXISTS store.webhook_inbox (
	provider    text        NOT NULL,
	event_id    text        NOT NULL,
	order_id    text,
	received_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT webhook_inbox_pkey PRIMARY KEY (provider, event_id)
);

CREATE TABLE IF NOT EXISTS store.early_reversals (
	provider     text        NOT NULL,
	payment_ref  text        NOT NULL,
	reason       text        NOT NULL CHECK (reason IN ('refund', 'chargeback')),
	order_id     text        NOT NULL REFERENCES store.orders (id),
	reversal_ref text        NOT NULL,
	created_at   timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT early_reversals_pkey PRIMARY KEY (provider, payment_ref, reason)
);

CREATE TABLE IF NOT EXISTS store.payment_checks (
	order_id        text        CONSTRAINT payment_checks_pkey PRIMARY KEY REFERENCES store.orders (id),
	provider        text        NOT NULL,
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS store.session_takeovers (
	order_id        text        NOT NULL REFERENCES store.orders (id),
	provider        text        NOT NULL,
	attempts        integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL,
	CONSTRAINT session_takeovers_pkey PRIMARY KEY (order_id, provider)
);

CREATE TABLE IF NOT EXISTS store.order_lines (
	order_id     text    NOT NULL REFERENCES store.orders (id),
	idx          integer NOT NULL CHECK (idx >= 0),
	product_id   text    NOT NULL REFERENCES store.products (id),
	kind         text    NOT NULL,
	external_ref text    NOT NULL,
	title        text    NOT NULL,
	quantity     bigint  NOT NULL CHECK (quantity > 0),
	unit_price   bigint  NOT NULL CHECK (unit_price >= 0),
	committed    boolean NOT NULL DEFAULT false,
	CONSTRAINT order_lines_pkey PRIMARY KEY (order_id, idx)
);
"#;

/// `store.available(p.id)` of every row of `store.products p` at once, over [`bulk_stock_join`]. The
/// function decides for orders and reservations; a read of many products uses this form of it.
macro_rules! bulk_available {
    () => {
        "(COALESCE(sl.level, 0) - COALESCE(rs.quantity, 0)::bigint - COALESCE(cl.quantity, 0)::bigint)"
    };
}

/// Joins to `store.products p` what [`bulk_available`] reads, each table grouped once.
macro_rules! bulk_stock_join {
    () => {
        "LEFT JOIN store.stock_levels sl ON sl.product_id = p.id \
         LEFT JOIN (SELECT r.product_id, sum(r.quantity) AS quantity FROM store.reservations r \
                     WHERE r.expires_at > now() GROUP BY r.product_id) rs ON rs.product_id = p.id \
         LEFT JOIN (SELECT l.product_id, sum(l.quantity) AS quantity FROM store.order_lines l \
                     WHERE l.committed GROUP BY l.product_id) cl ON cl.product_id = p.id "
    };
}

pub(crate) use {bulk_available, bulk_stock_join};

const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.available(p_product text) RETURNS bigint
LANGUAGE sql STABLE AS $fn$
	SELECT COALESCE((SELECT s.level FROM store.stock_levels s WHERE s.product_id = p_product), 0)
	     - COALESCE((SELECT sum(r.quantity) FROM store.reservations r
	                  WHERE r.product_id = p_product AND r.expires_at > now()), 0)::bigint
	     - COALESCE((SELECT sum(l.quantity) FROM store.order_lines l
	                  WHERE l.product_id = p_product AND l.committed), 0)::bigint
$fn$;

CREATE OR REPLACE FUNCTION store.reserve(
	p_hold text, p_products text[], p_quantities bigint[], p_ttl_seconds double precision
) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_id text;
BEGIN
	-- Locks in product-id order, so multi-line holds over the same products never deadlock.
	PERFORM 1 FROM store.products p WHERE p.id = ANY (p_products) ORDER BY p.id FOR NO KEY UPDATE;

	SELECT l.pid INTO v_id FROM unnest(p_products) AS l(pid)
	  LEFT JOIN store.products p ON p.id = l.pid
	 WHERE p.id IS NULL ORDER BY l.pid LIMIT 1;
	IF v_id IS NOT NULL THEN
		RETURN 'unknown:' || v_id;
	END IF;

	SELECT p.id INTO v_id FROM store.products p
	 WHERE p.id = ANY (p_products) AND p.retired_at IS NOT NULL ORDER BY p.id LIMIT 1;
	IF v_id IS NOT NULL THEN
		RETURN 'retired:' || v_id;
	END IF;

	SELECT l.pid INTO v_id
	  FROM (SELECT u.pid, sum(u.qty) AS qty FROM unnest(p_products, p_quantities) AS u(pid, qty)
	         GROUP BY u.pid) l
	 WHERE store.available(l.pid) < l.qty ORDER BY l.pid LIMIT 1;
	IF v_id IS NOT NULL THEN
		RETURN 'short:' || v_id;
	END IF;

	INSERT INTO store.reservations (hold_id, product_id, quantity, expires_at)
	SELECT p_hold, u.pid, sum(u.qty), now() + make_interval(secs => p_ttl_seconds)
	  FROM unnest(p_products, p_quantities) AS u(pid, qty)
	 GROUP BY u.pid;
	RETURN 'ok';
END
$fn$;
"#;

#[derive(Default)]
pub struct StoreModule {
    svc: OnceLock<Arc<Service>>,
    fake: OnceLock<Arc<FakeProvider>>,
    stripe: OnceLock<Arc<StripeProvider>>,
    kek: OnceLock<Option<Kek>>,
    worker: Mutex<Option<(tokio::sync::watch::Sender<bool>, tokio::task::JoinHandle<()>)>>,
}

/// The KEK the store's secrets are sealed under; unset refuses secret writes and leaves the fake
/// provider unregistered.
pub const SECRETS_KEK_ENV: &str = "STORE_SECRETS_KEK";

impl StoreModule {
    pub fn new() -> StoreModule {
        StoreModule::default()
    }

    pub(crate) fn svc(&self) -> Arc<Service> {
        self.svc
            .get()
            .expect("store.register must run before init/migrate")
            .clone()
    }
}

#[async_trait]
impl Module for StoreModule {
    fn name(&self) -> &str {
        "store"
    }

    fn requires(&self) -> Vec<String> {
        vec!["companies".into(), "payments".into(), "giftcards".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("store requires a DB pool"))?
            .clone();
        let auto_refund_after = refunds::auto_refund_after(std::env::var(AUTO_REFUND_AFTER_ENV).ok().as_deref())?;
        let return_origins = ReturnOrigins::parse(std::env::var(RETURN_ORIGINS_ENV).ok().as_deref())?;
        let smallest_payable = promo_rule::smallest_payable(std::env::var(SMALLEST_PAYABLE_ENV).ok().as_deref())?;
        let mut svc = Service::new(pool.clone(), ctx.bus().clone(), auto_refund_after);
        svc.smallest_payable = smallest_payable;
        let svc = Arc::new(svc);
        svc.set_return_origins(return_origins);
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("store.register ran twice"))?;
        let kek = Kek::from_env_value(SECRETS_KEK_ENV, std::env::var_os(SECRETS_KEK_ENV))?;
        let _ = self.kek.set(kek);
        let fake = Arc::new(FakeProvider::unkeyed(pool, ""));
        fake.set_sink(Arc::new(webhooks::InProcessSink(Arc::downgrade(&svc))));
        let _ = self.fake.set(fake);
        let _ = self.stripe.set(Arc::new(StripeProvider::new()));
        ctx.registry()
            .provide::<dyn Storefront>(storeapi::storefront_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn CatalogFeed>(storeapi::catalog_feed_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn PriceLists>(storeapi::price_lists_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn Orders>(storeapi::orders_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn Fulfillment>(storeapi::fulfillment_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn PartialRefunds>(storeapi::partial_refunds_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn OrderProblems>(storeapi::order_problems_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn RecurringOrders>(storeapi::recurring_orders_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("store requires a DB pool"))?;
        Ddl::new(pool)
            .sql(SCHEMA_DDL)
            .sql(families::FAMILY_TABLES_DDL)
            .sql(FUNCTIONS_DDL)
            .sql(families::FAMILY_FUNCTIONS_DDL)
            .sql(order_cards::ORDER_CARDS_TABLES_DDL)
            .sql(order_cards::ORDER_CARDS_FUNCTIONS_DDL)
            .sql(shop_texts::SHOP_TEXTS_TABLES_DDL)
            .sql(shop_texts::SHOP_TEXTS_FUNCTIONS_DDL)
            .sql(delivery::DELIVERY_TABLES_DDL)
            .sql(delivery::DELIVERY_FUNCTIONS_DDL)
            .sql(delivery::DELIVERY_KIND_TABLES_DDL)
            .sql(delivery::DELIVERY_KIND_FUNCTIONS_DDL)
            .sql(extra_offers::EXTRA_OFFERS_DDL)
            .sql(order_delivery::ORDER_DELIVERY_TABLES_DDL)
            .sql(order_delivery::ORDER_DELIVERY_KIND_TABLES_DDL)
            .sql(order_delivery::ORDER_DELIVERY_DAYS_TABLES_DDL)
            .sql(order_extras::ORDER_EXTRAS_TABLES_DDL)
            .sql(vat::METHOD_VAT_TABLES_DDL)
            .sql(vat::METHOD_VAT_FUNCTIONS_DDL)
            .sql(vat::ORDER_VAT_TABLES_DDL)
            .sql(order_company::ORDER_COMPANY_TABLES_DDL)
            .sql(order_number::ORDER_NUMBER_TABLES_DDL)
            .sql(partial_refunds::PARTIAL_REFUND_TABLES_DDL)
            .sql(partial_refund_worker::REFUND_SENDS_DDL)
            .sql(returned_payments::RETURNED_PAYMENTS_DDL)
            .sql(fake_parts::FAKE_PARTS_DDL)
            .sql(fake::FAKE_METHODS_DDL)
            .sql(payment_methods::PAYMENT_METHOD_TABLES_DDL)
            .sql(payment_methods::PAYMENT_METHOD_FUNCTIONS_DDL)
            .sql(method_change::SESSION_CLOSINGS_DDL)
            .sql(session_end::SESSION_ENDS_DDL)
            .sql(refund_problems::REFUND_PROBLEMS_TABLES_DDL)
            .sql(card_returns::CARD_RETURNS_TABLES_DDL)
            .sql(charge_returns::FAILED_RETURNS_DDL)
            .sql(card_shares::CARD_SHARES_FUNCTIONS_DDL)
            .sql(partial_refunds::extras::REFUND_EXTRAS_DDL)
            .sql(refund_problems::REFUND_PROBLEMS_FUNCTIONS_DDL)
            .sql(partial_refunds::PARTIAL_REFUND_FUNCTIONS_DDL)
            .sql(refunds::REFUND_FUNCTIONS_DDL)
            .sql(charge_returns::FAILED_RETURNS_FUNCTIONS_DDL)
            .sql(media::MEDIA_TABLES_DDL)
            .sql(media::MEDIA_FUNCTIONS_DDL)
            .sql(media_lists::MEDIA_LIST_FUNCTIONS_DDL)
            .sql(prices::PRICE_TABLES_DDL)
            .sql(prices::PRICE_FUNCTIONS_DDL)
            .sql(price_lists::PRICE_LIST_TABLES_DDL)
            .sql(price_lists::PRICE_LIST_FUNCTIONS_DDL)
            .sql(company_prices::COMPANY_PRICE_LISTS_DDL)
            .sql(ratings::REVIEW_TOTALS_DDL)
            .sql(promo_codes::PROMO_CODE_TABLES_DDL)
            .sql(promo_codes::PROMO_CODE_FUNCTIONS_DDL)
            .sql(order_promo::ORDER_PROMO_TABLES_DDL)
            .sql(order_promo::ORDER_PROMO_FUNCTIONS_DDL)
            .sql(order_sets::ORDER_SET_TABLES_DDL)
            .sql(product_sets::PRODUCT_SET_TABLES_DDL)
            .sql(product_sets::PRODUCT_SET_FUNCTIONS_DDL)
            .sql(code_with_sets::CODE_WITH_SETS_TABLES_DDL)
            .sql(code_with_sets::CODE_WITH_SETS_FUNCTIONS_DDL)
            .sql(order_choices::ORDER_CHOICES_TABLES_DDL)
            .sql(order_choices::ORDER_CHOICES_FUNCTIONS_DDL)
            .sql(company_approval_tables::APPROVAL_TABLES_DDL)
            .sql(company_approval_tables::APPROVAL_FUNCTIONS_DDL)
            .sql(order_extras::ORDER_EXTRAS_FUNCTIONS_DDL)
            .sql(recurring::RECURRING_TABLES_DDL)
            .sql(recurring::RECURRING_FUNCTIONS_DDL)
            .sql(recurring_charges::RECURRING_CHARGES_DDL)
            .sql(recurring_charges::RECURRING_CHARGES_FUNCTIONS_DDL)
            .sql(payouts::PAYOUTS_DDL)
            .sql(payouts::PAYOUTS_FUNCTIONS_DDL)
            .sql(payout_checks::PAYOUT_CHECKS_DDL)
            .sql(payout_checks::PAYOUT_CHECKS_FUNCTIONS_DDL)
            .sql(card_on_order::CARD_ON_ORDER_FUNCTIONS_DDL)
            .sql(card_payment::CARD_PAYMENT_FUNCTIONS_DDL)
            .sql(card_worker::CARD_WORKER_FUNCTIONS_DDL)
            .sql(card_returns::CARD_RETURNS_FUNCTIONS_DDL)
            .index(
                "store.payout_missing_due_idx",
                "CREATE INDEX payout_missing_due_idx ON store.payout_missing (next_attempt_at) \
                 WHERE next_attempt_at IS NOT NULL",
            )
            .index(
                "store.payout_missing_paid_idx",
                "CREATE INDEX payout_missing_paid_idx ON store.payout_missing (paid_at, order_id) WHERE provider IS NOT NULL",
            )
            .index(
                "store.orders_paid_walk_idx",
                "CREATE INDEX orders_paid_walk_idx ON store.orders (paid_provider, paid_at, id) WHERE paid_at IS NOT NULL",
            )
            .index(
                "store.payouts_due_idx",
                "CREATE INDEX payouts_due_idx ON store.payouts (next_attempt_at) WHERE next_attempt_at IS NOT NULL",
            )
            .index(
                "store.payout_lines_paid_idx",
                "CREATE INDEX payout_lines_paid_idx ON store.payout_lines (paid_provider, paid_ref) \
                 WHERE paid_ref IS NOT NULL",
            )
            .index(
                "store.payout_lines_difference_idx",
                "CREATE INDEX payout_lines_difference_idx ON store.payout_lines (created_at) \
                 WHERE difference IS NOT NULL",
            )
            .index(
                "store.recurring_charges_due_idx",
                "CREATE INDEX recurring_charges_due_idx ON store.recurring_charges (next_attempt_at) \
                 WHERE next_attempt_at IS NOT NULL",
            )
            .index(codes::CODE_INDEX, codes::CODE_INDEX_DDL)
            .index(order_cards::ONE_CARD_INDEX, order_cards::ONE_CARD_INDEX_DDL)
            .index(order_cards::ORDER_INDEX, order_cards::ORDER_INDEX_DDL)
            .index(order_cards::DUE_INDEX, order_cards::DUE_INDEX_DDL)
            .index(card_returns::DUE_INDEX, card_returns::DUE_INDEX_DDL)
            .index(card_returns::ORDER_INDEX, card_returns::ORDER_INDEX_DDL)
            .index(card_worker::UNWATCHED_INDEX, card_worker::UNWATCHED_INDEX_DDL)
            .index(card_worker::OPEN_EXPIRIES_INDEX, card_worker::OPEN_EXPIRIES_INDEX_DDL)
            .index(
                "store.payment_mismatches_order_idx",
                "CREATE INDEX payment_mismatches_order_idx ON store.payment_mismatches (order_id)",
            )
            .index(
                "store.mismatch_returns_order_idx",
                "CREATE INDEX mismatch_returns_order_idx ON store.mismatch_returns (order_id)",
            )
            .index(
                "store.order_promo_codes_code_idx",
                "CREATE INDEX order_promo_codes_code_idx ON store.order_promo_codes (code) INCLUDE (order_id)",
            )
            .index(
                "store.product_set_products_product_idx",
                "CREATE INDEX product_set_products_product_idx ON store.product_set_products (product_id)",
            )
            .index(
                "store.price_history_open_key",
                "CREATE UNIQUE INDEX price_history_open_key ON store.price_history (product_id) WHERE ended_at IS NULL",
            )
            .index(
                "store.price_history_ended_idx",
                "CREATE INDEX price_history_ended_idx ON store.price_history (ended_at) WHERE ended_at IS NOT NULL",
            )
            .index(
                "store.media_files_idle_idx",
                "CREATE INDEX media_files_idle_idx ON store.media_files (idle_since)",
            )
            .index(
                "store.product_media_file_idx",
                "CREATE INDEX product_media_file_idx ON store.product_media (sha256)",
            )
            .index(
                "store.product_details_category_idx",
                "CREATE INDEX product_details_category_idx ON store.product_details (category_id)",
            )
            .index(
                "store.reservations_product_idx",
                "CREATE INDEX reservations_product_idx ON store.reservations (product_id, expires_at)",
            )
            .index(
                "store.reservations_expires_idx",
                "CREATE INDEX reservations_expires_idx ON store.reservations (expires_at)",
            )
            .index(
                "store.order_lines_committed_idx",
                "CREATE INDEX order_lines_committed_idx ON store.order_lines (product_id) WHERE committed",
            )
            .index(
                "store.order_lines_committed_quantity_idx",
                "CREATE INDEX order_lines_committed_quantity_idx ON store.order_lines (product_id) \
                 INCLUDE (quantity) WHERE committed",
            )
            .index(
                "store.orders_pending_expiry_idx",
                "CREATE INDEX orders_pending_expiry_idx ON store.orders (expires_at) WHERE state = 'pending'",
            )
            .index(
                "store.orders_user_created_idx",
                "CREATE INDEX orders_user_created_idx ON store.orders (user_id, created_at DESC, id DESC)",
            )
            .index(
                "store.order_companies_company_idx",
                "CREATE INDEX order_companies_company_idx ON store.order_companies (company_id, order_id)",
            )
            .index(
                "store.company_approvals_buyer_idx",
                "CREATE INDEX company_approvals_buyer_idx ON store.company_approvals \
                 (company_id, user_id, created_at DESC, id DESC)",
            )
            .index(
                "store.company_approvals_company_idx",
                "CREATE INDEX company_approvals_company_idx ON store.company_approvals \
                 (company_id, created_at DESC, id DESC)",
            )
            .index(
                "store.company_approvals_waiting_idx",
                "CREATE INDEX company_approvals_waiting_idx ON store.company_approvals (company_id, expires_at) \
                 WHERE state = 'waiting'",
            )
            .index(
                "store.company_approval_revisions_decider_idx",
                "CREATE INDEX company_approval_revisions_decider_idx ON store.company_approval_revisions (decided_by) \
                 WHERE decided_by IS NOT NULL",
            )
            .index(
                "store.company_approval_revisions_texts_idx",
                "CREATE INDEX company_approval_revisions_texts_idx ON store.company_approval_revisions (asked_at) \
                 WHERE note <> '' OR comment <> ''",
            )
            .index(
                "store.company_approval_orders_approval_idx",
                "CREATE INDEX company_approval_orders_approval_idx ON store.company_approval_orders (approval_id)",
            )
            .index(
                "store.payment_jobs_due_idx",
                "CREATE INDEX payment_jobs_due_idx ON store.payment_jobs (next_attempt_at) WHERE state = 'pending'",
            )
            .index(
                "store.payment_jobs_refund_order_idx",
                "CREATE INDEX payment_jobs_refund_order_idx ON store.payment_jobs (order_id) WHERE kind = 'refund'",
            )
            .index(partial_refunds::ORDER_INDEX, partial_refunds::ORDER_INDEX_DDL)
            .index(partial_refunds::DUE_INDEX, partial_refunds::DUE_INDEX_DDL)
            .index(
                "store.returned_payments_due_idx",
                "CREATE INDEX returned_payments_due_idx ON store.returned_payments (next_attempt_at) \
                 WHERE state <> 'settled'",
            )
            .index(
                "store.fake_partial_refunds_session_idx",
                "CREATE INDEX fake_partial_refunds_session_idx ON store.fake_partial_refunds (session_id)",
            )
            .index(
                "store.order_attention_reason_idx",
                "CREATE INDEX order_attention_reason_idx ON store.order_attention (reason, since)",
            )
            .index(
                "store.orders_payment_idx",
                "CREATE INDEX orders_payment_idx ON store.orders (paid_provider, payment_ref) WHERE payment_ref IS NOT NULL",
            )
            .index(
                "store.fake_sessions_order_idx",
                "CREATE INDEX fake_sessions_order_idx ON store.fake_sessions (order_id)",
            )
            .index(
                "store.payment_checks_due_idx",
                "CREATE INDEX payment_checks_due_idx ON store.payment_checks (next_attempt_at)",
            )
            .index(
                "store.session_takeovers_due_idx",
                "CREATE INDEX session_takeovers_due_idx ON store.session_takeovers (next_attempt_at)",
            )
            .run()
            .await
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let sweep: Arc<dyn bus::TxHandler> = Arc::new(sweep::ReservationSweep);
        ctx.bus()
            .on_tx_raw(sweep::RESERVATIONS_SUB, schedulerevents::FIRED.topic(), sweep);

        let svc = self.svc();
        let _ = svc.companies.set(
            ctx.registry()
                .require::<dyn CompanyDirectory>(companiesapi::company_directory_rpc::REGISTRY_KEY),
        );
        svc.connect_gift_cards(
            ctx.registry()
                .require::<dyn Holds>(giftcardsapi::holds_rpc::REGISTRY_KEY),
        )
        .map_err(|e| anyhow::anyhow!(e.msg))?;
        svc.connect_payments(
            ctx.registry()
                .require::<dyn Charges>(paymentsapi::charges_rpc::REGISTRY_KEY),
        )
        .map_err(|e| anyhow::anyhow!(e.msg))?;
        ctx.bus().on_tx(
            recurring_charges::CHARGE_CHANGED_SUB,
            &paymentsevents::CHARGE_CHANGED,
            |mut delivery, e: paymentsevents::ChargeChanged| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    recurring_charges::wake(conn, &e.caller, &e.key).await
                })
            },
        );
        ctx.bus().on_tx(
            recurring_charges::CHARGE_REVERSED_SUB,
            &paymentsevents::CHARGE_REVERSED,
            |mut delivery, e: paymentsevents::ChargeReversed| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    recurring_charges::wake(conn, &e.caller, &e.key).await
                })
            },
        );
        svc.connect_payouts(
            ctx.registry()
                .require::<dyn Payouts>(paymentsapi::payouts_rpc::REGISTRY_KEY),
        );
        ctx.bus().on_tx(
            payouts::PAYOUT_CHANGED_SUB,
            &paymentsevents::PAYOUT_CHANGED,
            |mut delivery, e: paymentsevents::PayoutChanged| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    payouts::heard(conn, &e.payout_id, &e.provider).await
                })
            },
        );
        ctx.bus().on_tx_raw(
            payout_checks::PAYOUTS_SUB,
            schedulerevents::FIRED.topic(),
            Arc::new(payout_checks::PayoutCheck),
        );
        let reconcile: Arc<dyn bus::TxHandler> = Arc::new(reconcile::ReconcileSweep {
            auto_refund_after: svc.auto_refund_after,
        });
        ctx.bus()
            .on_tx_raw(reconcile::RECONCILE_SUB, schedulerevents::FIRED.topic(), reconcile);
        ctx.bus().on_tx(
            ratings::TOTALS_SUB,
            &opinionsevents::TOTALS_CHANGED,
            |mut delivery, e: opinionsevents::TotalsChanged| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    ratings::keep_newest(conn, &e).await
                })
            },
        );
        ctx.bus().on_tx(
            company_approval_purge::USER_DELETED_SUB,
            &accountsevents::USER_DELETED,
            |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    company_approval_purge::purge_user(conn, &e.user_id).await
                })
            },
        );
        let fake = self
            .fake
            .get()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("store.register must run before init"))?;
        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::StoreAdmin::new(
            svc.clone(),
            fake.clone(),
            self.stripe
                .get()
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("store.register must run before init"))?,
            self.kek.get().cloned().flatten(),
        ));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        ctx.mount(webhooks::router(svc.clone(), Some(fake)));
        ctx.mount(media_route::router(svc.clone()));
        for op in storeapi::storefront_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| {
                storerpc::storefront_rpc::register_server(server, svc.clone());
                storerpc::catalog_feed_rpc::register_server(server, svc.clone());
                storerpc::price_lists_rpc::register_server(server, svc.clone());
                storerpc::orders_rpc::register_server(server, svc.clone());
                storerpc::fulfillment_rpc::register_server(server, svc.clone());
                storerpc::partial_refunds_rpc::register_server(server, svc.clone());
                storerpc::order_problems_rpc::register_server(server, svc.clone());
                storerpc::recurring_orders_rpc::register_server(server, svc);
            }),
        );
        ctx.contribute(
            opsapi::DESCRIBE_SLOT,
            opsapi::DescribeManifest::concat([
                storerpc::storefront_rpc::describe(),
                storerpc::catalog_feed_rpc::describe(),
                storerpc::price_lists_rpc::describe(),
                storerpc::orders_rpc::describe(),
                storerpc::fulfillment_rpc::describe(),
                storerpc::partial_refunds_rpc::describe(),
                storerpc::order_problems_rpc::describe(),
                storerpc::recurring_orders_rpc::describe(),
            ]),
        );
        Ok(())
    }

    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        if let (Some(fake), Some(Some(kek))) = (self.fake.get(), self.kek.get()) {
            arm_fake(&self.svc(), fake, kek).await;
        }
        if let (Some(stripe), Some(Some(kek))) = (self.stripe.get(), self.kek.get()) {
            arm_stripe(&self.svc(), stripe, kek).await;
        }
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let task = reconcile::spawn_worker(self.svc(), stop_rx);
        *self.worker.lock().unwrap() = Some((stop_tx, task));
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        let worker = self.worker.lock().unwrap().take();
        if let Some((stop_tx, task)) = worker {
            reconcile::stop_worker(stop_tx, task).await;
        }
        Ok(())
    }
}

/// Keys the fake with its sealed webhook secret and registers it; returns whether it is registered.
pub(crate) async fn arm_fake(svc: &Service, fake: &Arc<FakeProvider>, kek: &Kek) -> bool {
    match secrets::load_secret(&svc.pool, kek, secrets::FAKE_WEBHOOK_SECRET).await {
        Ok(Some(secret)) => {
            fake.set_secret(secret.as_bytes());
            if svc.provider(FAKE).is_some() {
                return true;
            }
            match svc.add_provider(fake.clone()) {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(error = %e.msg, "store: the fake provider was not registered");
                    false
                }
            }
        }
        Ok(None) => false,
        Err(e) => {
            tracing::warn!(error = %e, "store: the fake provider stays unregistered");
            false
        }
    }
}

/// Keys the Stripe provider with its sealed secret key and webhook secret and registers it once
/// both open; returns whether it is registered.
pub(crate) async fn arm_stripe(svc: &Service, stripe: &Arc<StripeProvider>, kek: &Kek) -> bool {
    let key = secrets::load_secret(&svc.pool, kek, secrets::STRIPE_SECRET_KEY).await;
    let hook = secrets::load_secret(&svc.pool, kek, secrets::STRIPE_WEBHOOK_SECRET).await;
    match (key, hook) {
        (Ok(Some(key)), Ok(Some(hook))) => {
            stripe.set_api_key(&key);
            stripe.set_webhook_secret(hook.as_bytes());
            if svc.provider(STRIPE).is_some() {
                return true;
            }
            match svc.add_provider(stripe.clone()) {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(error = %e.msg, "store: the stripe provider was not registered");
                    false
                }
            }
        }
        (Err(e), _) | (_, Err(e)) => {
            tracing::warn!(error = %e, "store: the stripe provider stays unregistered");
            false
        }
        _ => false,
    }
}

#[cfg(test)]
mod capability_tests;
#[cfg(test)]
mod checkout_code_tests;
#[cfg(test)]
mod checkout_sets_tests;
#[cfg(test)]
mod delivery_goods_tests;
#[cfg(test)]
mod families_tests;
#[cfg(test)]
mod family_reads_tests;
#[cfg(test)]
mod listing_measure_tests;
#[cfg(test)]
mod listing_search_tests;
#[cfg(test)]
mod listing_tests;
#[cfg(test)]
mod order_cancel_tests;
#[cfg(test)]
mod order_tests;
#[cfg(test)]
mod partial_refund_call_tests;
#[cfg(test)]
mod partial_refund_tests;
#[cfg(test)]
mod partial_refund_worker_tests;
#[cfg(test)]
mod payment_tests;
#[cfg(test)]
mod return_url_tests;
#[cfg(test)]
mod returned_payments_tests;
#[cfg(test)]
mod secret_tests;
#[cfg(test)]
mod shop_texts_tests;
#[cfg(test)]
mod spent_session_tests;
#[cfg(test)]
mod stock_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod webhook_tests;
