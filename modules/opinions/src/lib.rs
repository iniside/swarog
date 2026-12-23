//! `opinions` — what customers say about the products they received: stars, a text and the shop's
//! reply. Nothing is public before an operator accepted exactly that version. The module requires
//! `store`, which alone knows who received a product, and nothing requires this one.
//!
//! `Author` is the author's side: they read, write and delete their own review, a guest like a signed-in
//! customer. `Reviews` is what every visitor reads (`public`). `store.order_refunded` and `store.partial_refund_settled` have the "verified purchase" mark
//! checked again (`checks`), and `user.deleted` takes the user's reviews away (`purge`). The operator's side
//! is the Reviews page of the admin (`admin`) and its moves (`moderate`). The tables, and the rules each
//! writer of them keeps, are described in `schema`; `links` tells which texts hold a link.

mod admin;
mod checks;
#[doc(hidden)]
pub mod conformance;
mod links;
mod mine;
mod moderate;
mod public;
mod purge;
mod schema;
mod service;
mod totals;
mod worker;
mod write;

pub(crate) use service::Service;

use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use lifecycle::{Context, Module};
use opinionsapi::{Author, Reviews};
use storeapi::{Orders, Storefront};

#[derive(Default)]
pub struct OpinionsModule {
    svc: OnceLock<Arc<Service>>,
    workers: Mutex<Vec<worker::Worker>>,
}

impl OpinionsModule {
    pub fn new() -> OpinionsModule {
        OpinionsModule::default()
    }

    fn svc(&self) -> Arc<Service> {
        self.svc.get().expect("opinions.register must run before init").clone()
    }
}

#[async_trait]
impl Module for OpinionsModule {
    fn name(&self) -> &str {
        "opinions"
    }

    fn requires(&self) -> Vec<String> {
        vec!["store".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("opinions requires a DB pool"))?
            .clone();
        let svc = Arc::new(Service::new(pool));
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("opinions.register ran twice"))?;
        ctx.registry()
            .provide::<dyn Author>(opinionsapi::author_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn Reviews>(opinionsapi::reviews_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("opinions requires a DB pool"))?;
        schema::ddl(pool).run().await?;
        totals::seed_history_contract(pool).await
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();
        let _ = svc
            .orders
            .set(ctx.registry().require::<dyn Orders>(storeapi::orders_rpc::REGISTRY_KEY));
        let _ = svc.storefront.set(
            ctx.registry()
                .require::<dyn Storefront>(storeapi::storefront_rpc::REGISTRY_KEY),
        );

        ctx.bus().on_tx(
            checks::ORDER_REFUNDED_SUB,
            &storeevents::ORDER_REFUNDED,
            |mut delivery, e: storeevents::OrderRefunded| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    checks::record_refund(conn, &e.order_id).await
                })
            },
        );
        ctx.bus().on_tx(
            checks::PARTIAL_REFUND_SETTLED_SUB,
            &storeevents::PARTIAL_REFUND_SETTLED,
            |mut delivery, e: storeevents::PartialRefundSettled| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    checks::record_refund(conn, &e.order_id).await
                })
            },
        );
        ctx.bus().on_tx(
            purge::USER_DELETED_SUB,
            &accountsevents::USER_DELETED,
            |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    purge::plant_purged_user(conn, &e.user_id).await
                })
            },
        );
        ctx.bus().on_tx_raw(
            purge::PURGE_SWEEP_SUB,
            schedulerevents::FIRED.topic(),
            Arc::new(purge::PurgeSweepHandler),
        );

        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::OpinionsAdmin::new(svc.clone()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        let author = opinionsapi::author_rpc::operations(svc.clone());
        let reviews = opinionsapi::reviews_rpc::operations(svc.clone());
        for op in author.into_iter().chain(reviews) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| {
                opinionsrpc::author_rpc::register_server(server, svc.clone());
                opinionsrpc::reviews_rpc::register_server(server, svc);
            }),
        );
        ctx.contribute(
            opsapi::DESCRIBE_SLOT,
            opsapi::DescribeManifest::concat([
                opinionsrpc::author_rpc::describe(),
                opinionsrpc::reviews_rpc::describe(),
            ]),
        );
        Ok(())
    }

    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        let (refunds, reviews, totals) = (self.svc(), self.svc(), self.svc());
        *self.workers.lock().unwrap() = vec![
            worker::Worker::spawn("refund check", move || {
                let svc = refunds.clone();
                async move { svc.drain_refund_checks(checks::BATCH, None).await }
            }),
            worker::Worker::spawn("review check", move || {
                let svc = reviews.clone();
                async move { svc.drain_review_checks(checks::BATCH, None).await }
            }),
            worker::Worker::spawn("totals", move || {
                let svc = totals.clone();
                async move { svc.send_unsent_totals(None).await }
            }),
        ];
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        let workers = std::mem::take(&mut *self.workers.lock().unwrap());
        futures::future::join_all(workers.into_iter().map(worker::Worker::stop)).await;
        Ok(())
    }
}

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
