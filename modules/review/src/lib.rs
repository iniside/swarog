//! `review` — merge requests between two branches of a Lore repository: their reviewers,
//! comments and viewed files. Every op asks `authzapi::AuthzQuery` for `read` on the
//! repository (authz kind `lore`); a merge request in a repository the caller cannot read is
//! NotFound. `create` reads both branch heads over `loreapi::Revisions` and resolves reviewer
//! handles through `accountsapi::Directory`, all before its transaction opens.
//!
//! Each write and its durable `review.*` event commit in ONE transaction, which first takes the
//! repository's advisory lock (`store::lock_repository_tx`) and checks the repository's purge
//! tombstone under it.

pub mod conformance;
mod service;
mod store;
#[cfg(test)]
mod tests;

pub use service::Service;

use std::sync::{Arc, OnceLock};

use accountsapi::Directory;
use async_trait::async_trait;
use authzapi::AuthzQuery;
use lifecycle::{Context, Ddl, Module};
use loreapi::Revisions;
use reviewapi::Player;

/// Plain id columns, no cross-module FK (constraint #10). Ids are `gen_random_uuid()`, so they
/// are opaque. `created_at` defaults to `clock_timestamp()` so rows written in one transaction
/// still order by time. `viewed_files.file` is `COLLATE "C"`: the contract pages it in byte order.
/// `merge_checks.head` is empty when the check reads the target's head from lore at check time.
const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS review;
CREATE TABLE IF NOT EXISTS review.merge_requests (
    id            uuid PRIMARY KEY,
    repository    text NOT NULL,
    source_branch text NOT NULL,
    target_branch text NOT NULL,
    source_head   text NOT NULL,
    base_head     text NOT NULL,
    title         text NOT NULL,
    description   text NOT NULL,
    author_id     text NOT NULL,
    author_handle text NOT NULL,
    state         text NOT NULL,
    draft         boolean NOT NULL,
    labels        text[] NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    updated_at    timestamptz NOT NULL DEFAULT clock_timestamp(),
    merged_at     timestamptz,
    CONSTRAINT merge_requests_state_check CHECK (state IN ('open','closed','merged')),
    CONSTRAINT merge_requests_branches_differ CHECK (source_branch <> target_branch)
);
CREATE TABLE IF NOT EXISTS review.reviewers (
    merge_request_id uuid NOT NULL REFERENCES review.merge_requests (id) ON DELETE CASCADE,
    player_id        text NOT NULL,
    handle           text NOT NULL,
    state            text NOT NULL,
    ord              int  NOT NULL,
    PRIMARY KEY (merge_request_id, player_id),
    CONSTRAINT reviewers_state_check CHECK (state IN ('requested','approved','changes_requested'))
);
CREATE TABLE IF NOT EXISTS review.comments (
    id               uuid PRIMARY KEY,
    merge_request_id uuid NOT NULL REFERENCES review.merge_requests (id) ON DELETE CASCADE,
    author_id        text NOT NULL,
    author_handle    text NOT NULL,
    body             text NOT NULL,
    file             text NOT NULL,
    line             bigint NOT NULL,
    revision         text NOT NULL,
    thread_root      uuid REFERENCES review.comments (id) ON DELETE CASCADE,
    resolved         boolean NOT NULL DEFAULT false,
    created_at       timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE IF NOT EXISTS review.viewed_files (
    merge_request_id uuid NOT NULL REFERENCES review.merge_requests (id) ON DELETE CASCADE,
    player_id        text NOT NULL,
    file             text COLLATE "C" NOT NULL,
    revision         text NOT NULL,
    PRIMARY KEY (merge_request_id, player_id, file)
);
CREATE TABLE IF NOT EXISTS review.merge_checks (
    id            uuid PRIMARY KEY,
    repository    text NOT NULL,
    target_branch text NOT NULL,
    previous_head text NOT NULL,
    head          text NOT NULL,
    attempts      int NOT NULL DEFAULT 0,
    not_before    timestamptz NOT NULL DEFAULT now(),
    created_at    timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS review.purged_players (
    player_id  text PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    swept_at   timestamptz
);
CREATE TABLE IF NOT EXISTS review.purged_repositories (
    repository        text PRIMARY KEY,
    clear_after_sweep boolean NOT NULL DEFAULT false,
    created_at        timestamptz NOT NULL DEFAULT now()
);"#;

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> opsapi::Error {
    opsapi::Error::internal(e.to_string())
}

pub struct Review {
    svc: OnceLock<Arc<Service>>,
}

impl Default for Review {
    fn default() -> Self {
        Review::new()
    }
}

impl Review {
    pub fn new() -> Review {
        Review { svc: OnceLock::new() }
    }

    fn svc(&self) -> Arc<Service> {
        self.svc.get().expect("review.register must run before init/migrate").clone()
    }
}

#[async_trait]
impl Module for Review {
    fn name(&self) -> &str {
        "review"
    }

    /// Sync dependencies: authz answers every op, lore the heads at `create`, accounts the handles.
    fn requires(&self) -> Vec<String> {
        vec!["authz".into(), "lore".into(), "accounts".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("review requires a DB pool"))?.clone();
        let svc = Arc::new(Service::new(pool, ctx.bus().clone()));
        self.svc.set(svc.clone()).map_err(|_| anyhow::anyhow!("review.register ran twice"))?;
        ctx.registry().provide::<dyn Player>(reviewapi::player_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("review requires a DB pool"))?;
        Ddl::new(pool)
            .sql(SCHEMA_DDL)
            .index(
                "review.merge_requests_open_idx",
                "CREATE UNIQUE INDEX merge_requests_open_idx \
                 ON review.merge_requests (repository, source_branch, target_branch) WHERE state = 'open'",
            )
            .index(
                "review.merge_requests_list_idx",
                "CREATE INDEX merge_requests_list_idx \
                 ON review.merge_requests (repository, created_at DESC, id DESC)",
            )
            .index(
                "review.merge_requests_state_idx",
                "CREATE INDEX merge_requests_state_idx \
                 ON review.merge_requests (repository, state, created_at DESC, id DESC)",
            )
            .index(
                "review.comments_page_idx",
                "CREATE INDEX comments_page_idx ON review.comments (merge_request_id, created_at, id)",
            )
            .run()
            .await?;
        Ok(())
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();
        let registry = ctx.registry();
        let _ = svc.query.set(registry.require::<dyn AuthzQuery>(authzapi::authz_query_rpc::REGISTRY_KEY));
        let _ = svc.revisions.set(registry.require::<dyn Revisions>(loreapi::revisions_rpc::REGISTRY_KEY));
        let _ = svc.directory.set(registry.require::<dyn Directory>(accountsapi::directory_rpc::REGISTRY_KEY));

        for op in reviewapi::player_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| reviewrpc::player_rpc::register_server(server, svc.clone())),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, reviewrpc::player_rpc::describe());
        Ok(())
    }
}
