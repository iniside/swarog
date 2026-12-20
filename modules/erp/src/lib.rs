//! `erp` — hands paid store orders to the seller's ERP. `store.order_paid` and
//! `store.order_refunded` write the order outbox in the delivery transaction; the worker, outside
//! any transaction, searches the ERP for the order id before it creates and confirms the sales
//! order (with the address from `shippingapi::Shipments`), cancels it on refund, and raises an
//! attention row when the refund comes after the picking is done. `user.deleted` plants a
//! tombstone. One adapter per process, chosen by `ERP_PROVIDER`.

mod adapter;
mod config;
mod fake;
mod projection;
mod service;
mod worker;

pub use config::{FAKE_PROVIDER, KNOWN_PROVIDERS, PROVIDER_ENV};
pub(crate) use service::Service;

use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use lifecycle::{Context, Ddl, Module};
use shippingapi::Shipments;

const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS erp;

CREATE TABLE IF NOT EXISTS erp.order_jobs (
	order_id        text        CONSTRAINT order_jobs_pkey PRIMARY KEY CHECK (octet_length(order_id) BETWEEN 1 AND 128),
	user_id         text        NOT NULL DEFAULT '',
	currency        text        NOT NULL DEFAULT '',
	total           bigint      NOT NULL DEFAULT 0,
	lines           jsonb,
	refunded_at     timestamptz,
	state           text        NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'confirmed', 'cancelled', 'attention', 'parked')),
	erp_ref         text        NOT NULL DEFAULT '',
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS erp.attention (
	order_id   text        NOT NULL REFERENCES erp.order_jobs (order_id),
	reason     text        NOT NULL CHECK (reason IN ('refund_after_shipped')),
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
	created_at   timestamptz NOT NULL DEFAULT now()
);
"#;

#[derive(Default)]
pub struct ErpModule {
    provider: Option<String>,
    svc: OnceLock<Arc<Service>>,
    worker: Mutex<Option<(tokio::sync::watch::Sender<bool>, tokio::task::JoinHandle<()>)>>,
}

impl ErpModule {
    pub fn new() -> ErpModule {
        ErpModule::default()
    }

    #[cfg(test)]
    pub(crate) fn with_provider(provider: &str) -> ErpModule {
        ErpModule {
            provider: Some(provider.to_owned()),
            ..ErpModule::default()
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
        let raw = match &self.provider {
            Some(p) => Some(p.clone()),
            None => std::env::var(PROVIDER_ENV).ok(),
        };
        let adapter = config::adapter(config::provider_kind(raw.as_deref())?, &pool);
        self.svc
            .set(Arc::new(Service::new(pool, adapter)))
            .map_err(|_| anyhow::anyhow!("erp.register ran twice"))?;
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("erp requires a DB pool"))?;
        Ddl::new(pool)
            .sql(SCHEMA_DDL)
            .index(
                "erp.order_jobs_due_idx",
                "CREATE INDEX order_jobs_due_idx ON erp.order_jobs (next_attempt_at) WHERE state = 'pending'",
            )
            .index(
                "erp.fake_sales_orders_reference_idx",
                "CREATE INDEX fake_sales_orders_reference_idx ON erp.fake_sales_orders (reference, created_at)",
            )
            .run()
            .await
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();
        let _ = svc.shipments.set(
            ctx.registry()
                .require::<dyn Shipments>(shippingapi::shipments_rpc::REGISTRY_KEY),
        );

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
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let task = worker::spawn_worker(self.svc(), stop_rx);
        *self.worker.lock().unwrap() = Some((stop_tx, task));
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        let worker = self.worker.lock().unwrap().take();
        if let Some((stop_tx, task)) = worker {
            worker::stop_worker(stop_tx, task).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
