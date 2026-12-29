//! `payments` — charging real money for any product of this backend. It knows no order, product or subscription
//! and calls no module of a product.
//!
//! `Providers` tells whether a payment provider is armed; this build has none, so the answer is always "no". The
//! secrets of a provider are kept sealed under `PAYMENTS_SECRETS_KEK` (`secrets`); without the key the module starts
//! and no provider can be armed. `user.deleted` marks the account (`purge`). The tables, and the rules each writer of
//! them keeps, are described in `schema`.

mod purge;
mod schema;
#[cfg_attr(not(test), expect(dead_code, reason = "no provider is built in yet"))]
mod secrets;
#[cfg_attr(not(test), expect(dead_code, reason = "nothing is set yet"))]
mod settings;

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use lifecycle::{Context, Module};
use opsapi::Error;
use paymentsapi::{ProviderStatus, Providers};
use sealing::Kek;

/// The env variable with the key the provider secrets are sealed under: standard base64 of 32 bytes.
pub const SECRETS_KEK_ENV: &str = "PAYMENTS_SECRETS_KEK";

struct Service;

#[async_trait]
impl Providers for Service {
    async fn provider_status(&self) -> Result<ProviderStatus, Error> {
        Ok(ProviderStatus { armed: false })
    }
}

#[derive(Default)]
pub struct PaymentsModule {
    /// `None` inside when the variable is unset.
    kek: OnceLock<Option<Kek>>,
}

impl PaymentsModule {
    pub fn new() -> PaymentsModule {
        PaymentsModule::default()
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
        ctx.db().ok_or_else(|| anyhow::anyhow!("payments requires a DB pool"))?;
        let kek = Kek::from_env_value(SECRETS_KEK_ENV, std::env::var_os(SECRETS_KEK_ENV))?;
        self.kek
            .set(kek)
            .map_err(|_| anyhow::anyhow!("payments.register ran twice"))?;
        ctx.registry()
            .provide::<dyn Providers>(paymentsapi::providers_rpc::REGISTRY_KEY, Arc::new(Service));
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
        let svc = Arc::new(Service);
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
        if let Some(None) = self.kek.get() {
            tracing::warn!("payments: {SECRETS_KEK_ENV} is not set, so no payment provider can be armed");
        }
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod test_support;
