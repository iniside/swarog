//! `payments` — charging real money for any product of this backend. It knows no order, product or subscription
//! and calls no module of a product.
//!
//! A provider is reached through one border (`border`). `registry` knows the providers of this build and which of
//! them can be used. A person saves a card on the provider's page (`savings`, asked about by `savings_job`) after agreeing
//! to a text (`consent`), and removes it again (`methods`, `removals`); an operator ends a removal the provider
//! never answers (`given_up`). Another module charges a saved card once per key, can cancel the charge
//! (`charges`) and gives its money back (`charges::refunds`), has a person pay on the provider's page without a saved card (`pages`), and is told when the next period of a schedule is due (`schedules`). What a provider paid out is read line by line (`payouts`), and another module asks for it (`payout_lookup`). One provider is pretended (`pretended`), with a page of its own; the other is Stripe
//! (`stripe`). The secrets of a provider are kept sealed under `PAYMENTS_SECRETS_KEK` with the account they are of (`secrets`) and entered on the page of
//! `admin`; without the key the module starts and no provider can be armed. A provider tells what happened by webhooks
//! (`webhooks`), and a job applies what they told (`facts`, `worker`); every job runs guarded (`job`). `user.deleted`
//! marks the account (`purge`) and has what is kept of it at the providers removed. The tables, and the rules each writer of them keeps, are described in `schema`.

mod admin;
pub mod border;
mod charges;
mod charges_schema;
#[doc(hidden)]
pub mod conformance;
mod consent;
mod facts;
mod fake;
mod fake_page;
mod fake_paying;
mod fake_payouts;
mod fake_schema;
mod fake_sender;
mod given_up;
mod job;
mod methods;
mod methods_schema;
mod pages;
mod pages_schema;
mod payout_lookup;
mod payouts;
mod payouts_schema;
mod pretended;
mod purge;
mod refunds_schema;
mod registry;
mod removals;
mod savings;
mod savings_job;
mod savings_schema;
mod schedules;
mod schedules_schema;
mod schema;
mod secrets;
mod settings;
mod stripe;
mod stripe_client;
mod webhooks;
mod worker;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use accountsapi::Contacts;
use async_trait::async_trait;
use lifecycle::{Context, Module};
use opsapi::Error;
use paymentsapi::{Charges, Methods, Pages, ProviderStatus, Providers, SavedMethods, Schedules};
use sealing::Kek;

use crate::charges::Charging;
use crate::facts::{Facts, Taking};
use crate::fake::Fake;
use crate::fake_sender::FakeSender;
use crate::job::Job;
use crate::methods::Lookup;
use crate::pages::Paging;
use crate::payout_lookup::PayoutLookup;
use crate::payouts::Payouts;
use crate::registry::Registry;
use crate::removals::Removals;
use crate::savings::Savings;
use crate::schedules::Scheduling;
use crate::webhooks::{Webhooks, HELD_CHARGE_SQL};

/// The env variable with the key the provider secrets are sealed under: standard base64 of 32 bytes.
pub const SECRETS_KEK_ENV: &str = "PAYMENTS_SECRETS_KEK";

struct Service {
    registry: Arc<Registry>,
}

#[async_trait]
impl Providers for Service {
    async fn provider_status(&self) -> Result<ProviderStatus, Error> {
        let armed = self.registry.current().await?.is_some();
        Ok(ProviderStatus { armed })
    }
}

#[derive(Default)]
pub struct PaymentsModule {
    registry: OnceLock<Arc<Registry>>,
    savings: OnceLock<Arc<Savings>>,
    charging: OnceLock<Arc<Charging>>,
    paging: OnceLock<Arc<Paging>>,
    scheduling: OnceLock<Arc<Scheduling>>,
    jobs: Mutex<Vec<Job>>,
    jobs_died: Arc<AtomicBool>,
}

impl PaymentsModule {
    pub fn new() -> PaymentsModule {
        PaymentsModule::default()
    }

    fn registry(&self) -> Arc<Registry> {
        self.registry
            .get()
            .expect("payments.register must run before init")
            .clone()
    }

    fn webhooks(&self) -> Arc<Webhooks> {
        Arc::new(Webhooks {
            registry: self.registry(),
            held_charge: HELD_CHARGE_SQL,
        })
    }

    fn charging(&self) -> Arc<Charging> {
        self.charging
            .get()
            .expect("payments.register must run before init")
            .clone()
    }

    fn paging(&self) -> Arc<Paging> {
        self.paging
            .get()
            .expect("payments.register must run before init")
            .clone()
    }

    fn scheduling(&self) -> Arc<Scheduling> {
        self.scheduling
            .get()
            .expect("payments.register must run before init")
            .clone()
    }

    fn lookup(&self) -> Arc<Lookup> {
        Arc::new(Lookup {
            pool: self.registry().pool.clone(),
        })
    }

    fn payout_lookup(&self) -> Arc<PayoutLookup> {
        Arc::new(PayoutLookup {
            registry: self.registry(),
        })
    }

    fn savings(&self) -> Arc<Savings> {
        self.savings
            .get()
            .expect("payments.register must run before init")
            .clone()
    }
}

#[async_trait]
impl Module for PaymentsModule {
    fn name(&self) -> &str {
        "payments"
    }

    fn requires(&self) -> Vec<String> {
        vec!["accounts".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("payments requires a DB pool"))?;
        let kek = Kek::from_env_value(SECRETS_KEK_ENV, std::env::var_os(SECRETS_KEK_ENV))?;
        self.registry
            .set(Arc::new(Registry::built_in(pool.clone(), kek)))
            .map_err(|_| anyhow::anyhow!("payments.register ran twice"))?;
        let svc = Arc::new(Service {
            registry: self.registry(),
        });
        ctx.registry()
            .provide::<dyn Providers>(paymentsapi::providers_rpc::REGISTRY_KEY, svc);
        let savings = Arc::new(Savings::new(self.registry(), ctx.bus().clone()));
        self.savings
            .set(savings.clone())
            .map_err(|_| anyhow::anyhow!("payments.register ran twice"))?;
        ctx.registry()
            .provide::<dyn Methods>(paymentsapi::methods_rpc::REGISTRY_KEY, savings);
        let charging = Arc::new(Charging::new(self.registry(), ctx.bus().clone()));
        self.charging
            .set(charging.clone())
            .map_err(|_| anyhow::anyhow!("payments.register ran twice"))?;
        ctx.registry()
            .provide::<dyn Charges>(paymentsapi::charges_rpc::REGISTRY_KEY, charging);
        let paging = Arc::new(Paging::new(self.registry(), ctx.bus().clone()));
        self.paging
            .set(paging.clone())
            .map_err(|_| anyhow::anyhow!("payments.register ran twice"))?;
        ctx.registry()
            .provide::<dyn Pages>(paymentsapi::pages_rpc::REGISTRY_KEY, paging);
        let scheduling = Arc::new(Scheduling::new(self.registry(), ctx.bus().clone()));
        self.scheduling
            .set(scheduling.clone())
            .map_err(|_| anyhow::anyhow!("payments.register ran twice"))?;
        ctx.registry()
            .provide::<dyn Schedules>(paymentsapi::schedules_rpc::REGISTRY_KEY, scheduling);
        ctx.registry()
            .provide::<dyn SavedMethods>(paymentsapi::saved_methods_rpc::REGISTRY_KEY, self.lookup());
        ctx.registry()
            .provide::<dyn paymentsapi::Payouts>(paymentsapi::payouts_rpc::REGISTRY_KEY, self.payout_lookup());
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("payments requires a DB pool"))?;
        schema::ddl(pool).run().await
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let died = self.jobs_died.clone();
        ctx.contribute(
            httpmw::READINESS_SLOT,
            httpmw::ReadyCheck::new("payments-jobs", move || {
                let died = died.load(Ordering::SeqCst);
                async move {
                    match died {
                        true => Err("a job of payments ended by itself".to_owned()),
                        false => Ok(()),
                    }
                }
            }),
        );
        let savings = self.savings();
        savings.set_contacts(
            ctx.registry()
                .require::<dyn Contacts>(accountsapi::contacts_rpc::REGISTRY_KEY),
        );
        for op in paymentsapi::methods_rpc::operations(savings.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| paymentsrpc::methods_rpc::register_server(server, savings)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, paymentsrpc::methods_rpc::describe());
        let charging = self.charging();
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| paymentsrpc::charges_rpc::register_server(server, charging)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, paymentsrpc::charges_rpc::describe());
        let paging = self.paging();
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| paymentsrpc::pages_rpc::register_server(server, paging)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, paymentsrpc::pages_rpc::describe());
        let scheduling = self.scheduling();
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| paymentsrpc::schedules_rpc::register_server(server, scheduling)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, paymentsrpc::schedules_rpc::describe());
        let lookup = self.lookup();
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| paymentsrpc::saved_methods_rpc::register_server(server, lookup)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, paymentsrpc::saved_methods_rpc::describe());
        let payouts = self.payout_lookup();
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| paymentsrpc::payouts_rpc::register_server(server, payouts)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, paymentsrpc::payouts_rpc::describe());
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
        let bus = ctx.bus().clone();
        ctx.bus().on_tx(
            purge::USER_DELETED_METHODS_SUB,
            &accountsevents::USER_DELETED,
            move |mut delivery, e: accountsevents::UserDeleted| {
                let bus = bus.clone();
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    methods::forget_person(conn, &bus, &e.user_id).await
                })
            },
        );
        ctx.bus().on_tx(
            purge::USER_DELETED_CHARGES_SUB,
            &accountsevents::USER_DELETED,
            |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    charges::forget_person(conn, &e.user_id).await
                })
            },
        );
        ctx.bus().on_tx(
            purge::USER_DELETED_PAGES_SUB,
            &accountsevents::USER_DELETED,
            |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    pages::forget_person(conn, &e.user_id).await
                })
            },
        );
        ctx.mount(fake_page::router(self.registry().pool.clone()));
        let provider: Arc<dyn controlplane::Provider> =
            Arc::new(admin::PaymentsAdmin::new(self.registry(), self.charging()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        ctx.mount(webhooks::router(self.webhooks()));
        let svc = Arc::new(Service {
            registry: self.registry(),
        });
        for op in paymentsapi::providers_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| paymentsrpc::providers_rpc::register_server(server, svc)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, paymentsrpc::providers_rpc::describe());
        Ok(())
    }

    async fn start(&self, ctx: &Context) -> anyhow::Result<()> {
        let registry = self.registry();
        if registry.kek.is_none() {
            tracing::warn!("payments: {SECRETS_KEK_ENV} is not set, so no payment provider can be armed");
        }
        let facts = Facts {
            pool: registry.pool.clone(),
            providers: registry.kinds.iter().map(|k| k.name()).collect(),
            taking: Arc::new(Taking { bus: ctx.bus().clone() }),
        };
        let sender = FakeSender {
            fake: Fake {
                pool: registry.pool.clone(),
            },
            webhooks: self.webhooks(),
        };
        let (savings, charging, scheduling) = (self.savings(), self.charging(), self.scheduling());
        let paging = self.paging();
        let payouts = Payouts {
            registry: registry.clone(),
            bus: ctx.bus().clone(),
        };
        let removals = Removals { registry };
        let died = &self.jobs_died;
        self.jobs.lock().unwrap().extend([
            Job::spawn("webhooks", died.clone(), move |stop| worker::run(facts, sender, stop)),
            Job::spawn("savings", died.clone(), move |stop| savings_job::run(savings, stop)),
            Job::spawn("charges", died.clone(), move |stop| charges::run(charging, stop)),
            Job::spawn("pages", died.clone(), move |stop| pages::run(paging, stop)),
            Job::spawn("schedules", died.clone(), move |stop| schedules::run(scheduling, stop)),
            Job::spawn("removals", died.clone(), move |stop| removals::run(removals, stop)),
            Job::spawn("payouts", died.clone(), move |stop| payouts::run(payouts, stop)),
        ]);
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        let jobs = std::mem::take(&mut *self.jobs.lock().unwrap());
        futures::future::join_all(jobs.into_iter().map(Job::stop)).await;
        Ok(())
    }
}

#[cfg(test)]
mod test_support;
