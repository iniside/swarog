//! `erp` — hands paid store orders to the seller's ERP. `store.order_paid` and
//! `store.order_refunded` write the order outbox in the delivery transaction; the worker, outside
//! any transaction, searches the ERP for the order id before it creates and confirms the sales
//! order (with the address from `shippingapi::Shipments`), whose lines, the extras and the paid delivery among them,
//! add up to the amount paid; for a company or extras also with what `storeapi::Orders` says of them. After the confirm it tells the ERP that the
//! order is a present. It cancels it on refund, and raises an
//! attention row when the refund comes after the picking is done. `user.deleted` plants a
//! tombstone; with `ERP_ANONYMIZE_ON_DELETE` on, a worker anonymizes the deleted user's ERP
//! customers and clears what they wrote on the sales orders, again after each later run of an order job that may have made one. On the `erp-sync` schedule the sync worker feeds the ERP's products and levels to
//! `storeapi::CatalogFeed` and reports done pickings as shipped to `shippingapi::Shipments`.
//! A media worker of its own then sends the pictures and 3D models that changed, and a price worker the price
//! lists for companies to `storeapi::PriceLists`.
//! One adapter per process, chosen by `ERP_PROVIDER`: `fake` or `odoo` (JSON-2).

mod adapter;
mod admin;
mod anonymize;
mod config;
pub mod conformance;
mod demo;
mod demo_media;
mod extras;
mod fake;
mod feed;
mod media;
mod odoo;
mod prices;
mod projection;
mod secrets;
mod service;
mod sync;
mod worker;

pub use config::{
    ANONYMIZE_ENV, FAKE_PROVIDER, KNOWN_PROVIDERS, ODOO_DATABASE_ENV, ODOO_PROVIDER, ODOO_URL_ENV,
    OUTBOUND_ALLOWLIST_ENV, PROVIDER_ENV, SECRETS_KEK_ENV,
};
pub(crate) use service::Service;

use std::ffi::OsString;
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use lifecycle::{Context, Ddl, Module};
use sealing::Kek;
use shippingapi::Shipments;
use storeapi::{CatalogFeed, Orders, PriceLists};

const SCHEMA_CREATE_DDL: &str = "CREATE SCHEMA IF NOT EXISTS erp;";

const SCHEMA_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS erp.order_jobs (
	order_id        text        CONSTRAINT order_jobs_pkey PRIMARY KEY CHECK (octet_length(order_id) BETWEEN 1 AND 128),
	user_id         text        NOT NULL DEFAULT '',
	currency        text        NOT NULL DEFAULT '',
	total           bigint      NOT NULL DEFAULT 0,
	lines           jsonb,
	refunded_at     timestamptz,
	sent_at         timestamptz,
	reflected_at    timestamptz,
	state           text        NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'confirmed', 'cancelled', 'attention', 'parked')),
	erp_ref         text        NOT NULL DEFAULT '',
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS erp.order_job_deliveries (
	order_id   text   CONSTRAINT order_job_deliveries_pkey PRIMARY KEY REFERENCES erp.order_jobs (order_id),
	method_key text   NOT NULL,
	price      bigint NOT NULL,
	erp_ref    text
);

CREATE TABLE IF NOT EXISTS erp.order_job_companies (
	order_id   text CONSTRAINT order_job_companies_pkey PRIMARY KEY REFERENCES erp.order_jobs (order_id),
	company_id text NOT NULL
);

CREATE TABLE IF NOT EXISTS erp.attention (
	order_id   text        NOT NULL REFERENCES erp.order_jobs (order_id),
	reason     text        NOT NULL CHECK (reason IN ('refund_after_shipped', 'address_purged')),
	created_at timestamptz NOT NULL DEFAULT now(),
	cleared_at timestamptz,
	CONSTRAINT attention_pkey PRIMARY KEY (order_id, reason)
);

CREATE TABLE IF NOT EXISTS erp.purged_users (
	user_id       text        CONSTRAINT purged_users_pkey PRIMARY KEY,
	created_at    timestamptz NOT NULL DEFAULT now(),
	anonymized_at timestamptz
);

CREATE TABLE IF NOT EXISTS erp.fake_sales_orders (
	id           text        CONSTRAINT fake_sales_orders_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	reference    text        NOT NULL,
	customer     text        NOT NULL,
	address      jsonb       NOT NULL,
	currency     text        NOT NULL,
	lines        jsonb       NOT NULL,
	state        text        NOT NULL DEFAULT 'draft' CHECK (state IN ('draft', 'sale', 'cancel')),
	picking_done boolean     NOT NULL DEFAULT false,
	tracking     text        NOT NULL DEFAULT '',
	created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS erp.fake_sales_order_companies (
	sales_order_id text  CONSTRAINT fake_sales_order_companies_pkey PRIMARY KEY
		REFERENCES erp.fake_sales_orders (id) ON DELETE CASCADE,
	company_id     text  NOT NULL,
	name           text  NOT NULL,
	tax_number     text  NOT NULL,
	address        jsonb NOT NULL
);

CREATE TABLE IF NOT EXISTS erp.fake_products (
	external_ref text        CONSTRAINT fake_products_pkey PRIMARY KEY,
	title        text        NOT NULL,
	description  text        NOT NULL DEFAULT '',
	price        bigint      NOT NULL,
	currency     text        NOT NULL,
	active       boolean     NOT NULL DEFAULT true,
	level        bigint      NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS erp.fake_product_details (
	external_ref text        CONSTRAINT fake_product_details_pkey PRIMARY KEY,
	details      jsonb       NOT NULL
);

CREATE TABLE IF NOT EXISTS erp.sync_state (
	source           text        CONSTRAINT sync_state_pkey PRIMARY KEY,
	due              boolean     NOT NULL DEFAULT true,
	source_rev       bigint      NOT NULL DEFAULT 0,
	generation       integer     NOT NULL DEFAULT 0,
	lease_until      timestamptz NOT NULL DEFAULT to_timestamp(0),
	last_finished_at timestamptz,
	last_error       text
);
INSERT INTO erp.sync_state (source) VALUES ('erp') ON CONFLICT (source) DO NOTHING;

INSERT INTO erp.sync_state (source) VALUES ('erp-media') ON CONFLICT (source) DO NOTHING;

INSERT INTO erp.sync_state (source) VALUES ('erp-prices') ON CONFLICT (source) DO NOTHING;

CREATE TABLE IF NOT EXISTS erp.media_files (
	source  text NOT NULL,
	key     text NOT NULL,
	sha256  text,
	kind    text,
	refused text,
	CONSTRAINT media_files_pkey PRIMARY KEY (source, key)
);

CREATE TABLE IF NOT EXISTS erp.media_sent (
	source       text        NOT NULL,
	external_ref text        NOT NULL,
	fingerprint  text,
	tried_at     timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT media_sent_pkey PRIMARY KEY (source, external_ref)
);

CREATE TABLE IF NOT EXISTS erp.fake_media_files (
	key  text  CONSTRAINT fake_media_files_pkey PRIMARY KEY,
	data bytea NOT NULL
);

CREATE TABLE IF NOT EXISTS erp.fake_product_media (
	external_ref text    NOT NULL,
	position     integer NOT NULL,
	key          text    NOT NULL,
	alt_pl       text,
	alt_en       text,
	CONSTRAINT fake_product_media_pkey PRIMARY KEY (external_ref, position)
);

CREATE TABLE IF NOT EXISTS erp.fake_price_lists (
	reference text  CONSTRAINT fake_price_lists_pkey PRIMARY KEY,
	name      text  NOT NULL,
	currency  text  NOT NULL,
	rows      jsonb NOT NULL
);

CREATE TABLE IF NOT EXISTS erp.synced_products (
	external_ref text        CONSTRAINT synced_products_pkey PRIMARY KEY,
	retired_at   timestamptz,
	seen_at      timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS erp.picking_reports (
	picking_id  text        NOT NULL,
	tracking    text        NOT NULL,
	order_id    text        NOT NULL,
	outcome     text        NOT NULL CHECK (outcome IN ('shipped', 'conflict', 'rejected')),
	reported_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT picking_reports_pkey PRIMARY KEY (picking_id, tracking)
);

CREATE TABLE IF NOT EXISTS erp.skipped_products (
	source       text        NOT NULL,
	external_ref text        NOT NULL,
	reason       text        NOT NULL,
	seen_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT skipped_products_pkey PRIMARY KEY (source, external_ref)
);

CREATE TABLE IF NOT EXISTS erp.product_notes (
	source       text        NOT NULL,
	external_ref text        NOT NULL,
	note         text        NOT NULL,
	seen_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT product_notes_pkey PRIMARY KEY (source, external_ref)
);

CREATE TABLE IF NOT EXISTS erp.product_details (
	source  text        NOT NULL,
	erp_id  text        NOT NULL,
	details json        NOT NULL,
	read_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT product_details_pkey PRIMARY KEY (source, erp_id)
);

CREATE TABLE IF NOT EXISTS erp.anonymize_attempts (
	user_id         text        CONSTRAINT anonymize_attempts_pkey PRIMARY KEY,
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text
);
"#;

const SECRETS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS erp.secrets (
	name       text        CONSTRAINT secrets_pkey PRIMARY KEY,
	nonce      bytea       NOT NULL,
	sealed     bytea       NOT NULL,
	updated_at timestamptz NOT NULL DEFAULT now()
);
"#;

pub async fn set_odoo_key(pool: &sqlx::PgPool, kek: Option<OsString>, key: &str) -> anyhow::Result<()> {
    let kek = Kek::required(SECRETS_KEK_ENV, kek)?;
    if key.trim().is_empty() {
        anyhow::bail!("erp: the Odoo API key is empty");
    }
    Ddl::new(pool).sql(SCHEMA_CREATE_DDL).sql(SECRETS_DDL).run().await?;
    secrets::store_secret(pool, &kek, secrets::ODOO_API_KEY, key).await
}

type Workers = (tokio::sync::watch::Sender<bool>, Vec<tokio::task::JoinHandle<()>>);

pub struct ErpModule {
    provider: Option<String>,
    env: config::Env,
    svc: OnceLock<Arc<Service>>,
    odoo: OnceLock<Arc<odoo::OdooErp>>,
    anonymize: OnceLock<bool>,
    setup: Arc<OnceLock<admin::Setup>>,
    worker: Mutex<Option<Workers>>,
}

impl Default for ErpModule {
    fn default() -> Self {
        ErpModule::new()
    }
}

impl ErpModule {
    pub fn new() -> ErpModule {
        ErpModule::with_env(None, |name| std::env::var_os(name))
    }

    fn with_env(provider: Option<String>, env: config::Env) -> ErpModule {
        ErpModule {
            provider,
            env,
            svc: OnceLock::new(),
            odoo: OnceLock::new(),
            anonymize: OnceLock::new(),
            setup: Arc::new(OnceLock::new()),
            worker: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_provider(provider: &str) -> ErpModule {
        ErpModule::with_env(Some(provider.to_owned()), |_| None)
    }

    #[cfg(test)]
    pub(crate) fn with_test_env(env: config::Env) -> ErpModule {
        ErpModule::with_env(None, env)
    }

    fn provider_raw(&self) -> Option<String> {
        match &self.provider {
            Some(p) => Some(p.clone()),
            None => (self.env)(PROVIDER_ENV).and_then(|v: OsString| v.into_string().ok()),
        }
    }

    pub(crate) fn svc(&self) -> Arc<Service> {
        self.svc
            .get()
            .expect("erp.register must run before init/migrate")
            .clone()
    }
}

#[async_trait]
impl Module for ErpModule {
    fn name(&self) -> &str {
        "erp"
    }

    fn requires(&self) -> Vec<String> {
        vec!["store".into(), "shipping".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("erp requires a DB pool"))?
            .clone();
        if let Some(raw) = self.provider_raw().filter(|v| !v.trim().is_empty()) {
            config::provider_kind(Some(&raw))?;
        }
        self.svc
            .set(Arc::new(Service::new(pool)))
            .map_err(|_| anyhow::anyhow!("erp.register ran twice"))?;
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("erp requires a DB pool"))?;
        let kind = config::provider_kind(self.provider_raw().as_deref())?;
        let anonymize = config::anonymize_on_delete(self.env)?;
        let odoo_settings = match kind {
            config::ProviderKind::Fake => None,
            config::ProviderKind::Odoo => Some(config::odoo_settings(self.env)?),
        };
        let mut setup = admin::Setup {
            kind,
            url: odoo_settings.as_ref().map(|s| s.base.to_string()),
            database: odoo_settings.as_ref().map(|s| s.database.clone()),
            allowlist: config::text(self.env, OUTBOUND_ALLOWLIST_ENV)?,
            anonymize,
            kek: match &odoo_settings {
                Some(s) => Some(s.kek.clone()),
                None => Kek::from_env_value(SECRETS_KEK_ENV, (self.env)(SECRETS_KEK_ENV))?,
            },
            odoo: None,
        };
        Ddl::new(pool)
            .sql(SCHEMA_CREATE_DDL)
            .sql(SCHEMA_DDL)
            .sql(extras::EXTRAS_DDL)
            .sql(SECRETS_DDL)
            .index(
                "erp.order_jobs_due_idx",
                "CREATE INDEX order_jobs_due_idx ON erp.order_jobs (next_attempt_at) WHERE state = 'pending'",
            )
            .index(
                "erp.order_jobs_sent_user_idx",
                "CREATE INDEX order_jobs_sent_user_idx ON erp.order_jobs (user_id) WHERE sent_at IS NOT NULL",
            )
            .index(
                "erp.fake_sales_orders_reference_idx",
                "CREATE INDEX fake_sales_orders_reference_idx ON erp.fake_sales_orders (reference, created_at)",
            )
            .run()
            .await?;
        let adapter: Arc<dyn adapter::ErpAdapter> = match odoo_settings {
            None => config::fake_adapter(pool),
            Some(settings) => {
                let odoo = Arc::new(odoo::connect(pool, settings).await?);
                let _ = self.odoo.set(odoo.clone());
                setup.odoo = Some(odoo.clone());
                odoo
            }
        };
        let _ = self.svc().adapter.set(adapter);
        let _ = self.anonymize.set(anonymize);
        let _ = self.setup.set(setup);
        Ok(())
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();
        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::ErpAdmin::new(svc.clone(), self.setup.clone()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        let _ = svc.shipments.set(
            ctx.registry()
                .require::<dyn Shipments>(shippingapi::shipments_rpc::REGISTRY_KEY),
        );
        let _ = svc.catalog.set(
            ctx.registry()
                .require::<dyn CatalogFeed>(storeapi::catalog_feed_rpc::REGISTRY_KEY),
        );
        let _ = svc.price_lists.set(
            ctx.registry()
                .require::<dyn PriceLists>(storeapi::price_lists_rpc::REGISTRY_KEY),
        );
        let _ = svc
            .orders
            .set(ctx.registry().require::<dyn Orders>(storeapi::orders_rpc::REGISTRY_KEY));

        ctx.bus()
            .on_tx_raw(sync::SYNC_SUB, schedulerevents::FIRED.topic(), Arc::new(sync::SyncDue));

        ctx.bus().on_tx(
            projection::ORDER_PAID_SUB,
            &storeevents::ORDER_PAID,
            move |mut delivery, e: storeevents::OrderPaid| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    projection::on_order_paid(conn, &e).await
                })
            },
        );

        ctx.bus().on_tx(
            projection::ORDER_REFUNDED_SUB,
            &storeevents::ORDER_REFUNDED,
            move |mut delivery, e: storeevents::OrderRefunded| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    projection::on_order_refunded(conn, &e).await
                })
            },
        );

        ctx.bus().on_tx(
            projection::USER_DELETED_SUB,
            &accountsevents::USER_DELETED,
            move |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    projection::plant_purged_user(conn, &e.user_id).await
                })
            },
        );
        Ok(())
    }

    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        if self.svc().adapter.get().is_none() {
            anyhow::bail!("erp.migrate must resolve {PROVIDER_ENV} before start");
        }
        if let Some(odoo) = self.odoo.get() {
            odoo.check().await?;
        }
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let mut tasks = vec![
            worker::spawn_worker(self.svc(), stop_rx.clone()),
            sync::spawn_sync_worker(self.svc(), stop_rx.clone()),
            media::spawn_media_worker(self.svc(), stop_rx.clone()),
            prices::spawn_price_worker(self.svc(), stop_rx.clone()),
        ];
        if self.anonymize.get() == Some(&true) {
            tasks.push(anonymize::spawn_anonymize_worker(self.svc(), stop_rx));
        }
        *self.worker.lock().unwrap() = Some((stop_tx, tasks));
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        let worker = self.worker.lock().unwrap().take();
        if let Some((stop_tx, tasks)) = worker {
            worker::stop_worker(stop_tx, tasks).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
