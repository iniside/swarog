//! `opinions` — what customers say about the products they received: stars, a text and the shop's
//! reply. Nothing is public before an operator accepted exactly that version. The module requires
//! `store`, which alone knows who received a product, and nothing requires this one.
//!
//! `Author` is the author's side: they read, write and delete their own review, a guest like a signed-in
//! customer. The tables, and the rules each writer of them keeps, are described in `schema`; `links`
//! tells which texts hold a link.

#[doc(hidden)]
pub mod conformance;
mod links;
mod mine;
mod schema;
mod service;
mod write;

pub(crate) use service::Service;

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use lifecycle::{Context, Module};
use opinionsapi::Author;
use storeapi::Orders;

#[derive(Default)]
pub struct OpinionsModule {
    svc: OnceLock<Arc<Service>>,
}

impl OpinionsModule {
    pub fn new() -> OpinionsModule {
        OpinionsModule::default()
    }

    fn svc(&self) -> Arc<Service> {
        self.svc.get().expect("opinions.register must run before init").clone()
    }
}

#[async_trait]
impl Module for OpinionsModule {
    fn name(&self) -> &str {
        "opinions"
    }

    fn requires(&self) -> Vec<String> {
        vec!["store".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("opinions requires a DB pool"))?
            .clone();
        let svc = Arc::new(Service::new(pool));
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("opinions.register ran twice"))?;
        ctx.registry()
            .provide::<dyn Author>(opinionsapi::author_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("opinions requires a DB pool"))?;
        schema::ddl(pool).run().await
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();
        let _ = svc
            .orders
            .set(ctx.registry().require::<dyn Orders>(storeapi::orders_rpc::REGISTRY_KEY));
        for op in opinionsapi::author_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| opinionsrpc::author_rpc::register_server(server, svc)),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, opinionsrpc::author_rpc::describe());
        Ok(())
    }
}

#[cfg(test)]
mod tests;
