//! `giftcards` — gift cards: a means of payment in the shop that belongs to an account. `store` will ask it to pay with a
//! card; it does not know `store`.
//!
//! `Cards` tells a person what cards they have; no card can be made yet, so the answer is always "switched off".
//! `user.deleted` marks the account (`purge`). The tables, and the rules each writer of them keeps, are described in
//! `schema`.

mod purge;
mod schema;

use std::sync::Arc;

use async_trait::async_trait;
use giftcardsapi::{Cards, HistoryPage, MyCards};
use lifecycle::{Context, Module};
use opsapi::{Error, Identity};

struct Service;

#[async_trait]
impl Cards for Service {
    async fn my_cards(&self, _identity: Identity) -> Result<MyCards, Error> {
        Ok(MyCards::default())
    }

    async fn card_history(
        &self,
        _identity: Identity,
        _card_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<HistoryPage, Error> {
        // No page gives a cursor yet.
        if !cursor.is_empty() {
            return Err(Error::invalid("malformed cursor"));
        }
        if limit < 0 {
            return Err(Error::invalid("limit must not be negative"));
        }
        Ok(HistoryPage::default())
    }
}

#[derive(Default)]
pub struct GiftcardsModule;

impl GiftcardsModule {
    pub fn new() -> GiftcardsModule {
        GiftcardsModule
    }
}

#[async_trait]
impl Module for GiftcardsModule {
    fn name(&self) -> &str {
        "giftcards"
    }

    fn requires(&self) -> Vec<String> {
        vec![]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        ctx.registry()
            .provide::<dyn Cards>(giftcardsapi::cards_rpc::REGISTRY_KEY, Arc::new(Service));
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("giftcards requires a DB pool"))?;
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
        for op in giftcardsapi::cards_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| giftcardsrpc::cards_rpc::register_server(server, svc)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, giftcardsrpc::cards_rpc::describe());
        Ok(())
    }
}

#[cfg(test)]
mod tests;
