//! `tracker` — the agent tracker: projects (each an authz resource of kind `tracker`), their
//! areas, the global item vocabulary (types, flags, priorities) that `migrate` seeds and the
//! operator edits, and the items of a project. Schema, extension and seed: `schema.rs`, the item
//! tables `item_schema.rs` and `item_write_schema.rs`, the comments and links `link_schema.rs`, the decision records `decision_schema.rs`, the closing intents and the automatic close `close_schema.rs`, the commits of pushed revisions (`tracker.commits`, their pusher, Lore metadata and declared trailers) `commit_schema.rs`, the milestones, their history, the duplicate pairs and the dedupe runs `milestone_schema.rs`, the roadmaps and their history `roadmap_schema.rs`, the saved views `saved_view_schema.rs` (ops `saved_views.rs`), the duplicate scan and the pair statements `dedupe_schema.rs`, the purge sweep `purge_schema.rs`, the vocabulary caps and kinds `vocabulary_store.rs`, the vocabulary writes `vocabulary_schema.rs`. `start` declares the kind and
//! its roles in the background (`catalog.rs`); the project ops are `service.rs`, the member ops
//! `members.rs` (handles through `accountsapi::Directory`), the area ops `areas.rs` and the item
//! ops `items.rs` and `item_writes.rs`, the comment and link ops `links.rs`, the decision op `decisions.rs`, the documents (a project's plans, research and reference texts, with their step tasks, revisions and decisions: schema `document_schema.rs`, the plan structure tables `plan_schema.rs`, the sync SQL function `document_store.rs`, the ops `documents.rs` and `document_reads.rs`), the vocabulary read `vocabulary.rs`, the read op `tracker.commits` `commits.rs`, the trailer parser `trailers.rs`. `on_behalf_of`, `claimed_for` and `decided_by` of an agent caller name its parent, resolved through `accountsapi::Agents` (`Projects::effective_member`, `items.rs`). A deleted user's rows are swept on the `user-purge` fire (`purge.rs`), and each `tracker-dedupe` fire scans the projects due for the duplicate scan (a project is rescanned after 7 days) (`dedupe.rs`; the pair ops `dedupe_pairs.rs`). Subscriptions: `user.deleted` and `scheduler.fired` (`purge.rs`), `scheduler.fired` again (`dedupe.rs`), `lorehub.repository_changed`, whose `unregistered` unlinks the repository from its project (`repository.rs`), `lorehub.branch_pushed` and `lorehub.branch_created`, whose revisions link the items their messages name (as `<repository>:<signature>`), write their `tracker.commits` rows and record, or on a push to the default branch apply, the closes their closing keywords name (`commit_links.rs`), and `review.opened`, `review.updated` and `review.merged`, whose title and description link the items they name to the merge request, and whose merge by a writer applies the closes of its source branch and its own closing keywords (`review_links.rs`).
//!
//! The vocabulary page: `init` contributes `admin::TrackerAdmin` to `controlplane::PROVIDER_SLOT` in
//! whichever process hosts tracker. Its page `tracker-vocabulary` is read by a Viewer; its 21 actions
//! (`vocabulary.<verb>.<kind>`, 7 verbs on each of types, flags, priorities) are the Operator's, and
//! rename, remap and delete are `danger` actions. Every write is compare-and-set on the row's
//! `version` (a stale one is a `Conflict`; the Edit, Rename and Remap forms carry it as their
//! revision). A Remap target of `(none)` clears a flag or a priority; a type has no such target. The
//! read op `tracker.vocabulary` (`POST /tracker/vocabulary`, any signed-in caller) lists every value,
//! archived ones included. A remap or rename writes `item_history.operator` (the operator's login) with
//! `actor` NULL. Caps (`vocabulary_store.rs`): 64 types, 64 flags, 16 priorities, archived rows counted.
//!
//! Lock order of a remap (`tracker.remap_value`): the source and target vocabulary rows `FOR SHARE`,
//! then the items holding the source `ORDER BY id` `FOR UPDATE`, never the project row. It is one
//! transaction. A rename is three (archive the old name and add the new, remap, delete the old). A
//! remap and a rename each have one budget from their start, bounded below the portal invoke
//! deadline, the wait for a pool connection included; each step waits at most 2 s for a lock. A
//! timeout before a rename's first commit, or in a remap, rolls back and answers Unavailable "Items
//! busy, retry"; after that commit it answers Unavailable naming the steps that finish the rename.

mod admin;
#[cfg(test)]
mod admin_tests;
mod area_store;
mod areas;
#[cfg(test)]
mod areas_tests;
mod catalog;
#[cfg(test)]
mod catalog_tests;
mod claim_schema;
mod claim_store;
mod claims;
#[cfg(test)]
mod claims_tests;
mod close_schema;
#[cfg(test)]
mod close_tests;
mod commit_links;
#[cfg(test)]
mod commit_links_tests;
mod commit_schema;
mod commits;
#[cfg(test)]
mod commits_tests;
pub mod conformance;
#[cfg(test)]
mod create_milestone_tests;
#[cfg(test)]
mod create_repository_tests;
mod decision_schema;
mod decision_store;
mod decisions;
#[cfg(test)]
mod decisions_tests;
mod dedupe;
mod dedupe_pairs;
mod dedupe_schema;
#[cfg(test)]
mod dedupe_tests;
#[cfg(test)]
mod document_links_tests;
mod document_reads;
#[cfg(test)]
mod document_reads_tests;
mod document_schema;
#[cfg(test)]
mod document_schema_tests;
mod document_status;
#[cfg(test)]
mod document_status_tests;
mod document_store;
#[cfg(test)]
mod document_store_tests;
mod documents;
#[cfg(test)]
mod documents_tests;
#[cfg(test)]
mod duplicates_tests;
mod history_store;
#[cfg(test)]
mod history_tests;
mod item_list;
#[cfg(test)]
mod item_paging_tests;
#[cfg(test)]
mod item_purge_tests;
mod item_schema;
mod item_store;
mod item_write_schema;
mod item_writes;
#[cfg(test)]
mod item_writes_tests;
mod items;
mod items_service;
#[cfg(test)]
mod items_tests;
#[cfg(test)]
mod link_races_tests;
mod link_schema;
mod link_store;
mod linked_items;
#[cfg(test)]
mod linked_items_tests;
mod links;
#[cfg(test)]
mod links_tests;
#[cfg(test)]
mod list_plan_tests;
mod list_schema;
#[cfg(test)]
mod list_sort_tests;
#[cfg(test)]
mod list_tests;
mod members;
#[cfg(test)]
mod members_tests;
#[cfg(test)]
mod merge_tests;
#[cfg(test)]
mod milestone_items_tests;
#[cfg(test)]
mod milestone_reads_tests;
#[cfg(test)]
mod milestone_roadmap_tests;
mod milestone_schema;
#[cfg(test)]
mod milestone_schema_tests;
#[cfg(test)]
mod milestone_signature_tests;
mod milestone_store;
mod milestones;
#[cfg(test)]
mod milestones_tests;
mod plan_edit;
mod plan_edit_schema;
#[cfg(test)]
mod plan_edit_tests;
mod plan_schema;
mod plan_step_guard;
#[cfg(test)]
mod plan_step_guard_tests;
mod project_create;
#[cfg(test)]
mod public_reads_tests;
#[cfg(test)]
mod public_tests;
mod purge;
#[cfg(test)]
mod purge_columns_tests;
mod purge_schema;
#[cfg(test)]
mod purge_tests;
mod query;
#[cfg(test)]
mod query_tests;
mod repository;
#[cfg(test)]
mod repository_tests;
mod review_links;
#[cfg(test)]
mod review_links_tests;
#[cfg(test)]
mod roadmap_reads_tests;
mod roadmap_schema;
#[cfg(test)]
mod roadmap_schema_tests;
mod roadmap_store;
mod roadmaps;
#[cfg(test)]
mod roadmaps_tests;
mod saved_view_schema;
#[cfg(test)]
mod saved_view_schema_tests;
mod saved_view_store;
mod saved_views;
#[cfg(test)]
mod saved_views_tests;
mod schema;
#[cfg(test)]
mod schema_tests;
mod scope;
mod scope_schema;
#[cfg(test)]
mod scope_tests;
mod service;
#[cfg(test)]
mod service_tests;
mod step_event_schema;
mod step_events;
#[cfg(test)]
mod step_events_tests;
mod store;
#[cfg(test)]
mod test_support;
mod trailers;
#[cfg(test)]
mod trailers_tests;
mod vocabulary;
mod vocabulary_schema;
mod vocabulary_store;
#[cfg(test)]
mod vocabulary_tests;

use std::sync::{Arc, Mutex, OnceLock};

use accountsapi::Directory;
use async_trait::async_trait;
use authzapi::{AuthzCatalog, AuthzQuery, AuthzWrite};
use catalog::CatalogState;
use lifecycle::{Context, Module};
use pgpipe::Pipe;
use sqlx::PgPool;
use tokio::task::JoinHandle;

pub(crate) struct Store {
    pub(crate) pool: PgPool,
    pub(crate) pipe: Pipe,
}

pub struct Tracker {
    store: OnceLock<Store>,
    catalog: OnceLock<Arc<dyn AuthzCatalog>>,
    catalog_state: Arc<CatalogState>,
    declaring: Mutex<Option<JoinHandle<()>>>,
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
            catalog: OnceLock::new(),
            catalog_state: Arc::new(CatalogState::new()),
            declaring: Mutex::new(None),
        }
    }

    fn store(&self) -> &Store {
        self.store.get().expect("tracker.register must run before init/migrate")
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

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        // Resolved in `init`, never lazily: `requirecheck` observes `register` + `init` only.
        let registry = ctx.registry();
        let catalog = registry.require::<dyn AuthzCatalog>(authzapi::authz_catalog_rpc::REGISTRY_KEY);
        let write = registry.require::<dyn AuthzWrite>(authzapi::authz_write_rpc::REGISTRY_KEY);
        let query = registry.require::<dyn AuthzQuery>(authzapi::authz_query_rpc::REGISTRY_KEY);
        let users = registry.require::<dyn Directory>(accountsapi::directory_rpc::REGISTRY_KEY);
        let agents = registry.require::<dyn accountsapi::Agents>(accountsapi::agents_rpc::REGISTRY_KEY);
        self.catalog
            .set(catalog)
            .map_err(|_| anyhow::anyhow!("tracker.init ran twice"))?;
        ctx.contribute(
            httpmw::READINESS_SLOT,
            catalog::readiness_check(self.catalog_state.clone()),
        );

        // A push to the default branch, or a merge, checks its actor's right to close (`commit_links.rs`,
        // `review_links.rs`).
        let closer = query.clone();
        let merged_closer = query.clone();
        let projects = Arc::new(service::Projects {
            pipe: self.store().pipe.clone(),
            query,
            write,
            users,
            agents,
        });
        let ops = trackerapi::user_rpc::operations(projects.clone())
            .into_iter()
            .chain(trackerapi::items_rpc::operations(projects.clone()));
        for op in ops {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        // Contributed unconditionally: `app::run` applies it iff this process serves an internal edge.
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| {
                trackerrpc::user_rpc::register_server(server, projects.clone());
                trackerrpc::items_rpc::register_server(server, projects);
            }),
        );
        ctx.contribute(
            opsapi::DESCRIBE_SLOT,
            opsapi::DescribeManifest::concat([trackerrpc::user_rpc::describe(), trackerrpc::items_rpc::describe()]),
        );
        // The vocabulary page, contributed unconditionally: whichever process hosts tracker serves it.
        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::TrackerAdmin::new(self.store().pipe.clone()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        ctx.bus().on_tx(
            purge::USER_DELETED_SUB,
            &accountsevents::USER_DELETED,
            purge::on_user_deleted,
        );
        ctx.bus()
            .on_tx(purge::PURGE_SWEEP_SUB, &schedulerevents::FIRED, purge::on_fired);
        let dedupe_pipe = self.store().pipe.clone();
        ctx.bus()
            .on_tx(dedupe::DEDUPE_SUB, &schedulerevents::FIRED, move |delivery, e| {
                dedupe::on_fired(dedupe_pipe.clone(), delivery, e)
            });
        ctx.bus().on_tx(
            repository::REPOSITORY_CHANGED_SUB,
            &lorehubevents::REPOSITORY_CHANGED,
            repository::on_repository_changed,
        );
        let created_closer = closer.clone();
        ctx.bus().on_tx(
            commit_links::PUSHED_SUB,
            &lorehubevents::BRANCH_PUSHED,
            move |delivery, e| commit_links::on_branch_pushed(closer.clone(), delivery, e),
        );
        ctx.bus().on_tx(
            commit_links::CREATED_SUB,
            &lorehubevents::BRANCH_CREATED,
            move |delivery, e| commit_links::on_branch_created(created_closer.clone(), delivery, e),
        );
        ctx.bus()
            .on_tx(review_links::OPENED_SUB, &reviewevents::OPENED, review_links::on_opened);
        ctx.bus().on_tx(
            review_links::UPDATED_SUB,
            &reviewevents::UPDATED,
            review_links::on_updated,
        );
        ctx.bus()
            .on_tx(review_links::MERGED_SUB, &reviewevents::MERGED, move |delivery, e| {
                review_links::on_merged(merged_closer.clone(), delivery, e)
            });
        Ok(())
    }

    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        let catalog = self
            .catalog
            .get()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("tracker.init must run before start"))?;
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
