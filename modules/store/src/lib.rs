//! `store` — the real-world shop: catalog products keyed `(source, external_ref)` with one
//! offer each, per-product stock levels with a feeder-monotonic `source_rev`, and stock
//! reservations with an expiry, and orders with their lines and the paid transition.
//!
//! Available stock is `store.available(product_id)`: the level minus the live (unexpired)
//! reservations minus the committed paid lines. A reservation takes the product row locks in product-id order inside
//! `store.reserve`, so two checkouts racing for the last unit cannot both win.

mod catalog;
mod orders;
mod rfc3339;
mod service;
mod stock;
mod sweep;

pub use orders::{PaidOutcome, VerifiedPayment, CHECKOUT_TTL};
pub use service::Service;

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use lifecycle::{Context, Ddl, Module};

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
	attention       text        CHECK (attention IN ('out_of_stock', 'paid_after_cancel', 'refund_failed')),
	attention_since timestamptz,
	paid_provider   text,
	payment_ref     text,
	paid_at         timestamptz,
	cancelled_at    timestamptz,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT orders_user_key_key UNIQUE (user_id, idempotency_key),
	CONSTRAINT orders_attention_since_check CHECK ((attention IS NULL) = (attention_since IS NULL))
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
}

impl StoreModule {
    pub fn new() -> StoreModule {
        StoreModule::default()
    }

    pub fn svc(&self) -> Arc<Service> {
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
        Vec::new()
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("store requires a DB pool"))?
            .clone();
        self.svc
            .set(Arc::new(Service::new(pool, ctx.bus().clone())))
            .map_err(|_| anyhow::anyhow!("store.register ran twice"))?;
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("store requires a DB pool"))?;
        Ddl::new(pool)
            .sql(SCHEMA_DDL)
            .sql(FUNCTIONS_DDL)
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
                "store.orders_pending_expiry_idx",
                "CREATE INDEX orders_pending_expiry_idx ON store.orders (expires_at) WHERE state = 'pending'",
            )
            .run()
            .await
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let sweep: Arc<dyn bus::TxHandler> = Arc::new(sweep::ReservationSweep);
        ctx.bus()
            .on_tx_raw(sweep::RESERVATIONS_SUB, schedulerevents::FIRED.topic(), sweep);
        Ok(())
    }
}

#[cfg(test)]
mod order_tests;
#[cfg(test)]
mod stock_tests;
#[cfg(test)]
mod tests;
