//! `loyalty` — points for what a person bought in the shop. It hears of orders and deliveries through events only, and
//! no other module asks it.
//!
//! `Points` tells a person how they stand (`reading`), or that points are switched off. `earning` keeps
//! the points of paid orders by what `settings` says, and `refunds` takes them back with the money. The operator changes
//! the settings on a page of the admin (`admin`), and reads and corrects a person's points on the user's page
//! (`admin_person`, `corrections`). `user.deleted` marks the account and clears its points (`purge`). The tables, and the
//! rules each writer of them keeps, are described in `schema`.

mod admin;
mod admin_person;
#[doc(hidden)]
pub mod conformance;
mod corrections;
mod earning;
mod purge;
mod reading;
mod refunds;
mod schema;
mod settings;

use std::sync::Arc;

use async_trait::async_trait;
use lifecycle::{Context, Module};
use loyaltyapi::{HistoryPage, MyPoints, OrderAnswer, Points};
use opsapi::{Error, Identity};
use sqlx::pool::PoolConnection;
use sqlx::{PgPool, Postgres};

struct Service {
    pool: PgPool,
}

impl Service {
    fn of(ctx: &Context) -> anyhow::Result<Arc<Service>> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("loyalty requires a DB pool"))?;
        Ok(Arc::new(Service { pool: pool.clone() }))
    }

    async fn conn(&self) -> Result<PoolConnection<Postgres>, Error> {
        self.pool.acquire().await.map_err(reading::unavailable)
    }
}

fn caller(identity: &Identity) -> Result<&str, Error> {
    identity
        .user_id()
        .ok_or_else(|| Error::invalid("points need the caller's identity"))
}

#[async_trait]
impl Points for Service {
    async fn my_points(&self, identity: Identity) -> Result<MyPoints, Error> {
        let user = caller(&identity)?;
        reading::my_points(&mut *self.conn().await?, user).await
    }

    async fn my_history(&self, identity: Identity, cursor: String, limit: i64) -> Result<HistoryPage, Error> {
        let user = caller(&identity)?;
        let before = reading::decode_cursor(&cursor)?;
        let limit = reading::page_limit(limit)?;
        reading::my_history(&mut *self.conn().await?, user, before, limit).await
    }

    async fn order_points(&self, identity: Identity, order_id: String) -> Result<OrderAnswer, Error> {
        let user = caller(&identity)?;
        if !reading::can_be_an_order(&order_id) {
            return Ok(OrderAnswer::default());
        }
        reading::order_points(&mut *self.conn().await?, user, &order_id).await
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
            .provide::<dyn Points>(loyaltyapi::points_rpc::REGISTRY_KEY, Service::of(ctx)?);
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
        ctx.bus().on_tx(
            purge::USER_DELETED_POINTS_SUB,
            &accountsevents::USER_DELETED,
            |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    purge::clear_points(conn, &e.user_id).await
                })
            },
        );
        ctx.bus().on_tx(
            earning::ORDER_PAID_SUB,
            &storeevents::ORDER_PAID,
            |mut delivery, e: storeevents::OrderPaid| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    earning::on_order_paid(conn, &e).await
                })
            },
        );
        ctx.bus().on_tx(
            earning::STATUS_CHANGED_SUB,
            &shippingevents::STATUS_CHANGED,
            |mut delivery, e: shippingevents::StatusChanged| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    earning::on_status_changed(conn, &e).await
                })
            },
        );
        ctx.bus().on_tx(
            refunds::ORDER_REFUNDED_SUB,
            &storeevents::ORDER_REFUNDED,
            |mut delivery, e: storeevents::OrderRefunded| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    refunds::on_order_refunded(conn, &e).await
                })
            },
        );
        ctx.bus().on_tx(
            refunds::PARTIAL_REFUND_SETTLED_SUB,
            &storeevents::PARTIAL_REFUND_SETTLED,
            |mut delivery, e: storeevents::PartialRefundSettled| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    refunds::on_partial_refund_settled(conn, &e).await
                })
            },
        );
        let svc = Service::of(ctx)?;
        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::LoyaltyAdmin::new(svc.pool.clone()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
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
mod test_support;
#[cfg(test)]
mod tests;
