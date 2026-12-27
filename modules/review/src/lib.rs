//! `review` — merge requests between two branches of a Lore repository: their reviewers,
//! comments and viewed files. Every op asks `authzapi::AuthzQuery` for `read` on the
//! repository (authz kind `lorehub`), and `list` without one for every repository the caller reads; a
//! merge request in a repository the caller cannot read is NotFound and absent from every list.
//! `create` and `review` also need `write` (Forbidden without it), `close` and `reopen` the
//! author or `write`, `resolve` the author, the thread's author or `write`; a named reviewer
//! must hold `write` (Invalid, like an unknown handle). `comment` and `viewed` need only `read`.
//! The `public_*` reads ask `lorehubapi::Revisions::public_read` instead and answer no user id.
//! `create` reads both branch heads over `lorehubapi::Revisions` and resolves reviewer
//! handles through `accountsapi::Directory`, all before its transaction opens, and queues a source
//! re-check in it; `reopen` reads whether the source branch exists. `lorehub.branch_pushed` keeps the source heads of
//! open and closed merge requests and queues the merge checks the worker in `merge_checks` runs.
//! A new branch's first push naming a pusher, as lorehub marks it on `lorehub.branch_created` (not
//! `seeded`) or `lorehub.branch_pushed` (`first_push`), queues a draft merge request into the default
//! branch, which the same worker opens (`auto_open`). Whether a source branch still exists is asked of lorehub
//! by the same worker whenever an event says that it may have changed (`source_checks`), and it deletes the source
//! branch after a merge where the repository's rule says so (`branch_deletes`). `merge_now` pushes a merge as the person who
//! asks for it, with their own token, on a task the module owns (`merging`). Each is an attempt, which the same worker settles when its push brought no clear answer (`merge_attempts`); it and the
//! detection record a merge the same way (`merged`). `update_branch` brings a source branch up to date with its target in the
//! same way and leaves the new head to the push event (`updating`), and so does `apply_suggestion` with the text a comment
//! suggests, whose thread it then resolves (`suggestions`).
//! `propose_change` creates a branch, pushes a change to it and opens its merge request, which the same worker does once the
//! push is seen when the process or the answer was lost (`proposing`).
//!
//! Each write and its durable `review.*` event commit in ONE transaction, which first takes the
//! repository's advisory lock (`store::lock_repository_tx`) and checks the repository's purge
//! tombstone under it; a write storing a row for a user first takes that user's lock
//! (`store::lock_users_tx`) and refuses a purged one. `create` meeting a swept tombstone is
//! NotFound, a pending one or one marked to clear Unavailable. `purge` plants the tombstones and
//! drains them on the `user-purge` fire.
//!
//! `review.repository_rules` keeps one row of merge rules per repository (`rules`); `get`
//! computes the merge gate from it, the approvals of the target branch (`branch_approvals`), the reviewers' verdicts at the current head and the author's
//! override (`override_review`) when it was recorded at that head, then the required checks
//! (`review.required_checks`) against the build statuses of that head (`review.revision_statuses`), which no
//! override lifts. `report_status` has no signed-in user: accounts names the owner of the token in its body
//! (`accountsapi::ReportTokens`) and authz is asked for that owner's `write`. The token is neither stored nor
//! logged. `review.path_owners` keeps the code owners per path (`path_owners`). A second worker
//! (`owner_reads`) asks lorehub which of its rules each open merge request touches and stores the answer
//! (`review.owner_reads`), from which the gate knows whose approval is missing (`owner_gate`); `ask_owners` makes
//! those owners reviewers.

mod activity;
mod ask_owners;
mod auto_open;
mod branch_approvals;
mod branch_deletes;
mod checks;
pub mod conformance;
mod conformance_branches;
mod conformance_drafts;
mod conformance_lorehub;
mod conformance_merging;
mod conformance_owners;
mod conformance_proposing;
mod conformance_revisions;
mod conformance_suggestions;
mod drafts;
mod merge_attempts;
mod merge_checks;
mod merge_refusals;
mod merged;
mod merging;
mod nobody_else;
mod override_review;
mod owner_gate;
mod owner_reads;
mod path_owners;
mod proposing;
mod proposing_refusals;
mod provenance_store;
mod public_reads;
mod publish;
mod purge;
mod revision_comments;
mod revision_comments_store;
mod rules;
mod service;
mod service_helpers;
mod source_checks;
mod statuses;
mod store;
mod store_ask_owners;
mod store_auto_open;
mod store_branch_deletes;
mod store_drafts;
mod store_merge_attempts;
mod store_merge_checks;
mod store_merging;
mod store_owner_reads;
mod store_path_owners;
mod store_proposals;
mod store_purge;
mod store_rules;
mod store_source_checks;
mod store_statuses;
mod store_suggestions;
mod suggestion_block;
mod suggestions;
#[cfg(test)]
mod tests;
mod threads;
mod timeline_store;
mod updating;
mod verdicts;
mod webhook_source;

pub use service::Service;

use std::sync::{Arc, Mutex, OnceLock};

use accountsapi::{Agents, Directory, ReportTokens};
use async_trait::async_trait;
use authzapi::AuthzQuery;
use lifecycle::{Context, Ddl, Module};
use lorehubapi::{Changes, Merges, Revisions};
use reviewapi::User;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Plain id columns, no cross-module FK (constraint #10). Ids are `gen_random_uuid()`, so they
/// are opaque. `created_at` defaults to `clock_timestamp()` so rows written in one transaction
/// still order by time. `viewed_files.file` is `COLLATE "C"`: the contract pages it in byte order.
/// A `merge_checks` row walks the target's history from `head` back to `previous_head`; `head` is
/// empty when the check reads the target's head from lorehub at check time. A row with a
/// `merge_request_id` is a source re-check of that merge request, set only while its
/// `source_pushes` is still `expected_pushes`, the count `create` stored. `source_pushes` counts
/// every move of the source head: a forced push can move a branch back to an earlier head, so the
/// head value cannot tell whether it moved. `claim` is the token of the worker's current claim.
/// A repository tombstone whose rows are gone is stamped `swept_at` and kept, or deleted when
/// `clear_after_sweep` (the repository was registered again). A `repository_generations` row is never
/// deleted: `create` compares it to refuse an insert under a registration it did not check access in.
/// `closed_by_*` and `closed_at` are written by `close` and cleared by `reopen`; `merged_by_*` name the
/// pusher of the target push a merge was found in (a `merge_checks` row's `pushed_by`, set only on a
/// target push row), NULL and empty otherwise. `comments.side` is `old` or `new` on a line comment.
/// A `draft_comments` row is a comment only its author reads, apart from `comments` so that no read of those finds it.
/// An `auto_opens` row is a draft to open from a new branch at its first push, claimed like a merge check.
/// `merge_requests.number` comes from one identity sequence for every repository: never written by an insert,
/// never reused, a purged row's number included. `override_*` is the author's last override of the
/// review, written by `override_review` and kept through later pushes (the gate compares
/// `override_head` with `source_head`); `override_by` is always the author, so the author's purge
/// deletes it with the row. A `source_checks` row asks lorehub whether a branch exists (`take_head`: take its head
/// too); an event that queues it again clears its `claim`. A `deleted_branches` row marks a source branch
/// lorehub answered gone. A `branch_deletes` row is a wanted deletion of a merged request's source branch,
/// by the rule (`branch_cleanup`) or by `requested_by`, `asked` once lorehub is asked for it. A `merge_attempts`
/// row is one push of a merge or squash by `person_id`, committed before the push and kept: `closed` for `reason`
/// when it did not land in time (`sent` until it is proven that it never lands), `merged` as `landed_revision`. `refused_paths[i]` is a file that
/// was in the way, `refused_owner_ids[i]` and `refused_owners[i]` hold its lock or are empty; one refused before a
/// push has an empty `revision`. It holds no token. A `branch_changes` row is a change of `person_id` on the new branch
/// `branch`, committed before anything is built: `revision` is the one built for it, kept before its push, and
/// `start_by` the push's start deadline. `opened` names its merge request and `refused` its `reason`; both are kept for a while to
/// answer a repeat. `kind` says how the revision is built. It holds neither a token nor content, only the `digest` of what was asked. In a
/// `branch_approvals` row `approvals[i]` is the number of the branch id `branches[i]`. In a
/// `path_owners` row `owner_rules[i]` is the position in `patterns`, from 0, of the rule `owner_ids[i]` is an owner
/// of; a rule may have none. An `owner_reads` row holds the last answer to which rules a merge request touches:
/// `counts[i]` and `examples[i]` are those of rule `i` of the list at `read_revision`, for the source head
/// `read_head`. `asked_*`, `claim`, `failures` and `not_before` are of the last read claimed, wanted while `due`. An
/// `owner_read_pauses` row pauses the reads of a repository, `failures` in a row, each of another request than the
/// one before (`last_request`), `after_retry` when the last one had failed before. `backfills` names the one-time work done on this
/// database. `revision_statuses` keeps the last report of a context on a revision, and no token.
const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS review;
CREATE TABLE IF NOT EXISTS review.merge_requests (
    id            uuid PRIMARY KEY,
    repository    text NOT NULL,
    number        bigint GENERATED ALWAYS AS IDENTITY,
    source_branch text NOT NULL,
    target_branch text NOT NULL,
    source_head   text NOT NULL,
    source_pushes bigint NOT NULL DEFAULT 0,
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
    closed_by_id  text,
    closed_by_handle text NOT NULL DEFAULT '',
    closed_at     timestamptz,
    merged_by_id  text,
    merged_by_handle text NOT NULL DEFAULT '',
    merge_revision text NOT NULL DEFAULT '',
    override_head text NOT NULL DEFAULT '',
    override_by   text NOT NULL DEFAULT '',
    override_reason text NOT NULL DEFAULT '',
    override_at   timestamptz,
    CONSTRAINT merge_requests_state_check CHECK (state IN ('open','closed','merged')),
    CONSTRAINT merge_requests_branches_differ CHECK (source_branch <> target_branch),
    CONSTRAINT merge_requests_number_key UNIQUE (number)
);
CREATE TABLE IF NOT EXISTS review.reviewers (
    merge_request_id uuid NOT NULL REFERENCES review.merge_requests (id) ON DELETE CASCADE,
    user_id          text NOT NULL,
    handle           text NOT NULL,
    state            text NOT NULL,
    ord              int  NOT NULL,
    reviewed_head    text NOT NULL DEFAULT '',
    reviewed_at      timestamptz,
    rounds           bigint NOT NULL DEFAULT 0,
    verdict_comment  text NOT NULL DEFAULT '',
    PRIMARY KEY (merge_request_id, user_id),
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
    side             text NOT NULL DEFAULT '',
    revision         text NOT NULL,
    thread_root      uuid REFERENCES review.comments (id) ON DELETE CASCADE,
    resolved         boolean NOT NULL DEFAULT false,
    resolved_by_id   text,
    resolved_by_handle text NOT NULL DEFAULT '',
    created_at       timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE IF NOT EXISTS review.draft_comments (
    id               uuid PRIMARY KEY,
    merge_request_id uuid NOT NULL REFERENCES review.merge_requests (id) ON DELETE CASCADE,
    author_id        text NOT NULL,
    body             text NOT NULL,
    file             text NOT NULL,
    line             bigint NOT NULL,
    side             text NOT NULL,
    revision         text NOT NULL,
    thread_root      uuid REFERENCES review.comments (id) ON DELETE CASCADE,
    created_at       timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE IF NOT EXISTS review.viewed_files (
    merge_request_id uuid NOT NULL REFERENCES review.merge_requests (id) ON DELETE CASCADE,
    user_id          text NOT NULL,
    file             text COLLATE "C" NOT NULL,
    revision         text NOT NULL,
    PRIMARY KEY (merge_request_id, user_id, file)
);
CREATE TABLE IF NOT EXISTS review.merge_checks (
    id            uuid PRIMARY KEY,
    repository    text NOT NULL,
    target_branch text NOT NULL,
    previous_head text NOT NULL,
    head          text NOT NULL,
    merge_request_id uuid,
    expected_pushes bigint,
    claim         uuid,
    pushed_by     text,
    attempts      int NOT NULL DEFAULT 0,
    not_before    timestamptz NOT NULL DEFAULT now(),
    created_at    timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT merge_checks_recheck CHECK ((merge_request_id IS NULL) = (expected_pushes IS NULL))
);
CREATE TABLE IF NOT EXISTS review.purged_users (
    user_id    text PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    swept_at   timestamptz
);
CREATE TABLE IF NOT EXISTS review.purged_repositories (
    repository        text PRIMARY KEY,
    clear_after_sweep boolean NOT NULL DEFAULT false,
    created_at        timestamptz NOT NULL DEFAULT now(),
    swept_at          timestamptz
);
CREATE TABLE IF NOT EXISTS review.repository_generations (
    repository text PRIMARY KEY,
    generation bigint NOT NULL
);
CREATE TABLE IF NOT EXISTS review.repository_rules (
    repository         text PRIMARY KEY,
    review_required    boolean NOT NULL,
    round_limit        bigint NOT NULL,
    approvals_required bigint NOT NULL,
    override_allowed   boolean NOT NULL,
    revision           bigint NOT NULL,
    updated_by         text NOT NULL,
    updated_at         timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS review.required_checks (
    repository text PRIMARY KEY,
    contexts   text[] NOT NULL,
    revision   bigint NOT NULL,
    updated_by text NOT NULL,
    updated_at timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS review.revision_statuses (
    repository      text NOT NULL,
    revision        text NOT NULL,
    context         text COLLATE "C" NOT NULL,
    state           text NOT NULL,
    description     text NOT NULL,
    url             text NOT NULL,
    reporter_id     text,
    reporter_handle text NOT NULL,
    updated_at      timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (repository, revision, context),
    CONSTRAINT revision_statuses_state_check CHECK (state IN ('pending','success','failure','error'))
);
CREATE TABLE IF NOT EXISTS review.auto_opens (
    id            uuid PRIMARY KEY,
    repository    text NOT NULL,
    source_branch text NOT NULL,
    pushed_by     text NOT NULL,
    claim         uuid,
    attempts      int NOT NULL DEFAULT 0,
    not_before    timestamptz NOT NULL DEFAULT now(),
    created_at    timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT auto_opens_source_key UNIQUE (repository, source_branch)
);
CREATE TABLE IF NOT EXISTS review.source_checks (
    repository  text NOT NULL,
    branch      text NOT NULL,
    branch_name text NOT NULL DEFAULT '',
    take_head   boolean NOT NULL,
    claim       uuid,
    attempts    int NOT NULL DEFAULT 0,
    not_before  timestamptz NOT NULL DEFAULT now(),
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (repository, branch)
);
CREATE TABLE IF NOT EXISTS review.deleted_branches (
    repository text NOT NULL,
    branch     text NOT NULL,
    name       text NOT NULL,
    deleted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (repository, branch)
);
CREATE TABLE IF NOT EXISTS review.branch_deletes (
    id               uuid PRIMARY KEY,
    merge_request_id uuid NOT NULL REFERENCES review.merge_requests (id) ON DELETE CASCADE,
    repository       text NOT NULL,
    by_rule          boolean NOT NULL,
    requested_by     text,
    requested_handle text NOT NULL DEFAULT '',
    claim            uuid,
    attempts         int NOT NULL DEFAULT 0,
    asked            boolean NOT NULL DEFAULT false,
    not_before       timestamptz NOT NULL DEFAULT now(),
    created_at       timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS review.merge_attempts (
    id               uuid PRIMARY KEY,
    merge_request_id uuid NOT NULL REFERENCES review.merge_requests (id) ON DELETE CASCADE,
    repository       text NOT NULL,
    kind             text NOT NULL,
    source_head      text NOT NULL,
    target_head      text NOT NULL,
    revision         text NOT NULL,
    person_id        text,
    person_handle    text NOT NULL,
    start_by         timestamptz NOT NULL,
    state            text NOT NULL DEFAULT 'open',
    reason           text NOT NULL DEFAULT '',
    sent             boolean NOT NULL DEFAULT true,
    landed_revision  text NOT NULL DEFAULT '',
    refused_paths    text[] NOT NULL DEFAULT '{}',
    refused_kinds    text[] NOT NULL DEFAULT '{}',
    refused_owner_ids text[] NOT NULL DEFAULT '{}',
    refused_owners   text[] NOT NULL DEFAULT '{}',
    refused_total    bigint NOT NULL DEFAULT 0,
    failures         int NOT NULL DEFAULT 0,
    not_before       timestamptz NOT NULL,
    created_at       timestamptz NOT NULL DEFAULT clock_timestamp(),
    settled_at       timestamptz,
    CONSTRAINT merge_attempts_kind_check CHECK (kind IN ('merge','squash')),
    CONSTRAINT merge_attempts_state_check CHECK (state IN ('open','closed','merged')),
    CONSTRAINT merge_attempts_settled_check CHECK ((state = 'open') = (settled_at IS NULL)),
    CONSTRAINT merge_attempts_refused_check CHECK (cardinality(refused_paths) = cardinality(refused_kinds)
        AND cardinality(refused_paths) = cardinality(refused_owner_ids)
        AND cardinality(refused_paths) = cardinality(refused_owners))
);
CREATE TABLE IF NOT EXISTS review.branch_changes (
    repository       text NOT NULL,
    branch           text NOT NULL,
    kind             text NOT NULL,
    state            text NOT NULL DEFAULT 'open',
    reason           text NOT NULL DEFAULT '',
    person_id        text NOT NULL,
    person_handle    text NOT NULL,
    name             text NOT NULL,
    parent_branch    text NOT NULL,
    start_revision   text NOT NULL,
    target_branch    text NOT NULL,
    title            text NOT NULL,
    description      text NOT NULL,
    digest           text NOT NULL,
    revision         text NOT NULL DEFAULT '',
    start_by         timestamptz,
    merge_request_id uuid,
    claim            uuid,
    claimed_until    timestamptz,
    failures         int NOT NULL DEFAULT 0,
    not_before       timestamptz NOT NULL DEFAULT clock_timestamp(),
    created_at       timestamptz NOT NULL DEFAULT clock_timestamp(),
    settled_at       timestamptz,
    PRIMARY KEY (repository, branch),
    CONSTRAINT branch_changes_state_check CHECK (state IN ('open','opened','refused')),
    CONSTRAINT branch_changes_settled_check CHECK ((state = 'open') = (settled_at IS NULL)),
    CONSTRAINT branch_changes_opened_check CHECK ((state = 'opened') = (merge_request_id IS NOT NULL)),
    CONSTRAINT branch_changes_sent_check CHECK ((revision = '') = (start_by IS NULL))
);
CREATE TABLE IF NOT EXISTS review.branch_cleanup (
    repository text PRIMARY KEY,
    enabled    boolean NOT NULL,
    revision   bigint NOT NULL,
    updated_by text NOT NULL,
    updated_at timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS review.branch_approvals (
    repository text PRIMARY KEY,
    branches   text[] NOT NULL,
    approvals  bigint[] NOT NULL,
    revision   bigint NOT NULL,
    updated_by text NOT NULL,
    updated_at timestamptz NOT NULL,
    CONSTRAINT branch_approvals_pairs_check CHECK (cardinality(branches) = cardinality(approvals))
);
CREATE TABLE IF NOT EXISTS review.path_owners (
    repository    text PRIMARY KEY,
    patterns      text[] NOT NULL,
    owner_rules   bigint[] NOT NULL,
    owner_ids     text[] NOT NULL,
    owner_handles text[] NOT NULL,
    revision      bigint NOT NULL,
    updated_by    text NOT NULL,
    updated_at    timestamptz NOT NULL,
    CONSTRAINT path_owners_owners_check CHECK (cardinality(owner_rules) = cardinality(owner_ids)
        AND cardinality(owner_ids) = cardinality(owner_handles)),
    CONSTRAINT path_owners_rules_check CHECK (0 <= ALL (owner_rules) AND cardinality(patterns) > ALL (owner_rules))
);
CREATE TABLE IF NOT EXISTS review.owner_reads (
    merge_request_id uuid PRIMARY KEY REFERENCES review.merge_requests (id) ON DELETE CASCADE,
    asked_head     text NOT NULL,
    asked_revision bigint NOT NULL,
    claim          uuid,
    due            boolean NOT NULL DEFAULT true,
    failures       int NOT NULL DEFAULT 0,
    not_before     timestamptz NOT NULL,
    read_head      text NOT NULL DEFAULT '',
    read_revision  bigint NOT NULL DEFAULT 0,
    counts         bigint[] NOT NULL DEFAULT '{}',
    examples       text[] NOT NULL DEFAULT '{}',
    read_at        timestamptz,
    CONSTRAINT owner_reads_rules_check CHECK (cardinality(counts) = cardinality(examples))
);
CREATE TABLE IF NOT EXISTS review.owner_read_pauses (
    repository   text PRIMARY KEY REFERENCES review.path_owners (repository) ON DELETE CASCADE,
    failures     int NOT NULL,
    last_request uuid NOT NULL,
    after_retry  boolean NOT NULL,
    not_before   timestamptz NOT NULL
);
CREATE TABLE IF NOT EXISTS review.backfills (
    name    text PRIMARY KEY,
    done_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS review.timeline_events (
    id               uuid PRIMARY KEY,
    merge_request_id uuid NOT NULL REFERENCES review.merge_requests (id) ON DELETE CASCADE,
    kind             text NOT NULL,
    actor_id         text,
    actor_handle     text NOT NULL DEFAULT '',
    detail           text NOT NULL DEFAULT '',
    created_at       timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE IF NOT EXISTS review.verdict_provenance (
    timeline_event_id uuid PRIMARY KEY REFERENCES review.timeline_events (id) ON DELETE CASCADE,
    model             text NOT NULL,
    agent_type        text NOT NULL
);
CREATE TABLE IF NOT EXISTS review.comment_provenance (
    comment_id uuid PRIMARY KEY REFERENCES review.comments (id) ON DELETE CASCADE,
    model      text NOT NULL,
    agent_type text NOT NULL
);
CREATE TABLE IF NOT EXISTS review.revision_comments (
    id            uuid PRIMARY KEY,
    repository    text NOT NULL,
    revision      text NOT NULL,
    author_id     text NOT NULL,
    author_handle text NOT NULL,
    body          text NOT NULL,
    file          text NOT NULL DEFAULT '',
    line          bigint NOT NULL DEFAULT 0,
    side          text NOT NULL DEFAULT '',
    thread_root   uuid REFERENCES review.revision_comments (id) ON DELETE CASCADE,
    created_at    timestamptz NOT NULL DEFAULT clock_timestamp()
);"#;

/// Queues one check of the source branch of every open merge request, for the branches deleted before review
/// listened to `lorehub.branch_deleted`. The `backfills` row goes in with the checks, so no later boot queues
/// them again.
const SOURCE_CHECK_BACKFILL: &str = r#"
WITH first AS (
    INSERT INTO review.backfills (name) VALUES ('source_checks') ON CONFLICT (name) DO NOTHING RETURNING name
)
INSERT INTO review.source_checks (repository, branch, take_head)
SELECT DISTINCT m.repository, m.source_branch, true
FROM review.merge_requests m CROSS JOIN first
WHERE m.state = 'open'
  AND NOT EXISTS (SELECT 1 FROM review.purged_repositories p WHERE p.repository = m.repository)
ON CONFLICT (repository, branch) DO NOTHING;"#;

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> opsapi::Error {
    opsapi::Error::internal(e.to_string())
}

/// The columns added to a table after its first release, which `CREATE TABLE IF NOT EXISTS`
/// never adds to an older table.
const ADDED_COLUMNS: [(&str, &str); 20] = [
    ("merge_requests", "number"),
    ("merge_requests", "closed_by_id"),
    ("merge_requests", "closed_by_handle"),
    ("merge_requests", "closed_at"),
    ("merge_requests", "merged_by_id"),
    ("merge_requests", "merged_by_handle"),
    ("merge_requests", "merge_revision"),
    ("merge_checks", "pushed_by"),
    ("comments", "side"),
    ("comments", "resolved_by_id"),
    ("comments", "resolved_by_handle"),
    ("reviewers", "reviewed_head"),
    ("reviewers", "reviewed_at"),
    ("reviewers", "rounds"),
    ("reviewers", "verdict_comment"),
    ("merge_requests", "override_head"),
    ("merge_requests", "override_by"),
    ("merge_requests", "override_reason"),
    ("merge_requests", "override_at"),
    ("merge_attempts", "refused_total"),
];

/// Refuses an existing `{schema}` table without one of [`ADDED_COLUMNS`]. An absent table
/// passes; the DDL creates it.
async fn refuse_stale_tables(pool: &sqlx::PgPool, schema: &str) -> anyhow::Result<()> {
    for (table, column) in ADDED_COLUMNS {
        let stale: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM information_schema.tables \
                             WHERE table_schema = $1 AND table_name = $2) \
                AND NOT EXISTS (SELECT 1 FROM information_schema.columns \
                                 WHERE table_schema = $1 AND table_name = $2 \
                                   AND column_name = $3)",
        )
        .bind(schema)
        .bind(table)
        .bind(column)
        .fetch_one(pool)
        .await?;
        if stale {
            anyhow::bail!(
                "review: {schema}.{table} has no {column} column. \
                 Remedy: DROP SCHEMA {schema} CASCADE; and reboot."
            );
        }
    }
    // Numbered per repository before the global sequence: the column exists but no insert fills it.
    let unsequenced: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns \
                         WHERE table_schema = $1 AND table_name = 'merge_requests' \
                           AND column_name = 'number' AND is_identity = 'NO')",
    )
    .bind(schema)
    .fetch_one(pool)
    .await?;
    if unsequenced {
        anyhow::bail!(
            "review: {schema}.merge_requests.number is not an identity column. \
             Remedy: DROP SCHEMA {schema} CASCADE; and reboot."
        );
    }
    Ok(())
}

pub struct Review {
    svc: OnceLock<Arc<Service>>,
    liveness: merge_checks::Liveness,
    owner_reads_liveness: merge_checks::Liveness,
    stop_tx: Mutex<Option<watch::Sender<bool>>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    webhooks: Arc<webhook_source::State>,
    /// The task re-declaring the webhooks source. Apart from `tasks`, which `stop` awaits for a
    /// grace: this one never ends, so `stop` aborts it.
    redeclaring: Mutex<Option<JoinHandle<()>>>,
}

impl Default for Review {
    fn default() -> Self {
        Review::new()
    }
}

impl Review {
    pub fn new() -> Review {
        Review {
            svc: OnceLock::new(),
            liveness: merge_checks::Liveness::new("merge-check"),
            owner_reads_liveness: merge_checks::Liveness::new("code-owner read"),
            stop_tx: Mutex::new(None),
            tasks: Mutex::new(Vec::new()),
            webhooks: Arc::new(webhook_source::State::new()),
            redeclaring: Mutex::new(None),
        }
    }

    fn svc(&self) -> Arc<Service> {
        self.svc
            .get()
            .expect("review.register must run before init/migrate")
            .clone()
    }
}

#[async_trait]
impl Module for Review {
    fn name(&self) -> &str {
        "review"
    }

    /// Sync dependencies: authz answers every op, lorehub the heads and merged detection, accounts the
    /// handles, the agents' owners and the check of a report token.
    fn requires(&self) -> Vec<String> {
        vec!["authz".into(), "lorehub".into(), "accounts".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("review requires a DB pool"))?
            .clone();
        let svc = Arc::new(Service::new(pool, ctx.bus().clone()));
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("review.register ran twice"))?;
        ctx.registry()
            .provide::<dyn User>(reviewapi::user_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("review requires a DB pool"))?;
        refuse_stale_tables(pool, "review").await?;
        Ddl::new(pool)
            .sql(SCHEMA_DDL)
            .sql(SOURCE_CHECK_BACKFILL)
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
                "review.merge_requests_author_idx",
                "CREATE INDEX merge_requests_author_idx \
                 ON review.merge_requests (author_id, state, created_at DESC, id DESC)",
            )
            .index(
                "review.reviewers_user_idx",
                "CREATE INDEX reviewers_user_idx ON review.reviewers (user_id, merge_request_id)",
            )
            .index(
                "review.merge_requests_closed_by_idx",
                "CREATE INDEX merge_requests_closed_by_idx \
                 ON review.merge_requests (closed_by_id) WHERE closed_by_id IS NOT NULL",
            )
            .index(
                "review.merge_requests_merged_by_idx",
                "CREATE INDEX merge_requests_merged_by_idx \
                 ON review.merge_requests (merged_by_id) WHERE merged_by_id IS NOT NULL",
            )
            .index(
                "review.merge_requests_repo_merge_rev_idx",
                "CREATE INDEX merge_requests_repo_merge_rev_idx \
                 ON review.merge_requests (repository, merge_revision) WHERE merge_revision <> ''",
            )
            .index(
                "review.merge_requests_open_head_idx",
                "CREATE INDEX merge_requests_open_head_idx \
                 ON review.merge_requests (repository, source_head) WHERE state = 'open'",
            )
            .index(
                "review.merge_requests_source_idx",
                "CREATE INDEX merge_requests_source_idx ON review.merge_requests (repository, source_branch)",
            )
            .index(
                "review.source_checks_due_idx",
                "CREATE INDEX source_checks_due_idx ON review.source_checks (not_before, repository, branch)",
            )
            .index(
                "review.branch_deletes_due_idx",
                "CREATE INDEX branch_deletes_due_idx ON review.branch_deletes (not_before, id)",
            )
            .index(
                "review.branch_deletes_request_idx",
                "CREATE INDEX branch_deletes_request_idx ON review.branch_deletes (merge_request_id)",
            )
            .index(
                "review.merge_attempts_open_idx",
                "CREATE UNIQUE INDEX merge_attempts_open_idx \
                 ON review.merge_attempts (merge_request_id) WHERE state = 'open'",
            )
            .index(
                "review.merge_attempts_watch_idx",
                "CREATE INDEX merge_attempts_watch_idx \
                 ON review.merge_attempts (not_before, id) WHERE state <> 'merged' AND sent",
            )
            .index(
                "review.merge_attempts_request_idx",
                "CREATE INDEX merge_attempts_request_idx ON review.merge_attempts (merge_request_id)",
            )
            .index(
                "review.merge_attempts_person_idx",
                "CREATE INDEX merge_attempts_person_idx \
                 ON review.merge_attempts (person_id) WHERE person_id IS NOT NULL",
            )
            .index(
                "review.branch_changes_due_idx",
                "CREATE INDEX branch_changes_due_idx ON review.branch_changes (not_before) WHERE state = 'open'",
            )
            .index(
                "review.branch_changes_settled_idx",
                "CREATE INDEX branch_changes_settled_idx \
                 ON review.branch_changes (settled_at) WHERE settled_at IS NOT NULL",
            )
            .index(
                "review.branch_changes_person_idx",
                "CREATE INDEX branch_changes_person_idx ON review.branch_changes (person_id)",
            )
            .index(
                "review.merge_checks_due_idx",
                "CREATE INDEX merge_checks_due_idx ON review.merge_checks (not_before, id)",
            )
            .index(
                "review.auto_opens_due_idx",
                "CREATE INDEX auto_opens_due_idx ON review.auto_opens (not_before, id)",
            )
            .index(
                "review.auto_opens_pusher_idx",
                "CREATE INDEX auto_opens_pusher_idx ON review.auto_opens (pushed_by)",
            )
            .index(
                "review.comments_page_idx",
                "CREATE INDEX comments_page_idx ON review.comments (merge_request_id, created_at, id)",
            )
            .index(
                "review.draft_comments_own_idx",
                "CREATE INDEX draft_comments_own_idx \
                 ON review.draft_comments (merge_request_id, author_id, created_at, id)",
            )
            .index(
                "review.draft_comments_author_idx",
                "CREATE INDEX draft_comments_author_idx ON review.draft_comments (author_id)",
            )
            .index(
                "review.timeline_events_mr_idx",
                "CREATE INDEX timeline_events_mr_idx ON review.timeline_events (merge_request_id, created_at, id)",
            )
            .index(
                "review.timeline_events_activity_idx",
                "CREATE INDEX timeline_events_activity_idx ON review.timeline_events (created_at DESC, id DESC)",
            )
            .index(
                "review.revision_comments_repo_rev_idx",
                "CREATE INDEX revision_comments_repo_rev_idx \
                 ON review.revision_comments (repository, revision, created_at, id)",
            )
            .index(
                "review.revision_statuses_updated_idx",
                "CREATE INDEX revision_statuses_updated_idx ON review.revision_statuses (updated_at)",
            )
            .index(
                "review.revision_statuses_reporter_idx",
                "CREATE INDEX revision_statuses_reporter_idx \
                 ON review.revision_statuses (reporter_id) WHERE reporter_id IS NOT NULL",
            )
            .run()
            .await?;
        Ok(())
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();
        let registry = ctx.registry();
        let _ = svc
            .query
            .set(registry.require::<dyn AuthzQuery>(authzapi::authz_query_rpc::REGISTRY_KEY));
        let _ = svc
            .revisions
            .set(registry.require::<dyn Revisions>(lorehubapi::revisions_rpc::REGISTRY_KEY));
        let _ = svc
            .merges
            .set(registry.require::<dyn Merges>(lorehubapi::merges_rpc::REGISTRY_KEY));
        let _ = svc
            .changes
            .set(registry.require::<dyn Changes>(lorehubapi::changes_rpc::REGISTRY_KEY));
        let _ = svc
            .directory
            .set(registry.require::<dyn Directory>(accountsapi::directory_rpc::REGISTRY_KEY));
        let _ = svc
            .agents
            .set(registry.require::<dyn Agents>(accountsapi::agents_rpc::REGISTRY_KEY));
        let _ = svc
            .report_tokens
            .set(registry.require::<dyn ReportTokens>(accountsapi::report_tokens_rpc::REGISTRY_KEY));

        for op in reviewapi::user_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| reviewrpc::user_rpc::register_server(server, svc.clone())),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, reviewrpc::user_rpc::describe());

        let pushed_svc = self.svc();
        ctx.bus().on_tx(
            merge_checks::BRANCH_PUSHED_SUB,
            &lorehubevents::BRANCH_PUSHED,
            move |delivery, e: lorehubevents::BranchPushed| {
                merge_checks::on_branch_pushed(pushed_svc.clone(), delivery, e)
            },
        );
        let created_svc = self.svc();
        ctx.bus().on_tx(
            auto_open::BRANCH_CREATED_SUB,
            &lorehubevents::BRANCH_CREATED,
            move |delivery, e: lorehubevents::BranchCreated| {
                auto_open::on_branch_created(created_svc.clone(), delivery, e)
            },
        );
        let deleted_svc = self.svc();
        ctx.bus().on_tx(
            source_checks::BRANCH_DELETED_SUB,
            &lorehubevents::BRANCH_DELETED,
            move |delivery, e: lorehubevents::BranchDeleted| {
                source_checks::on_branch_deleted(deleted_svc.clone(), delivery, e)
            },
        );
        let planter = self.svc();
        ctx.bus().on_tx(
            purge::USER_DELETED_SUB,
            &accountsevents::USER_DELETED,
            move |delivery, e: accountsevents::UserDeleted| purge::on_user_deleted(planter.clone(), delivery, e),
        );
        let planter = self.svc();
        ctx.bus().on_tx(
            purge::REPOSITORY_CHANGED_SUB,
            &lorehubevents::REPOSITORY_CHANGED,
            move |delivery, e: lorehubevents::RepositoryChanged| {
                purge::on_repository_changed(planter.clone(), delivery, e)
            },
        );
        let sweeper = self.svc();
        ctx.bus().on_tx(
            purge::PURGE_SWEEP_SUB,
            &schedulerevents::FIRED,
            move |delivery, e: schedulerevents::Fired| purge::on_fired(sweeper.clone(), delivery, e),
        );
        let pruner = self.svc();
        ctx.bus().on_tx(
            statuses::STATUS_PRUNE_SUB,
            &schedulerevents::FIRED,
            move |delivery, e: schedulerevents::Fired| statuses::on_fired(pruner.clone(), delivery, e),
        );
        for (name, liveness) in [
            (merge_checks::READY_CHECK, &self.liveness),
            (owner_reads::READY_CHECK, &self.owner_reads_liveness),
        ] {
            let liveness = liveness.clone();
            ctx.contribute(
                httpmw::READINESS_SLOT,
                httpmw::ReadyCheck::new(name, move || {
                    let liveness = liveness.clone();
                    async move { liveness.check() }
                }),
            );
        }
        ctx.contribute(
            httpmw::READINESS_SLOT,
            webhook_source::readiness_check(self.webhooks.clone()),
        );
        Ok(())
    }

    /// The workers run on tasks of their own, so a short start deadline cannot end it.
    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        let (stop_tx, stop_rx) = watch::channel(false);
        let task = merge_checks::spawn(self.svc(), self.liveness.clone(), stop_rx.clone());
        let owner_reads = owner_reads::spawn(self.svc(), self.owner_reads_liveness.clone(), stop_rx);
        *self.stop_tx.lock().unwrap() = Some(stop_tx);
        self.tasks.lock().unwrap().extend([task, owner_reads]);
        // A task of its own: the declaration loop never ends, and `stop_tasks` waits for `tasks`.
        let svc = self.svc();
        let state = self.webhooks.clone();
        let webhooks = tokio::spawn(async move {
            let declare = || webhook_source::declare(&svc.store.pool, &svc.bus);
            webhook_source::keep_declared(&state, tokio::time::sleep, declare).await;
        });
        *self.redeclaring.lock().unwrap_or_else(|e| e.into_inner()) = Some(webhooks);
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        self.liveness.set_stopping();
        self.owner_reads_liveness.set_stopping();
        let stop_tx = self.stop_tx.lock().unwrap().take();
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
        let merging = self.svc().merging.clone();
        futures::join!(
            merge_checks::stop_tasks(stop_tx, tasks),
            merging.stop(merge_checks::STOP_GRACE)
        );
        let redeclaring = self.redeclaring.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(task) = redeclaring {
            task.abort();
            let _ = task.await;
        }
        Ok(())
    }
}
