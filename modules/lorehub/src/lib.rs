//! `lorehub` — the Swarog side of a Lore version-control server. It owns schema `lorehub`, the
//! repositories the Lore server registered (Lore's 16-byte id and the name), and declares the
//! `lorehub` resource kind with authz, whose grants say who may do what on a repository.
//!
//! `start` declares the kind in the background and retries until authz accepts it; the
//! `/readyz` check `lorehub-catalog` is red until then. `start` never waits for it.
//!
//! `LORE_AUDIENCE` and `LORE_RESOURCE_TEMPLATE`, read at `init`, both or neither, configure the
//! kind's resource server, the token audience and repository URL accounts' token exchange
//! answers for, and the wildcard `urc-*` (`catalog::RESOURCE_WILDCARD`) that is the `resource_id` of a service
//! token for the whole server. One alone, or a pair `authzapi::ResourceServer::validate` refuses, fails startup.
//! `LORE_ROOT_DOMAINS`, a comma list, gives the server root domains, which every token for it
//! carries; unset, it has none. Set without the pair, or with domains `validate` refuses, it fails
//! startup.
//! Set, the same background task declares the server after the kind, with the same retry, and
//! the `/readyz` check `lorehub-resource-server` is red until it lands. Unset, lorehub declares no
//! server and has no such check.
//!
//! `LORE_LOGIN_AUDIENCE` is the audience of the Lore CLI login client's tokens, which the Lore
//! server forwards to the registry. Required: `migrate` fails startup when it is unset, and `init`
//! when it is not UTF-8, blank, has surrounding whitespace or a control character, is an `http` or
//! `https` audience (a resource server's, never a client's) or is the Swarog audience.
//!
//! The registry (`service.rs`) registers, unregisters and lists repositories for a user or a
//! service client, each checked with authz; an unreachable authz answers Unavailable, never allow.
//! The bridge client acts as the user of a live `lorehub.repository_intents` row (`service.rs`).
//! `grpc.rs` serves it as `lore.user.v1` on the process router, beside the user lookups, and
//! checks every caller's token with accounts' `TokenVerifier` for the login audience and, when
//! set, `LORE_AUDIENCE`. Settling a registration and deleting a registered repository each emit
//! durable `lorehub.repository_changed` (`lorehubevents`) in the transaction that writes the row.
//! Open limits: `docs/todo/lorehub.md`.
//!
//! With the event bridge configured (`bridge.rs`), `start` runs it under a Postgres leader lock
//! with supervision (`leader.rs`): while this process leads, one loreserver stream per granted
//! repository asks for reconciles and a periodic sweep reconciles them all (`streams.rs`). The
//! `/readyz` check `lorehub-bridge` is red when its loop died or this process leads with a stalled sweep.
//!
//! `register` provides `lorehubapi::Revisions` (`revisions.rs`), which `init` serves on the internal
//! edge in both topologies: a branch's head, and which revisions a branch's history holds, read from
//! loreserver over the bridge's config and token cache (`ancestry.rs` walks the history). With
//! `LORE_GRPC_URL` unset it answers Unavailable.
//!
//! `lorehubapi::Merges` (`merges.rs`), provided and served beside it, builds a merge on loreserver and
//! pushes it with the repository token of the person who asked, over Lore's own crates (`loreclient`).
//! `lorehubapi::Changes` (`changes.rs`), served by the same value, creates a branch and changes files so; the user op
//! `lorehub.commitChange` (`commit.rs`) is a person's change of files at the gateway.
//!
//! `init` contributes the admin provider (`admin.rs`, the Lore section's pages) in both topologies.
//! It shares the bridge's config and token cache and builds its own loreserver client; with
//! `LORE_GRPC_URL` unset its loreserver-backed calls answer Unavailable. `LORE_HTTP_URL`
//! (optional, `bridge::health_target`) is loreserver's HTTP listener, its health check's target.
//! `LOREHUB_CLONE_HOST` (optional) is the host of the repository page's clone URL
//! `lore://<host>/<name>`; unset, the page shows none, and a value that is not a bare host fails `init`.
//! `LOREHUB_PUBLIC_CLIENT_ID` (optional, blank = unset) is the anonymous client: a repository is public
//! when that client holds `public-viewer` (lorehub's role for it, read and presign only) on it, which the
//! repository's Access tab sets and the Repositories table shows. `init` checks only its format, since it cannot reach accounts in the split; a client
//! accounts no longer knows shows as missing in the panel. Unset, the panel offers no toggle.
//! The user op `lorehub.publicList` (`auth = "none"`, the gateway's API key only) pages the granted
//! rows that client reads, with `lorehub.list`'s fields but no actions and no pusher id (the handle
//! stays); unset, it answers an empty page. `lorehub.publicSearch` (`auth = "none"` too) searches the same rows
//! (`search.rs`). `lorehub.publicLocks` (`auth = "none"` too) pages the locks of
//! one repository that client reads; unset, every repository is NotFound. The user op `lorehub.users`
//! names, for a reader of a repository, the users behind at most 256 ids in one accounts lookup;
//! `lorehub.publicUsers` (`auth = "none"`) answers only their handles, for a repository that client reads.
//! `LOREHUB_DEFAULT_GLOBAL_ROLE` (optional, blank = unset, format checked at `init`) is the global role
//! on kind `lorehub` a non-guest user receives at registration or at a guest's promotion
//! (`default_role.rs`); a user who holds a global role there keeps it. Set, `start` checks the kind
//! declares it and the `/readyz` check `lorehub-default-role` is red while it does not.
//!
//! Every `lorehub.*` event is also a `lorehub.events` row written in its transaction (`event_log.rs`),
//! with no foreign key, so an unregister keeps its own event; the admin pages read it. Each
//! `scheduler.fired{lorehub-events-prune}` deletes the rows older than 90 days and the expired
//! repository intents that have no pending row (`prune.rs`).
//! `lorehub.locks.locked_at` is the time Lore took the lock, `NULL` when Lore sent none; `owner`, indexed
//! for `lorehub.myLocks`, is the user id Lore names as the holder (`locks.rs` serves the user reads).
//! `lorehub.billing_snapshots` holds the seat counts the billing page reads.
//!
//! A push to the default branch and a merge request opened or made ready (`review.opened`,
//! `review.updated`) queue a `lorehub.watch_notices` row when the repository is watched; a worker
//! turns it into `lorehub.watch_notified` for the watchers who read the repository then
//! (`watch_notices.rs`). The `/readyz` check `lorehub-watch-notices` is red when its loop died.
//!
//! `lorehub.repositories.description` and `default_branch` are copied from the create intent by the
//! insert that registers the repository, `NULL` without one (a create through Lore's CLI);
//! `lorehub.updateDetails` (`details.rs`) rewrites the description with the `topics`;
//! `last_push_at` and `last_push_by` are written from the bridge's stream: the latest push event's
//! user, kept as the stream hears it, is written with now() before the stream's next reconcile (the
//! last write wins), never by the reconcile itself, so a first sighting and
//! a push made while the stream is down leave them as they were (`streams.rs`); they are the one
//! source of the last push, the admin page's too (`lorehub.events` is pruned, so it cannot answer it).
//!
//! `lorehub.repositories.generation` is the bridge's reconcile's compare-and-set: drawn from the
//! one sequence `lorehub.repository_generation` at insert and at each reconcile's commit, so a row
//! re-registered under the same id never reuses a value (`reconcile.rs`).
//!
//! `migrate` refuses a `lorehub.repositories` without the `registered_by`, `granted`, `description`,
//! `default_branch`, `last_push_at`, `last_push_by` and `generation` columns, a `lorehub.repository_intents` without
//! `description` and `default_branch`, and a `lorehub.locks` without `locked_at` (`CREATE TABLE IF NOT
//! EXISTS` keeps an older table): the remedy is `DROP SCHEMA lorehub CASCADE` and a fresh boot, no data migration.
//! `topics` is added to an older table in place ([`REPOSITORY_MIGRATIONS`]); `NULL` reads as none.

pub mod conformance;

mod activity;
mod admin;
mod admin_reads;
mod ancestry;
mod archive;
mod bridge;
mod catalog;
mod changes;
mod client;
mod commit;
mod default_role;
mod details;
mod event_log;
mod grpc;
mod leader;
mod locks;
mod marks;
mod members;
mod merges;
mod metadata;
mod other_reviewers;
mod pins;
mod prune;
mod reconcile;
mod reviewer_candidates;
mod revisions;
mod search;
mod service;
mod store;
mod streams;
mod suggest;
mod token;
mod touched;
mod user;
mod users;
mod watch_notices;
mod webhook_source;

use std::ffi::OsString;
use std::sync::{Arc, Mutex, OnceLock};

use accountsapi::{ClientDirectory, Directory, ServiceTokens, TokenVerifier, SWAROG_AUDIENCE};
use async_trait::async_trait;
use authzapi::{is_web_audience, AuthzCatalog, AuthzQuery, AuthzWrite, ResourceServer};
use catalog::CatalogState;
use lifecycle::{Context, Ddl, Module};
use service::Service;
use tokio::task::JoinHandle;

const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS lorehub;

CREATE SEQUENCE IF NOT EXISTS lorehub.repository_generation;

CREATE TABLE IF NOT EXISTS lorehub.repositories (
	id            bytea       CONSTRAINT repositories_pkey PRIMARY KEY
	                          CONSTRAINT repositories_id_check CHECK (octet_length(id) = 16),
	name          text        NOT NULL,
	registered_by text        NOT NULL,
	granted       boolean     NOT NULL DEFAULT false,
	registered_at timestamptz NOT NULL DEFAULT now(),
	description   text,
	default_branch text,
	last_push_at  timestamptz,
	last_push_by  text,
	generation    bigint      NOT NULL DEFAULT nextval('lorehub.repository_generation'),
	topics        text[]      DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS lorehub.repository_intents (
	repository_id bytea       NOT NULL
	                          CONSTRAINT repository_intents_repository_id_check CHECK (octet_length(repository_id) = 16),
	action        text        NOT NULL CONSTRAINT repository_intents_action_check CHECK (action IN ('create', 'delete')),
	user_id       text        NOT NULL,
	name          text,
	description   text,
	default_branch text,
	expires_at    timestamptz NOT NULL,
	CONSTRAINT repository_intents_pkey PRIMARY KEY (repository_id, action),
	CONSTRAINT repository_intents_name_check CHECK (action = 'delete' OR name IS NOT NULL)
);

CREATE TABLE IF NOT EXISTS lorehub.branch_heads (
	repository bytea NOT NULL REFERENCES lorehub.repositories (id) ON DELETE CASCADE,
	branch     bytea NOT NULL CONSTRAINT branch_heads_branch_check CHECK (octet_length(branch) = 16),
	name       text  NOT NULL,
	head       bytea NOT NULL,
	CONSTRAINT branch_heads_pkey PRIMARY KEY (repository, branch)
);

CREATE TABLE IF NOT EXISTS lorehub.reconciled_repositories (
	repository bytea CONSTRAINT reconciled_repositories_pkey PRIMARY KEY
	                 REFERENCES lorehub.repositories (id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS lorehub.first_pushes (
	repository bytea NOT NULL,
	branch     bytea NOT NULL,
	CONSTRAINT first_pushes_pkey PRIMARY KEY (repository, branch),
	CONSTRAINT first_pushes_branch_fkey FOREIGN KEY (repository, branch)
		REFERENCES lorehub.branch_heads (repository, branch) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS lorehub.locks (
	repository bytea NOT NULL REFERENCES lorehub.repositories (id) ON DELETE CASCADE,
	branch     bytea NOT NULL CONSTRAINT locks_branch_check CHECK (octet_length(branch) = 16),
	hash       bytea NOT NULL,
	path       text  NOT NULL,
	owner      text  NOT NULL,
	locked_at  timestamptz,
	CONSTRAINT locks_pkey PRIMARY KEY (repository, branch, hash)
);

CREATE TABLE IF NOT EXISTS lorehub.events (
	id         bigserial   CONSTRAINT events_pkey PRIMARY KEY,
	at         timestamptz NOT NULL DEFAULT now(),
	repository bytea       NOT NULL CONSTRAINT events_repository_check CHECK (octet_length(repository) = 16),
	topic      text        NOT NULL,
	branch     bytea       CONSTRAINT events_branch_check CHECK (octet_length(branch) = 16),
	actor      text,
	summary    jsonb       NOT NULL
);

CREATE TABLE IF NOT EXISTS lorehub.billing_snapshots (
	at    timestamptz CONSTRAINT billing_snapshots_pkey PRIMARY KEY DEFAULT now(),
	seats integer     NOT NULL CONSTRAINT billing_snapshots_seats_check CHECK (seats >= 0)
);

CREATE TABLE IF NOT EXISTS lorehub.pinned_repositories (
	user_id    text        NOT NULL,
	repository bytea       NOT NULL REFERENCES lorehub.repositories (id) ON DELETE CASCADE,
	pinned_at  timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT pinned_repositories_pkey PRIMARY KEY (user_id, repository)
);

CREATE TABLE IF NOT EXISTS lorehub.repository_stars (
	repository bytea       NOT NULL REFERENCES lorehub.repositories (id) ON DELETE CASCADE,
	user_id    text        NOT NULL,
	starred_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT repository_stars_pkey PRIMARY KEY (repository, user_id)
);

CREATE TABLE IF NOT EXISTS lorehub.repository_watches (
	repository bytea       NOT NULL REFERENCES lorehub.repositories (id) ON DELETE CASCADE,
	user_id    text        NOT NULL,
	watched_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT repository_watches_pkey PRIMARY KEY (repository, user_id)
);

-- What watchers are still to hear of; after_user is the last watcher a sent page covered.
CREATE TABLE IF NOT EXISTS lorehub.watch_notices (
	id          text        CONSTRAINT watch_notices_pkey PRIMARY KEY,
	repository  bytea       NOT NULL REFERENCES lorehub.repositories (id) ON DELETE CASCADE,
	kind        text        NOT NULL,
	actor       text,
	subject     text        NOT NULL,
	number      bigint      NOT NULL,
	title       text        NOT NULL,
	branch_name text        NOT NULL,
	excluded    text[]      NOT NULL,
	after_user  text        NOT NULL DEFAULT '',
	queued_at   timestamptz NOT NULL DEFAULT now(),
	not_before  timestamptz NOT NULL DEFAULT now(),
	attempts    integer     NOT NULL DEFAULT 0,
	claim       uuid
);

-- Never deleted: an access token issued before the deletion can still call pin or mark after the purge.
CREATE TABLE IF NOT EXISTS lorehub.purged_users (
	user_id text CONSTRAINT purged_users_pkey PRIMARY KEY
);

-- One key per user id, taken by pin, mark and the user.deleted purge.
CREATE OR REPLACE FUNCTION lorehub.lock_pins(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
    SELECT pg_advisory_xact_lock(hashtextextended('lorehub.pins/' || p_user, 0))
$$;

CREATE OR REPLACE FUNCTION lorehub.pin(p_user text, p_repository bytea, p_max integer, p_unreadable bytea[])
RETURNS text LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    PERFORM lorehub.lock_pins(p_user);
    IF EXISTS (SELECT 1 FROM lorehub.purged_users WHERE user_id = p_user) THEN
        RETURN 'purged';
    END IF;
    PERFORM 1 FROM lorehub.repositories WHERE id = p_repository AND granted FOR KEY SHARE;
    IF NOT FOUND THEN
        RETURN 'unknown';
    END IF;
    IF EXISTS (SELECT 1 FROM lorehub.pinned_repositories WHERE user_id = p_user AND repository = p_repository) THEN
        RETURN 'pinned';
    END IF;
    DELETE FROM lorehub.pinned_repositories WHERE user_id = p_user AND repository = ANY(p_unreadable);
    IF (SELECT count(*) FROM lorehub.pinned_repositories WHERE user_id = p_user) >= p_max THEN
        RETURN 'full';
    END IF;
    INSERT INTO lorehub.pinned_repositories (user_id, repository) VALUES (p_user, p_repository);
    RETURN 'pinned';
END;
$$;

-- Stars the repository, or watches it when p_watch; false for a purged user or no granted row.
CREATE OR REPLACE FUNCTION lorehub.mark(p_user text, p_repository bytea, p_watch boolean)
RETURNS boolean LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    PERFORM lorehub.lock_pins(p_user);
    IF EXISTS (SELECT 1 FROM lorehub.purged_users WHERE user_id = p_user) THEN
        RETURN false;
    END IF;
    PERFORM 1 FROM lorehub.repositories WHERE id = p_repository AND granted FOR KEY SHARE;
    IF NOT FOUND THEN
        RETURN false;
    END IF;
    IF p_watch THEN
        INSERT INTO lorehub.repository_watches (repository, user_id) VALUES (p_repository, p_user)
        ON CONFLICT DO NOTHING;
    ELSE
        INSERT INTO lorehub.repository_stars (repository, user_id) VALUES (p_repository, p_user)
        ON CONFLICT DO NOTHING;
    END IF;
    RETURN true;
END;
$$;

-- Everything lorehub keeps for a user: the pins, stars and watches.
CREATE OR REPLACE FUNCTION lorehub.purge_pins(p_user text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    PERFORM lorehub.lock_pins(p_user);
    INSERT INTO lorehub.purged_users (user_id) VALUES (p_user) ON CONFLICT DO NOTHING;
    DELETE FROM lorehub.pinned_repositories WHERE user_id = p_user;
    DELETE FROM lorehub.repository_stars WHERE user_id = p_user;
    DELETE FROM lorehub.repository_watches WHERE user_id = p_user;
END;
$$;"#;

/// Columns added to a live table, which [`SCHEMA_DDL`]'s `CREATE TABLE IF NOT EXISTS` leaves as it is.
const REPOSITORY_MIGRATIONS: &str =
    "ALTER TABLE lorehub.repositories ADD COLUMN IF NOT EXISTS topics text[] DEFAULT '{}'";

/// The audience of the Lore CLI login client's tokens.
const LOGIN_AUDIENCE_VAR: &str = "LORE_LOGIN_AUDIENCE";
const CLONE_HOST_VAR: &str = "LOREHUB_CLONE_HOST";
/// The anonymous client whose `public-viewer` grant makes a repository public.
const PUBLIC_CLIENT_VAR: &str = "LOREHUB_PUBLIC_CLIENT_ID";

/// Reads one process environment variable.
type Env = Box<dyn Fn(&str) -> Option<OsString> + Send + Sync>;

/// The lorehub module. It serves the `lorehubapi::User` ops (`user.rs`), mounts `lore.user.v1`
/// (`grpc.rs`) and serves `lorehubapi::Revisions` on the internal edge.
pub struct Lorehub {
    env: Env,
    catalog: OnceLock<Arc<dyn AuthzCatalog>>,
    server: OnceLock<Option<ResourceServer>>,
    catalog_state: Arc<CatalogState>,
    server_state: Arc<CatalogState>,
    declaring: Mutex<Option<JoinHandle<()>>>,
    bridge: OnceLock<leader::Supervisor<leader::PgCandidacy, leader::BridgeSession>>,
    revisions: Arc<revisions::LorehubRevisions>,
    merges: Arc<merges::LorehubMerges>,
    /// The configured default global role and the roles query its `start` check asks; `None`
    /// when [`default_role::ROLE_VAR`] is unset.
    default_role: OnceLock<Option<(String, Arc<dyn AuthzQuery>)>>,
    default_role_state: Arc<CatalogState>,
    /// The pool and bus the webhooks source declaration is emitted on, set by `init`.
    webhooks: OnceLock<(sqlx::PgPool, Arc<bus::Bus>)>,
    webhooks_state: Arc<CatalogState>,
    /// The watch notice worker, built by `init` and run by `start`.
    notices: OnceLock<Arc<watch_notices::Notices>>,
    notices_state: Arc<CatalogState>,
    notifying: Mutex<Option<JoinHandle<()>>>,
    /// The task re-declaring the webhooks source; apart from `declaring`, which ends once authz
    /// has the declarations, because this one never ends.
    redeclaring: Mutex<Option<JoinHandle<()>>>,
}

impl Default for Lorehub {
    fn default() -> Self {
        Lorehub::new()
    }
}

impl Lorehub {
    pub fn new() -> Lorehub {
        Lorehub::with_env(Box::new(|var| std::env::var_os(var)))
    }

    fn with_env(env: Env) -> Lorehub {
        Lorehub {
            env,
            catalog: OnceLock::new(),
            server: OnceLock::new(),
            catalog_state: Arc::new(CatalogState::new(
                "lorehub resource kind and roles not declared yet".into(),
            )),
            server_state: Arc::new(CatalogState::new("lorehub resource server not declared yet".into())),
            declaring: Mutex::new(None),
            bridge: OnceLock::new(),
            revisions: Arc::default(),
            merges: Arc::default(),
            default_role: OnceLock::new(),
            default_role_state: Arc::new(CatalogState::new("lorehub default global role not checked yet".into())),
            webhooks: OnceLock::new(),
            webhooks_state: Arc::new(CatalogState::new("lorehub webhooks source not declared yet".into())),
            notices: OnceLock::new(),
            notices_state: Arc::new(CatalogState::new("lorehub watch notice loop not started yet".into())),
            notifying: Mutex::new(None),
            redeclaring: Mutex::new(None),
        }
    }

    fn catalog(&self) -> anyhow::Result<Arc<dyn AuthzCatalog>> {
        self.catalog
            .get()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("lorehub.init must run before start"))
    }
}

#[async_trait]
impl Module for Lorehub {
    fn name(&self) -> &str {
        "lorehub"
    }

    /// `authz`: the catalog the kind and its resource server are declared in, and the grants on a
    /// repository. `accounts`: the token verifier, the user directory, the agents (`parents_of`, for activity labels and to refuse them a change of files) and the client directory.
    fn requires(&self) -> Vec<String> {
        vec!["authz".into(), "accounts".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        ctx.registry()
            .provide::<dyn lorehubapi::Revisions>(lorehubapi::revisions_rpc::REGISTRY_KEY, self.revisions.clone());
        ctx.registry()
            .provide::<dyn lorehubapi::Merges>(lorehubapi::merges_rpc::REGISTRY_KEY, self.merges.clone());
        ctx.registry()
            .provide::<dyn lorehubapi::Changes>(lorehubapi::changes_rpc::REGISTRY_KEY, self.merges.clone());
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        // Checked here, not in `init`: the tools that run `register` + `init` alone boot without
        // it. Before the pool is touched, so it fails even where no pool is wired.
        if login_audience(&*self.env)?.is_none() {
            anyhow::bail!("{LOGIN_AUDIENCE_VAR} is not set: lorehub needs the audience of the Lore CLI login client");
        }
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("lorehub requires a DB pool"))?;
        refuse_stale_tables(pool, "lorehub").await?;
        Ddl::new(pool)
            .sql(SCHEMA_DDL)
            .migration(REPOSITORY_MIGRATIONS)
            .index(
                "lorehub.events_at_idx",
                "CREATE INDEX events_at_idx ON lorehub.events (at)",
            )
            .index(
                "lorehub.events_repository_at_idx",
                "CREATE INDEX events_repository_at_idx ON lorehub.events (repository, at)",
            )
            .index("lorehub.events_branch_dated_idx", admin_reads::BRANCH_DATED_INDEX_DDL)
            .index(
                "lorehub.locks_owner_idx",
                "CREATE INDEX locks_owner_idx ON lorehub.locks (owner)",
            )
            .index(
                "lorehub.repository_stars_user_idx",
                "CREATE INDEX repository_stars_user_idx ON lorehub.repository_stars (user_id)",
            )
            .index(
                "lorehub.repository_watches_user_idx",
                "CREATE INDEX repository_watches_user_idx ON lorehub.repository_watches (user_id)",
            )
            .run()
            .await?;
        Ok(())
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        // Resolved in `init`, never lazily: `requirecheck` observes `register` + `init` only.
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("lorehub requires a DB pool"))?
            .clone();
        let server = catalog::resource_server(&*self.env)?;
        let login_audience = login_audience(&*self.env)?;
        let bridge = bridge::config(&*self.env, server.as_ref())?;
        let bridge_client = bridge.as_ref().map(|config| config.client_id.clone());
        let health = bridge::health_target(&*self.env)?;
        let clone_host = clone_host(&*self.env)?;
        let public_client = public_client(&*self.env)?;
        let default_role = default_role::configured(&*self.env)?;
        match &default_role {
            Some(role) => tracing::info!(role = %role, "lorehub: non-guest users receive a default global role"),
            None => tracing::info!("lorehub: LOREHUB_DEFAULT_GLOBAL_ROLE unset, so users receive no global role"),
        }
        match &public_client {
            Some(id) => tracing::info!(client = %id, "lorehub: the anonymous client makes repositories public"),
            None => tracing::info!("lorehub: LOREHUB_PUBLIC_CLIENT_ID unset, so no repository can be made public"),
        }
        match &server {
            Some(server) => tracing::info!(
                audience = %server.audience,
                root_domains = ?server.root_domains,
                "lorehub: declares its resource server to authz"
            ),
            None => tracing::info!("lorehub: LORE_AUDIENCE and LORE_RESOURCE_TEMPLATE unset, so no resource server"),
        }
        let registry = ctx.registry();
        let catalog = registry.require::<dyn AuthzCatalog>(authzapi::authz_catalog_rpc::REGISTRY_KEY);
        let write = registry.require::<dyn AuthzWrite>(authzapi::authz_write_rpc::REGISTRY_KEY);
        let query = registry.require::<dyn AuthzQuery>(authzapi::authz_query_rpc::REGISTRY_KEY);
        let verifier = registry.require::<dyn TokenVerifier>(accountsapi::token_verifier_rpc::REGISTRY_KEY);
        let directory = registry.require::<dyn Directory>(accountsapi::directory_rpc::REGISTRY_KEY);
        let clients = registry.require::<dyn ClientDirectory>(accountsapi::client_directory_rpc::REGISTRY_KEY);
        let agents = registry.require::<dyn accountsapi::Agents>(accountsapi::agents_rpc::REGISTRY_KEY);
        // The config, token cache and lead state are shared with the admin provider; nothing else is.
        let bridge = match bridge {
            Some(config) => {
                tracing::info!(url = %config.url, "lorehub: the event bridge is configured");
                let mint = registry.require::<dyn ServiceTokens>(accountsapi::service_tokens_rpc::REGISTRY_KEY);
                let sweep = config.sweep;
                let bridge = Arc::new(bridge::Bridge::new(config, mint));
                let session = leader::BridgeSession {
                    bridge: bridge.clone(),
                    pool: pool.clone(),
                    bus: ctx.bus().clone(),
                };
                let supervisor = leader::Supervisor::new(leader::PgCandidacy::new(pool.clone()), session, sweep);
                let lead = supervisor.health.clone();
                ctx.contribute(httpmw::READINESS_SLOT, leader::readiness_check(lead.clone()));
                self.bridge
                    .set(supervisor)
                    .map_err(|_| anyhow::anyhow!("lorehub.init ran twice"))?;
                Some((bridge, lead))
            }
            None => {
                tracing::info!("lorehub: LORE_GRPC_URL unset, so no event bridge");
                None
            }
        };
        self.catalog
            .set(catalog)
            .map_err(|_| anyhow::anyhow!("lorehub.init ran twice"))?;
        self.revisions.wire(bridge.as_ref().map(|(bridge, _)| bridge.clone()))?;
        self.revisions.wire_access(revisions::PublicAccess {
            store: store::Store::new(pool.clone()),
            query: query.clone(),
            public_client: public_client.clone(),
        })?;
        self.merges.wire(
            bridge.as_ref().map(|(bridge, _)| bridge.clone()),
            verifier.clone(),
            agents.clone(),
        )?;
        // Contributed unconditionally: `app::run` applies it iff this process serves an internal edge.
        let revisions = self.revisions.clone();
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| lorehubrpc::revisions_rpc::register_server(server, revisions)),
        );
        let merges = self.merges.clone();
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| lorehubrpc::merges_rpc::register_server(server, merges)),
        );
        let changes = self.merges.clone();
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| lorehubrpc::changes_rpc::register_server(server, changes)),
        );
        // Unset only where `migrate` never runs; such a boot accepts the resource server's
        // audience alone, or no token.
        let audiences = login_audience
            .into_iter()
            .chain(server.iter().map(|s| s.audience.clone()))
            .collect();
        let svc = Service::new(pool.clone(), ctx.bus().clone(), write.clone(), query.clone())
            .with_bridge_client(bridge_client);
        let svc = Arc::new(svc);
        let access = revisions::PublicAccess {
            store: store::Store::new(pool.clone()),
            query: query.clone(),
            public_client: public_client.clone(),
        };
        ctx.mount(grpc::router(grpc::Api::new(
            svc.clone(),
            access,
            verifier,
            directory.clone(),
            audiences,
        )));
        ctx.contribute(
            httpmw::READINESS_SLOT,
            catalog::readiness_check(catalog::READY_CHECK, self.catalog_state.clone()),
        );
        if server.is_some() {
            ctx.contribute(
                httpmw::READINESS_SLOT,
                catalog::readiness_check(catalog::SERVER_READY_CHECK, self.server_state.clone()),
            );
        }
        // No topology condition: the `cp.*` face serves it wherever lorehub runs.
        let (bridge, lead) = bridge.unzip();
        let user = Arc::new(user::LorehubUser {
            svc,
            store: store::Store::new(pool.clone()),
            query: query.clone(),
            write: write.clone(),
            bridge: bridge.clone(),
            client: client::LazyClient::default(),
            public_client: public_client.clone(),
            users: directory.clone(),
            agents,
            merges: self.merges.clone(),
        });
        for op in lorehubapi::user_rpc::operations(user.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| lorehubrpc::user_rpc::register_server(server, user.clone())),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, lorehubrpc::user_rpc::describe());
        let _ = self.notices.set(Arc::new(watch_notices::Notices {
            pool: pool.clone(),
            bus: ctx.bus().clone(),
            query: query.clone(),
            users: directory.clone(),
            public_client: public_client.clone(),
            renew_after: watch_notices::RENEW_AFTER,
        }));
        ctx.contribute(
            httpmw::READINESS_SLOT,
            catalog::readiness_check(watch_notices::READY_CHECK, self.notices_state.clone()),
        );
        ctx.bus().on_tx(
            watch_notices::REVIEW_OPENED_SUB,
            &reviewevents::OPENED,
            watch_notices::on_review_opened,
        );
        ctx.bus().on_tx(
            watch_notices::REVIEW_UPDATED_SUB,
            &reviewevents::UPDATED,
            watch_notices::on_review_updated,
        );
        let default_role_query = query.clone();
        let access = admin::AccessDeps {
            query,
            write: write.clone(),
            users: directory,
            clients,
        };
        let _ = self.webhooks.set((pool.clone(), ctx.bus().clone()));
        ctx.contribute(
            httpmw::READINESS_SLOT,
            catalog::readiness_check(webhook_source::READY_CHECK, self.webhooks_state.clone()),
        );
        let mut admin =
            admin::LorehubAdmin::new(pool, access, bridge, health, clone_host).with_public_client(public_client);
        if let Some(lead) = lead {
            admin = admin.leading_by(lead);
        }
        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin);
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        ctx.bus().on_tx_raw(
            prune::PRUNE_SUB,
            schedulerevents::FIRED.topic(),
            Arc::new(prune::PruneHandler),
        );
        // Subscribed with the role unset too: the cursors advance, so setting it later grants
        // from then on and never backfills.
        let granter = Arc::new(default_role::DefaultRole::new(
            default_role.clone(),
            write.clone(),
            self.catalog_state.clone(),
        ));
        let on_registered = granter.clone();
        ctx.bus().on_tx(
            default_role::REGISTERED_SUB,
            &accountsevents::USER_REGISTERED,
            move |_, e: accountsevents::UserRegistered| {
                let granter = on_registered.clone();
                Box::pin(async move { granter.registered(&e).await.map_err(bus::Error::transport) })
            },
        );
        ctx.bus().on_tx(
            default_role::PROMOTED_SUB,
            &accountsevents::USER_PROMOTED,
            move |_, e: accountsevents::UserPromoted| {
                let granter = granter.clone();
                Box::pin(async move { granter.promoted(&e).await.map_err(bus::Error::transport) })
            },
        );
        ctx.bus().on_tx(
            pins::USER_DELETED_SUB,
            &accountsevents::USER_DELETED,
            move |mut delivery, e: accountsevents::UserDeleted| {
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    pins::purge_user_tx(conn, &e.user_id)
                        .await
                        .map_err(bus::Error::transport)
                })
            },
        );
        if default_role.is_some() {
            ctx.contribute(
                httpmw::READINESS_SLOT,
                catalog::readiness_check(default_role::READY_CHECK, self.default_role_state.clone()),
            );
        }
        let _ = self
            .default_role
            .set(default_role.map(|role| (role, default_role_query)));
        let _ = self.server.set(server);
        Ok(())
    }

    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        let catalog = self.catalog()?;
        let (pool, bus) = self
            .webhooks
            .get()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("lorehub.init must run before start"))?;
        let webhooks_state = self.webhooks_state.clone();
        let state = self.catalog_state.clone();
        let server = self.server.get().cloned().flatten();
        let server_state = self.server_state.clone();
        let default_role = self.default_role.get().cloned().flatten();
        let default_role_state = self.default_role_state.clone();
        let authz = async move {
            catalog::declare_until_done(&*catalog, &state, tokio::time::sleep).await;
            // Side by side: a resource server authz refuses until an operator acts must not keep
            // the role check from running.
            let server = async {
                if let Some(server) = server {
                    catalog::declare_server_until_done(&*catalog, &server, &server_state, tokio::time::sleep).await;
                }
            };
            let role = async {
                if let Some((role, query)) = default_role {
                    let roles = || query.roles(catalog::KIND.into());
                    default_role::check_until_declared(&role, &default_role_state, roles, tokio::time::sleep).await;
                }
            };
            tokio::join!(server, role);
        };
        *self.declaring.lock().unwrap_or_else(|e| e.into_inner()) = Some(tokio::spawn(authz));
        // A task of its own: the webhooks declaration needs no authz.
        let webhooks = tokio::spawn(async move {
            let declare = || webhook_source::declare(&pool, &bus);
            webhook_source::keep_declared(&webhooks_state, tokio::time::sleep, declare).await;
        });
        *self.redeclaring.lock().unwrap_or_else(|e| e.into_inner()) = Some(webhooks);
        let notices = self
            .notices
            .get()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("lorehub.init must run before start"))?;
        let notifying = watch_notices::spawn(notices, self.notices_state.clone());
        *self.notifying.lock().unwrap_or_else(|e| e.into_inner()) = Some(notifying);
        if let Some(bridge) = self.bridge.get() {
            bridge.start();
        }
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        if let Some(bridge) = self.bridge.get() {
            bridge.stop().await;
        }
        let tasks = [&self.declaring, &self.redeclaring, &self.notifying]
            .map(|slot| slot.lock().unwrap_or_else(|e| e.into_inner()).take());
        for task in tasks.into_iter().flatten() {
            task.abort();
            let _ = task.await;
        }
        Ok(())
    }
}

/// The anonymous client's id, read from [`PUBLIC_CLIENT_VAR`] through `env`: `None` when it is unset
/// or blank, an error when it is not UTF-8, has surrounding whitespace or a control character, or is
/// longer than a client id can be.
fn public_client(env: &dyn Fn(&str) -> Option<OsString>) -> anyhow::Result<Option<String>> {
    let Some(raw) = env(PUBLIC_CLIENT_VAR) else {
        return Ok(None);
    };
    let id = raw
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid {PUBLIC_CLIENT_VAR}: value is not valid UTF-8"))?;
    if id.trim().is_empty() {
        return Ok(None);
    }
    if id.trim() != id || id.chars().any(char::is_control) {
        anyhow::bail!("invalid {PUBLIC_CLIENT_VAR}: surrounding whitespace or a control character");
    }
    if id.len() > accountsapi::MAX_CLIENT_ID_BYTES {
        anyhow::bail!(
            "invalid {PUBLIC_CLIENT_VAR}: over {} bytes",
            accountsapi::MAX_CLIENT_ID_BYTES
        );
    }
    Ok(Some(id))
}

/// The clone URL's host, read from [`CLONE_HOST_VAR`] through `env`: `None` when it is unset, an
/// error when it is not UTF-8, blank, or holds whitespace, a control character, `/`, `@`, `?` or
/// `#`, any of which would make `lore://<host>/<name>` name another host or path.
fn clone_host(env: &dyn Fn(&str) -> Option<OsString>) -> anyhow::Result<Option<String>> {
    let Some(raw) = env(CLONE_HOST_VAR) else {
        return Ok(None);
    };
    let host = raw
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid {CLONE_HOST_VAR}: value is not valid UTF-8"))?;
    if host.is_empty() {
        anyhow::bail!("invalid {CLONE_HOST_VAR}: blank");
    }
    if host
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '@' | '?' | '#'))
    {
        anyhow::bail!("invalid {CLONE_HOST_VAR}: a host holds no whitespace, control character, '/', '@', '?' or '#'");
    }
    Ok(Some(host))
}

/// The Lore CLI login audience, read from [`LOGIN_AUDIENCE_VAR`] through `env`: `None` when it is
/// unset, an error when it is not UTF-8, blank, has surrounding whitespace or a control character,
/// is an `http` or `https` audience, which names a resource server and which no client's tokens
/// carry, or is [`SWAROG_AUDIENCE`], which the gateway verifies and `TokenVerifier` refuses.
fn login_audience(env: &dyn Fn(&str) -> Option<OsString>) -> anyhow::Result<Option<String>> {
    let Some(raw) = env(LOGIN_AUDIENCE_VAR) else {
        return Ok(None);
    };
    let audience = raw
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid {LOGIN_AUDIENCE_VAR}: value is not valid UTF-8"))?;
    if audience.trim().is_empty() {
        anyhow::bail!("invalid {LOGIN_AUDIENCE_VAR}: blank");
    }
    if audience.trim() != audience || audience.chars().any(char::is_control) {
        anyhow::bail!("invalid {LOGIN_AUDIENCE_VAR}: surrounding whitespace or a control character");
    }
    if audience == SWAROG_AUDIENCE {
        anyhow::bail!("invalid {LOGIN_AUDIENCE_VAR}: the Swarog audience is the game API's");
    }
    if is_web_audience(&audience) {
        anyhow::bail!(
            "invalid {LOGIN_AUDIENCE_VAR}: an http:// or https:// audience names a resource server, not a client"
        );
    }
    Ok(Some(audience))
}

/// The columns added to a table after its first release, which `CREATE TABLE IF NOT EXISTS`
/// never adds to an older table.
const ADDED_COLUMNS: [(&str, &str); 10] = [
    ("repositories", "registered_by"),
    ("repositories", "granted"),
    ("repositories", "description"),
    ("repositories", "default_branch"),
    ("repositories", "last_push_at"),
    ("repositories", "last_push_by"),
    ("repositories", "generation"),
    ("repository_intents", "description"),
    ("repository_intents", "default_branch"),
    ("locks", "locked_at"),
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
                "lorehub: {schema}.{table} has no {column} column. \
                 Remedy: DROP SCHEMA {schema} CASCADE; and reboot."
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
