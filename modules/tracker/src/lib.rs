//! `tracker` — the agent tracker: projects (each an authz resource of kind `tracker`), their
//! areas, and the global item vocabulary (types, flags, priorities) that `migrate` seeds and
//! the operator edits. Schema, extension and seed: `schema.rs`.

mod schema;
#[cfg(test)]
mod schema_tests;

use std::sync::OnceLock;

use async_trait::async_trait;
use lifecycle::{Context, Module};
use pgpipe::Pipe;
use sqlx::PgPool;

pub(crate) struct Store {
    pub(crate) pool: PgPool,
    #[expect(dead_code, reason = "the project ops run on it")]
    pub(crate) pipe: Pipe,
}

pub struct Tracker {
    store: OnceLock<Store>,
}

impl Default for Tracker {
    fn default() -> Self {
        Tracker::new()
    }
}

impl Tracker {
    pub fn new() -> Tracker {
        Tracker {
            store: OnceLock::new(),
        }
    }

    fn store(&self) -> &Store {
        self.store
            .get()
            .expect("tracker.register must run before init/migrate")
    }
}

#[async_trait]
impl Module for Tracker {
    fn name(&self) -> &str {
        "tracker"
    }

    fn requires(&self) -> Vec<String> {
        vec!["authz".into(), "accounts".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("tracker requires a DB pool"))?
            .clone();
        let pipe = ctx
            .pipe()
            .ok_or_else(|| anyhow::anyhow!("tracker requires a pgpipe handle"))?
            .clone();
        self.store
            .set(Store { pool, pipe })
            .map_err(|_| anyhow::anyhow!("tracker.register ran twice"))?;
        Ok(())
    }

    async fn migrate(&self, _ctx: &Context) -> anyhow::Result<()> {
        schema::migrate(&self.store().pool).await
    }

    fn init(&self, _ctx: &Context) -> anyhow::Result<()> {
        Ok(())
    }
}
