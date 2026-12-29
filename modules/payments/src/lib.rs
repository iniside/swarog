//! `payments` — charging real money for any product of this backend. It knows no order, product or subscription
//! and calls no module of a product.
//!
//! A provider is reached through one border (`border`). `registry` knows the providers of this build and which of
//! them can be used. The only one is pretended (`pretended`), with a page of its own. The secrets of a provider
//! are kept sealed under `PAYMENTS_SECRETS_KEK` with the account they are of (`secrets`) and entered on the page of
//! `admin`; without the key the module starts and no provider can be armed. A provider tells what happened by webhooks
//! (`webhooks`), and a job applies what they told (`facts`, `worker`). `user.deleted` marks the account (`purge`). The tables,
//! and the rules each writer of them keeps, are described in `schema`.

mod admin;
pub mod border;
#[doc(hidden)]
pub mod conformance;
mod facts;
mod fake;
mod fake_page;
mod fake_schema;
mod fake_sender;
mod pretended;
mod purge;
mod registry;
mod schema;
mod secrets;
mod settings;
mod webhooks;
mod worker;

use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use lifecycle::{Context, Module};
use opsapi::Error;
use paymentsapi::{ProviderStatus, Providers};
use sealing::Kek;

use crate::facts::{Facts, Taking};
use crate::fake::Fake;
use crate::fake_sender::FakeSender;
use crate::registry::Registry;
use crate::webhooks::{Webhooks, HELD_CHARGE_SQL};
use crate::worker::Worker;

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
    worker: Mutex<Option<Worker>>,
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
}

#[async_trait]
impl Module for PaymentsModule {
    fn name(&self) -> &str {
        "payments"
    }

    fn requires(&self) -> Vec<String> {
        vec![]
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
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("payments requires a DB pool"))?;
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
        ctx.mount(fake_page::router(self.registry().pool.clone()));
        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::PaymentsAdmin::new(self.registry()));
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

    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        let registry = self.registry();
        if registry.kek.is_none() {
            tracing::warn!("payments: {SECRETS_KEK_ENV} is not set, so no payment provider can be armed");
        }
        let facts = Facts {
            pool: registry.pool.clone(),
            providers: registry.kinds.iter().map(|k| k.name()).collect(),
            taking: Arc::new(Taking),
        };
        let sender = FakeSender {
            fake: Fake {
                pool: registry.pool.clone(),
            },
            webhooks: self.webhooks(),
        };
        *self.worker.lock().unwrap() = Some(Worker::spawn(facts, sender));
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        let worker = self.worker.lock().unwrap().take();
        if let Some(worker) = worker {
            worker.stop().await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod test_support;
