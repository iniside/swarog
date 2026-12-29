//! `giftcards` — gift cards: a means of payment in the shop that belongs to an account. It does not know
//! `store`, which pays with a card through `Holds` (`holding`): a hold for an order, spent or released, and returns.
//!
//! `Cards` tells a person what cards they have and what came and went on each (`reading`), and adds one by its code
//! (`adding`, `code`), after `accounts` said that the caller is no guest. All of it says "switched off" until the setting is
//! on. Cards are made by `making`: the operator gives one away (`issuing`) on the admin's pages (`admin`), where the setting
//! is too. A person buys one for somebody (`selling`, with a name and a message as `buyers_words` allows them) on a page of `payments`, and the job of `sending` mails its code on the chosen
//! day. A sale is taken back and its money given back in `returning`, and `telling` mails the buyer. `user.deleted` marks the account, closes its cards (`purge`) and forgets whom it bought cards for. The tables, and the rules each writer of them
//! keeps, are described in `schema` and `sales_schema`.

mod adding;
mod admin;
mod admin_schema;
mod buyers_words;
mod code;
#[doc(hidden)]
pub mod conformance;
mod holding;
mod issuing;
#[doc(hidden)]
pub mod making;
mod purge;
mod reading;
mod returning;
mod returns_schema;
mod sales_schema;
mod schema;
mod selling;
mod sending;
mod telling;

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use accountsapi::Contacts;
use async_trait::async_trait;
use bus::Bus;
use giftcardsapi::{
    AddedCard, Cards, FoundPurchase, HistoryPage, Holds, MyCards, NewPurchase, Purchase, PurchasesPage, Sales, Selling,
};
use lifecycle::{Context, Module};
use opsapi::{Error, Identity};
use paymentsapi::{Charges, Pages};
use sqlx::PgPool;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use url::Url;

type ContactsSlot = Arc<OnceLock<Arc<dyn Contacts>>>;
type PagesSlot = Arc<OnceLock<Arc<dyn Pages>>>;
type ChargesSlot = Arc<OnceLock<Arc<dyn Charges>>>;

/// Under the 5 s `core/app` leaves a module to stop, so the abort still comes.
const STOP_GRACE: Duration = Duration::from_secs(3);

struct Service {
    pool: PgPool,
    contacts: ContactsSlot,
    /// Where a bought card is paid.
    pages: PagesSlot,
    /// Where its money is given back.
    charges: ChargesSlot,
    bus: Arc<Bus>,
    /// The shop the mails link to; without it no card is mailed.
    shop: Option<Url>,
}

impl Service {
    fn contacts(&self) -> Result<&dyn Contacts, Error> {
        let contacts = self.contacts.get().map(|contacts| contacts.as_ref());
        contacts.ok_or_else(|| Error::internal("giftcards: the contacts of accounts are not wired"))
    }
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
        adding::registered(self.contacts()?, user).await?;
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

#[async_trait]
impl Sales for Service {
    async fn selling(&self) -> Result<Selling, Error> {
        self.offer().await
    }

    async fn buy_card(
        &self,
        identity: Identity,
        idempotency_key: String,
        purchase: NewPurchase,
    ) -> Result<Purchase, Error> {
        self.buy(caller(&identity)?, &idempotency_key, purchase).await
    }

    async fn purchase(&self, identity: Identity, purchase_id: String) -> Result<FoundPurchase, Error> {
        self.bought(caller(&identity)?, &purchase_id).await
    }

    async fn send_again(
        &self,
        identity: Identity,
        purchase_id: String,
        recipient_email: String,
        sends_left: i32,
    ) -> Result<FoundPurchase, Error> {
        let user = caller(&identity)?;
        self.mail_again(user, &purchase_id, &recipient_email, sends_left).await
    }

    async fn my_purchases(&self, identity: Identity, cursor: String, limit: i64) -> Result<PurchasesPage, Error> {
        let user = caller(&identity)?;
        let before = reading::decode_cursor(&cursor)?;
        self.purchases(user, before, reading::page_limit(limit)?).await
    }
}

type Job = (watch::Sender<bool>, JoinHandle<()>);

#[derive(Default)]
pub struct GiftcardsModule {
    contacts: ContactsSlot,
    pages: PagesSlot,
    charges: ChargesSlot,
    job: Mutex<Option<Job>>,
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
            pages: self.pages.clone(),
            charges: self.charges.clone(),
            bus: ctx.bus().clone(),
            shop: shopaddress::from_env(issuing::SHOP_BASE_URL_ENV).map_err(anyhow::Error::msg)?,
        }))
    }
}

#[async_trait]
impl Module for GiftcardsModule {
    fn name(&self) -> &str {
        "giftcards"
    }

    fn requires(&self) -> Vec<String> {
        vec!["accounts".into(), "payments".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.service(ctx)?;
        ctx.registry()
            .provide::<dyn Cards>(giftcardsapi::cards_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn Holds>(giftcardsapi::holds_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn Sales>(giftcardsapi::sales_rpc::REGISTRY_KEY, svc);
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
        let _ = self.pages.set(
            ctx.registry()
                .require::<dyn Pages>(paymentsapi::pages_rpc::REGISTRY_KEY),
        );
        let _ = self.charges.set(
            ctx.registry()
                .require::<dyn Charges>(paymentsapi::charges_rpc::REGISTRY_KEY),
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
        ctx.bus().on_tx(
            selling::USER_DELETED_PURCHASES_SUB,
            &accountsevents::USER_DELETED,
            |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    selling::forget_purchases(conn, &e.user_id).await
                })
            },
        );
        ctx.bus().on_tx(
            selling::CHARGE_CHANGED_SUB,
            &paymentsevents::CHARGE_CHANGED,
            |mut delivery, e: paymentsevents::ChargeChanged| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    selling::charge_changed(conn, &e).await
                })
            },
        );
        ctx.bus().on_tx(
            returning::CHARGE_REVERSED_SUB,
            &paymentsevents::CHARGE_REVERSED,
            |mut delivery, e: paymentsevents::ChargeReversed| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    returning::charge_reversed(conn, &e).await
                })
            },
        );
        let svc = self.service(ctx)?;
        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::GiftcardsAdmin {
            pool: svc.pool.clone(),
            contacts: self.contacts.clone(),
            bus: ctx.bus().clone(),
            shop: svc.shop.clone(),
        });
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        for op in giftcardsapi::cards_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        for op in giftcardsapi::sales_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        let holds = svc.clone();
        let sales = svc.clone();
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
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| giftcardsrpc::sales_rpc::register_server(server, sales)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, giftcardsrpc::sales_rpc::describe());
        Ok(())
    }

    async fn start(&self, ctx: &Context) -> anyhow::Result<()> {
        let (stop, stopped) = watch::channel(false);
        let job = tokio::spawn(sending::run(self.service(ctx)?, stopped));
        *self.job.lock().unwrap() = Some((stop, job));
        Ok(())
    }

    /// Lets the pass that runs end within the grace, then aborts it.
    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        let job = self.job.lock().unwrap().take();
        if let Some((stop, job)) = job {
            let _ = stop.send(true);
            let abort = job.abort_handle();
            if tokio::time::timeout(STOP_GRACE, job).await.is_err() {
                abort.abort();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod fake_charges;
#[cfg(test)]
mod fake_pages;
#[cfg(test)]
mod test_support;
