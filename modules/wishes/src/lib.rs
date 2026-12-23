//! `wishes` — the products a customer keeps on a list that follows them between devices. The module
//! answers product ids. It requires `store`, which knows the family of a product, and `accounts`, which knows where a
//! mail to a user may go. Nothing requires this one.
//!
//! `Wishlist` is the user's side, for a guest like a signed-in customer: reading the list (`mine`),
//! adding, removing and importing (`keep`). `Alerts` takes, lists and stops the alerts they ask for
//! (`alerts`), and only while `WISHES_SHOP_BASE_URL` names the shop. A worker asks `store` about the products of the open
//! ones and marks those that are met for their mail (`notice`); another hands those mails to `mail` (`sending`). `user.deleted` takes the
//! user's list and alerts away (`purge`). The operator sees numbers about the alerts on a page of the admin (`admin`). The tables, and the rules each writer of them keeps, are described in
//! `schema`.

mod admin;
mod alerts;
#[doc(hidden)]
pub mod conformance;
mod keep;
mod mail_text;
mod mine;
mod notice;
mod purge;
mod schema;
mod sending;
mod service;
mod worker;

pub(crate) use service::Service;

use std::sync::{Arc, Mutex, OnceLock};

use accountsapi::Contacts;
use async_trait::async_trait;
use lifecycle::{Context, Module};
use storeapi::{Orders, Storefront};
use wishesapi::{Alerts, Wishlist};

#[derive(Default)]
pub struct WishesModule {
    svc: OnceLock<Arc<Service>>,
    workers: Mutex<Vec<worker::Worker>>,
}

impl WishesModule {
    pub fn new() -> WishesModule {
        WishesModule::default()
    }

    fn svc(&self) -> Arc<Service> {
        self.svc.get().expect("wishes.register must run before init").clone()
    }
}

#[async_trait]
impl Module for WishesModule {
    fn name(&self) -> &str {
        "wishes"
    }

    fn requires(&self) -> Vec<String> {
        vec!["store".into(), "accounts".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("wishes requires a DB pool"))?
            .clone();
        let shop = shopaddress::from_env(alerts::SHOP_BASE_URL_ENV).map_err(anyhow::Error::msg)?;
        let mut svc = Service::new(pool, shop);
        svc.noticing = notice::Noticing::from_env()?;
        svc.sending = sending::Sending::from_env()?;
        let _ = svc.bus.set(ctx.bus().clone());
        let svc = Arc::new(svc);
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("wishes.register ran twice"))?;
        ctx.registry()
            .provide::<dyn Wishlist>(wishesapi::wishlist_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn Alerts>(wishesapi::alerts_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("wishes requires a DB pool"))?;
        schema::ddl(pool).run().await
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
        let _ = svc.contacts.set(
            ctx.registry()
                .require::<dyn Contacts>(accountsapi::contacts_rpc::REGISTRY_KEY),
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

        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::WishesAdmin::new(svc.clone()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);

        let list = wishesapi::wishlist_rpc::operations(svc.clone());
        for op in list.into_iter().chain(wishesapi::alerts_rpc::operations(svc.clone())) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| {
                wishesrpc::wishlist_rpc::register_server(server, svc.clone());
                wishesrpc::alerts_rpc::register_server(server, svc);
            }),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, wishesrpc::wishlist_rpc::describe());
        ctx.contribute(opsapi::DESCRIBE_SLOT, wishesrpc::alerts_rpc::describe());
        Ok(())
    }

    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();
        let noticing = svc.clone();
        let workers = vec![
            worker::Worker::spawn("noticing", move || {
                let svc = noticing.clone();
                async move { svc.notice().await }
            }),
            worker::Worker::spawn("sending", move || {
                let svc = svc.clone();
                async move { svc.send_mails().await }
            }),
        ];
        *self.workers.lock().unwrap() = workers;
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
