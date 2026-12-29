//! `loyalty` — points for what a person bought in the shop. It will hear of orders, deliveries and refunds through events
//! only, and no other module asks it.
//!
//! `Points` tells a person how they stand; nothing earns points yet, so the answer is always "switched off".
//! `user.deleted` marks the account (`purge`). The tables, and the rules each writer of them keeps, are described in
//! `schema`.

mod purge;
mod schema;

use std::sync::Arc;

use async_trait::async_trait;
use lifecycle::{Context, Module};
use loyaltyapi::{HistoryPage, MyPoints, OrderAnswer, Points};
use opsapi::{Error, Identity};

struct Service;

#[async_trait]
impl Points for Service {
    async fn my_points(&self, _identity: Identity) -> Result<MyPoints, Error> {
        Ok(MyPoints::default())
    }

    async fn my_history(&self, _identity: Identity, cursor: String, limit: i64) -> Result<HistoryPage, Error> {
        // No page gives a cursor yet.
        if !cursor.is_empty() {
            return Err(Error::invalid("malformed cursor"));
        }
        if limit < 0 {
            return Err(Error::invalid("limit must not be negative"));
        }
        Ok(HistoryPage::default())
    }

    async fn order_points(&self, _identity: Identity, _order_id: String) -> Result<OrderAnswer, Error> {
        Ok(OrderAnswer::default())
    }
}

#[derive(Default)]
pub struct LoyaltyModule;

impl LoyaltyModule {
    pub fn new() -> LoyaltyModule {
        LoyaltyModule
    }
}

#[async_trait]
impl Module for LoyaltyModule {
    fn name(&self) -> &str {
        "loyalty"
    }

    fn requires(&self) -> Vec<String> {
        vec![]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        ctx.registry()
            .provide::<dyn Points>(loyaltyapi::points_rpc::REGISTRY_KEY, Arc::new(Service));
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("loyalty requires a DB pool"))?;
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
        for op in loyaltyapi::points_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| loyaltyrpc::points_rpc::register_server(server, svc)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, loyaltyrpc::points_rpc::describe());
        Ok(())
    }
}

#[cfg(test)]
mod tests;
