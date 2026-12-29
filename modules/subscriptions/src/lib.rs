//! `subscriptions` — products of the shop delivered again and again at a lower price. It keeps what is wanted and
//! when; orders stay in `store`, addresses in `shipping` and cards in `payments`, and none of them calls it back.
//!
//! The operator prepares the offers (`offers`) on a page of the admin (`admin`). `Offers` tells a visitor what can be
//! subscribed to (`service`): `store` says what is on sale and `payments` whether anything can be charged. As long as
//! nobody can start a subscription (`service::START_OPEN`) the answer is empty. `user.deleted` marks the account
//! (`purge`). The tables, and the rules each writer of them keeps, are described in `schema`.

mod admin;
#[doc(hidden)]
pub mod conformance;
mod offers;
mod purge;
mod schema;
mod service;

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use lifecycle::{Context, Module};
use paymentsapi::Providers;
use storeapi::Storefront;
use subscriptionsapi::Offers;

use crate::service::{Service, START_OPEN};

#[derive(Default)]
pub struct SubscriptionsModule {
    svc: OnceLock<Arc<Service>>,
}

impl SubscriptionsModule {
    pub fn new() -> SubscriptionsModule {
        SubscriptionsModule::default()
    }

    fn svc(&self) -> Arc<Service> {
        self.svc
            .get()
            .expect("subscriptions.register must run before init")
            .clone()
    }
}

#[async_trait]
impl Module for SubscriptionsModule {
    fn name(&self) -> &str {
        "subscriptions"
    }

    fn requires(&self) -> Vec<String> {
        vec!["store".into(), "payments".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("subscriptions requires a DB pool"))?;
        let svc = Arc::new(Service::new(pool.clone(), START_OPEN));
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("subscriptions.register ran twice"))?;
        ctx.registry()
            .provide::<dyn Offers>(subscriptionsapi::offers_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("subscriptions requires a DB pool"))?;
        schema::ddl(pool).run().await
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();
        let _ = svc.storefront.set(
            ctx.registry()
                .require::<dyn Storefront>(storeapi::storefront_rpc::REGISTRY_KEY),
        );
        let _ = svc.providers.set(
            ctx.registry()
                .require::<dyn Providers>(paymentsapi::providers_rpc::REGISTRY_KEY),
        );
        ctx.bus().on_tx(
            purge::USER_DELETED_SUB,
            &accountsevents::USER_DELETED,
            |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    purge::purge_user(conn, &e.user_id).await
                })
            },
        );
        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::SubscriptionsAdmin::new(svc.clone()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        for op in subscriptionsapi::offers_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| subscriptionsrpc::offers_rpc::register_server(server, svc)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, subscriptionsrpc::offers_rpc::describe());
        Ok(())
    }
}

#[cfg(test)]
mod fake_shop;
#[cfg(test)]
mod tests;
