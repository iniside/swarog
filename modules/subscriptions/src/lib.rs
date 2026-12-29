//! `subscriptions` — products of the shop delivered again and again at a lower price. It keeps what is wanted and
//! when; orders stay in `store`, addresses in `shipping` and cards in `payments`, and none of them calls it back.
//!
//! The operator prepares the offers (`offers`) on a page of the admin (`admin`), and on another sees the subscriptions and pauses,
//! ends or resumes one for a customer who asks. `Offers` tells a visitor what can be
//! subscribed to (`service`): `store` says what is on sale and `payments` whether anything can be charged. `Subscribing`
//! starts a subscription (`starting`) after a text (`consent`), with a schedule in `payments`, and `Keeping` lists and changes
//! those of a person (`keeping`), of which `payments` is told afterwards (`telling`). `payments` tells when a period is due, and a worker
//! takes it to its paid order (`periods`). What the person has to know of is mailed (`sending`, `mail_text`), and nothing after the first
//! delivery is charged before its mail went out. So without `SUBSCRIPTIONS_SHOP_BASE_URL`, where the links of the mails lead,
//! `Offers` answers with nothing and `Subscribing` refuses. `user.deleted` marks the account and
//! ends its subscriptions (`purge`). The tables, and the rules each writer of them keeps, are described in `schema`, `subscriptions_schema`,
//! `keeping_schema`, `periods_schema`, `mails_schema`, `obstacles_schema` and `admin_schema`.

mod admin;
mod admin_schema;
#[doc(hidden)]
pub mod conformance;
mod consent;
mod keeping;
mod keeping_schema;
mod mail_text;
mod mails_schema;
mod obstacles_schema;
mod offers;
mod periods;
mod periods_schema;
mod purge;
mod schema;
mod sending;
mod service;
mod starting;
mod subscriptions_schema;
mod telling;

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use accountsapi::Contacts;
use async_trait::async_trait;
use lifecycle::{Context, Module};
use paymentsapi::{Providers, SavedMethods, Schedules};
use shippingapi::{Delivery, Shipments};
use storeapi::{RecurringOrders, Storefront};
use subscriptionsapi::{Keeping, Offers, Subscribing};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::service::Service;

/// Under the 5 s `core/app` leaves a module to stop, so the abort still comes.
const STOP_GRACE: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct SubscriptionsModule {
    svc: OnceLock<Arc<Service>>,
    job: Mutex<Option<(watch::Sender<bool>, JoinHandle<()>)>>,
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
        ["store", "payments", "shipping", "accounts"].map(String::from).into()
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("subscriptions requires a DB pool"))?;
        let mut svc = Service::new(pool.clone());
        svc.shop = shopaddress::from_env(sending::SHOP_BASE_URL_ENV).map_err(anyhow::Error::msg)?;
        svc.mails_per_hour = sending::per_hour_from_env()?;
        let _ = svc.bus.set(ctx.bus().clone());
        let svc = Arc::new(svc);
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("subscriptions.register ran twice"))?;
        ctx.registry()
            .provide::<dyn Offers>(subscriptionsapi::offers_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn Subscribing>(subscriptionsapi::subscribing_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn Keeping>(subscriptionsapi::keeping_rpc::REGISTRY_KEY, svc);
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
        let _ = svc.recurring.set(
            ctx.registry()
                .require::<dyn RecurringOrders>(storeapi::recurring_orders_rpc::REGISTRY_KEY),
        );
        let _ = svc.saved_methods.set(
            ctx.registry()
                .require::<dyn SavedMethods>(paymentsapi::saved_methods_rpc::REGISTRY_KEY),
        );
        let _ = svc.schedules.set(
            ctx.registry()
                .require::<dyn Schedules>(paymentsapi::schedules_rpc::REGISTRY_KEY),
        );
        let _ = svc.contacts.set(
            ctx.registry()
                .require::<dyn Contacts>(accountsapi::contacts_rpc::REGISTRY_KEY),
        );
        let _ = svc.delivery.set(
            ctx.registry()
                .require::<dyn Delivery>(shippingapi::delivery_rpc::REGISTRY_KEY),
        );
        let _ = svc.shipments.set(
            ctx.registry()
                .require::<dyn Shipments>(shippingapi::shipments_rpc::REGISTRY_KEY),
        );
        ctx.bus().on_tx(
            periods::PERIOD_DUE_SUB,
            &paymentsevents::PERIOD_DUE,
            |mut delivery, e: paymentsevents::PeriodDue| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    periods::on_period_due(conn, &e).await
                })
            },
        );
        ctx.bus().on_tx(
            telling::METHOD_CHANGED_SUB,
            &paymentsevents::METHOD_CHANGED,
            |mut delivery, e: paymentsevents::MethodChanged| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    telling::on_method_changed(conn, &e).await
                })
            },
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
            purge::USER_DELETED_ENDS_SUB,
            &accountsevents::USER_DELETED,
            |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    purge::end_person(conn, &e.user_id).await
                })
            },
        );
        ctx.bus().on_tx(
            purge::USER_DELETED_REASONS_SUB,
            &accountsevents::USER_DELETED,
            |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    purge::forget_reasons(conn, &e.user_id).await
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
        for op in subscriptionsapi::subscribing_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        for op in subscriptionsapi::keeping_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| {
                subscriptionsrpc::offers_rpc::register_server(server, svc.clone());
                subscriptionsrpc::subscribing_rpc::register_server(server, svc.clone());
                subscriptionsrpc::keeping_rpc::register_server(server, svc);
            }),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, subscriptionsrpc::offers_rpc::describe());
        ctx.contribute(opsapi::DESCRIBE_SLOT, subscriptionsrpc::subscribing_rpc::describe());
        ctx.contribute(opsapi::DESCRIBE_SLOT, subscriptionsrpc::keeping_rpc::describe());
        Ok(())
    }

    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        let (stop, stopped) = watch::channel(false);
        let job = tokio::spawn(starting::run(self.svc(), stopped));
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
mod fake_orders;
#[cfg(test)]
mod fake_payments;
#[cfg(test)]
mod fake_person;
#[cfg(test)]
mod fake_shop;
#[cfg(test)]
mod tests;
