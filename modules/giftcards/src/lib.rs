//! `giftcards` — gift cards: a means of payment in the shop that belongs to an account. It does not know
//! `store`, which pays with a card through `Holds` (`holding`): a hold for an order, spent or released, and returns.
//!
//! `Cards` tells a person what cards they have and what came and went on each (`reading`), and adds one by its code
//! (`adding`, `code`), after `accounts` said that the caller is no guest. All of it says "switched off" until the setting is
//! on. Cards are made by `making`: the operator gives one away (`issuing`) on the admin's pages (`admin`), where the setting
//! is too. `user.deleted` marks the account and closes its cards (`purge`). The tables, and the rules each writer of them
//! keeps, are described in `schema`.

mod adding;
mod admin;
mod admin_schema;
mod code;
#[doc(hidden)]
pub mod conformance;
mod holding;
mod issuing;
#[doc(hidden)]
pub mod making;
mod purge;
mod reading;
mod schema;

use std::sync::{Arc, OnceLock};

use accountsapi::Contacts;
use async_trait::async_trait;
use giftcardsapi::{AddedCard, Cards, HistoryPage, Holds, MyCards};
use lifecycle::{Context, Module};
use opsapi::{Error, Identity};
use sqlx::PgPool;

type ContactsSlot = Arc<OnceLock<Arc<dyn Contacts>>>;

struct Service {
    pool: PgPool,
    contacts: ContactsSlot,
}

fn caller(identity: &Identity) -> Result<&str, Error> {
    identity
        .user_id()
        .ok_or_else(|| Error::invalid("gift cards need the caller's identity"))
}

#[async_trait]
impl Cards for Service {
    async fn my_cards(&self, identity: Identity) -> Result<MyCards, Error> {
        reading::my_cards(&self.pool, caller(&identity)?).await
    }

    async fn add_card(&self, identity: Identity, code: String) -> Result<AddedCard, Error> {
        let user = caller(&identity)?;
        adding::check_size(&code)?;
        let contacts = self
            .contacts
            .get()
            .ok_or_else(|| Error::internal("giftcards: the contacts of accounts are not wired"))?;
        adding::refuse_guest(contacts.as_ref(), user).await?;
        adding::add_card(&self.pool, user, &code).await
    }

    async fn card_history(
        &self,
        identity: Identity,
        card_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<HistoryPage, Error> {
        let user = caller(&identity)?;
        let before = reading::decode_cursor(&cursor)?;
        let limit = reading::page_limit(limit)?;
        reading::card_history(&self.pool, user, &card_id, before, limit).await
    }
}

#[derive(Default)]
pub struct GiftcardsModule {
    contacts: ContactsSlot,
}

impl GiftcardsModule {
    pub fn new() -> GiftcardsModule {
        GiftcardsModule::default()
    }

    fn service(&self, ctx: &Context) -> anyhow::Result<Arc<Service>> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("giftcards requires a DB pool"))?;
        Ok(Arc::new(Service {
            pool: pool.clone(),
            contacts: self.contacts.clone(),
        }))
    }
}

#[async_trait]
impl Module for GiftcardsModule {
    fn name(&self) -> &str {
        "giftcards"
    }

    fn requires(&self) -> Vec<String> {
        vec!["accounts".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.service(ctx)?;
        ctx.registry()
            .provide::<dyn Cards>(giftcardsapi::cards_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn Holds>(giftcardsapi::holds_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("giftcards requires a DB pool"))?;
        schema::ddl(pool).run().await
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let _ = self.contacts.set(
            ctx.registry()
                .require::<dyn Contacts>(accountsapi::contacts_rpc::REGISTRY_KEY),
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
        ctx.bus().on_tx(
            purge::USER_DELETED_CARDS_SUB,
            &accountsevents::USER_DELETED,
            |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    purge::close_cards(conn, &e.user_id).await
                })
            },
        );
        let svc = self.service(ctx)?;
        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::GiftcardsAdmin {
            pool: svc.pool.clone(),
            contacts: self.contacts.clone(),
            bus: ctx.bus().clone(),
            shop: shopaddress::from_env(issuing::SHOP_BASE_URL_ENV).map_err(anyhow::Error::msg)?,
        });
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        for op in giftcardsapi::cards_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        let holds = svc.clone();
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| giftcardsrpc::cards_rpc::register_server(server, svc)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, giftcardsrpc::cards_rpc::describe());
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| giftcardsrpc::holds_rpc::register_server(server, holds)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, giftcardsrpc::holds_rpc::describe());
        Ok(())
    }
}

#[cfg(test)]
mod test_support;
