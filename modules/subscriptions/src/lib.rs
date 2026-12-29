//! `subscriptions` — products of the shop delivered again and again at a lower price. It keeps what is wanted and
//! when; orders stay in `store`, addresses in `shipping` and cards in `payments`, and none of them calls it back.
//!
//! `Offers` tells what can be subscribed to; no product can be offered yet, so the answer is always empty.
//! `user.deleted` marks the account (`purge`). The tables, and the rules each writer of them keeps, are described in
//! `schema`.

mod purge;
mod schema;

use std::sync::Arc;

use async_trait::async_trait;
use lifecycle::{Context, Module};
use opsapi::Error;
use subscriptionsapi::{Offer, Offers, MAX_ASKED_PRODUCTS};

struct Service;

#[async_trait]
impl Offers for Service {
    async fn list_offers(&self, product_ids: Vec<String>) -> Result<Vec<Offer>, Error> {
        if product_ids.len() > MAX_ASKED_PRODUCTS {
            return Err(Error::invalid(format!(
                "at most {MAX_ASKED_PRODUCTS} products per call"
            )));
        }
        Ok(Vec::new())
    }
}

#[derive(Default)]
pub struct SubscriptionsModule;

impl SubscriptionsModule {
    pub fn new() -> SubscriptionsModule {
        SubscriptionsModule
    }
}

#[async_trait]
impl Module for SubscriptionsModule {
    fn name(&self) -> &str {
        "subscriptions"
    }

    fn requires(&self) -> Vec<String> {
        vec![]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        ctx.registry()
            .provide::<dyn Offers>(subscriptionsapi::offers_rpc::REGISTRY_KEY, Arc::new(Service));
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("subscriptions requires a DB pool"))?;
        schema::ddl(pool).run().await
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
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
        let svc = Arc::new(Service);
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
mod tests;
