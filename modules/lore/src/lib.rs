//! `lore` — the Swarog side of a Lore version-control server. It owns schema `lore`, the
//! repositories the Lore server registered (Lore's 16-byte id and the name), and declares the
//! `lore` resource kind with authz, whose grants say who may do what on a repository.
//!
//! `start` declares the kind in the background and retries until authz accepts it; the
//! `/readyz` check `lore-catalog` is red until then. `start` never waits for it.
//!
//! The registry (`service.rs`) registers, unregisters and lists repositories, each checked
//! with authz; an unreachable authz answers Unavailable, never allow. No op serves it yet.
//! Open limits: `docs/todo/lore.md`.
//!
//! `migrate` refuses a `lore.repositories` without the `registered_by` and `granted` columns
//! (`CREATE TABLE IF NOT EXISTS` keeps an older table): the remedy is `DROP SCHEMA lore
//! CASCADE` and a fresh boot, no data migration.

mod catalog;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "no op serves the registry yet; lore-skeleton Step 6 mounts it behind lore.user.v1")
)]
mod service;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "no op serves the registry yet; lore-skeleton Step 6 mounts it behind lore.user.v1")
)]
mod store;

use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use authzapi::{AuthzCatalog, AuthzQuery, AuthzWrite, AUTHZ_QUERY_KEY};
use catalog::CatalogState;
use lifecycle::{Context, Ddl, Module};
use registry::key;
use service::Service;
use tokio::task::JoinHandle;

const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS lore;

CREATE TABLE IF NOT EXISTS lore.repositories (
	id            bytea       CONSTRAINT repositories_pkey PRIMARY KEY
	                          CONSTRAINT repositories_id_check CHECK (octet_length(id) = 16),
	name          text        NOT NULL,
	registered_by text        NOT NULL,
	granted       boolean     NOT NULL DEFAULT false,
	registered_at timestamptz NOT NULL DEFAULT now()
);"#;

/// The lore module. It serves no edge face and no HTTP op.
pub struct Lore {
    catalog: OnceLock<Arc<dyn AuthzCatalog>>,
    svc: OnceLock<Arc<Service>>,
    catalog_state: Arc<CatalogState>,
    declaring: Mutex<Option<JoinHandle<()>>>,
}

impl Default for Lore {
    fn default() -> Self {
        Lore::new()
    }
}

impl Lore {
    pub fn new() -> Lore {
        Lore {
            catalog: OnceLock::new(),
            svc: OnceLock::new(),
            catalog_state: Arc::new(CatalogState::new()),
            declaring: Mutex::new(None),
        }
    }

    fn catalog(&self) -> anyhow::Result<Arc<dyn AuthzCatalog>> {
        self.catalog
            .get()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("lore.init must run before start"))
    }
}

#[async_trait]
impl Module for Lore {
    fn name(&self) -> &str {
        "lore"
    }

    /// `authz`: the catalog the kind is declared in, and the grants on a repository.
    fn requires(&self) -> Vec<String> {
        vec!["authz".into()]
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("lore requires a DB pool"))?;
        refuse_stale_repositories(pool, "lore").await?;
        Ddl::new(pool).sql(SCHEMA_DDL).run().await?;
        Ok(())
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        // Resolved in `init`, never lazily: `requirecheck` observes `register` + `init` only.
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("lore requires a DB pool"))?
            .clone();
        let registry = ctx.registry();
        let catalog = registry.require::<dyn AuthzCatalog>(&key("authz", "authz_catalog"));
        let write = registry.require::<dyn AuthzWrite>(&key("authz", "authz_write"));
        let query = registry.require::<dyn AuthzQuery>(AUTHZ_QUERY_KEY);
        self.catalog
            .set(catalog)
            .map_err(|_| anyhow::anyhow!("lore.init ran twice"))?;
        let _ = self.svc.set(Arc::new(Service::new(pool, write, query)));
        ctx.contribute(
            httpmw::READINESS_SLOT,
            catalog::readiness_check(self.catalog_state.clone()),
        );
        Ok(())
    }

    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        let catalog = self.catalog()?;
        let state = self.catalog_state.clone();
        let task = tokio::spawn(async move {
            catalog::declare_until_done(&*catalog, &state, tokio::time::sleep).await;
        });
        *self.declaring.lock().unwrap_or_else(|e| e.into_inner()) = Some(task);
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        let task = self.declaring.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
        Ok(())
    }
}

/// Refuses an existing `{schema}.repositories` without a column the registry writes:
/// `CREATE TABLE IF NOT EXISTS` keeps an older table. An absent table passes; the DDL creates it.
async fn refuse_stale_repositories(pool: &sqlx::PgPool, schema: &str) -> anyhow::Result<()> {
    for column in ["registered_by", "granted"] {
        let stale: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM information_schema.tables \
                             WHERE table_schema = $1 AND table_name = 'repositories') \
                AND NOT EXISTS (SELECT 1 FROM information_schema.columns \
                                 WHERE table_schema = $1 AND table_name = 'repositories' \
                                   AND column_name = $2)",
        )
        .bind(schema)
        .bind(column)
        .fetch_one(pool)
        .await?;
        if stale {
            anyhow::bail!(
                "lore: {schema}.repositories has no {column} column. \
                 Remedy: DROP SCHEMA {schema} CASCADE; and reboot."
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
