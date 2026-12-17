//! The `lorehub` control-plane provider: the Lore section's Repositories, Locks, Events, Server
//! instance and Billing pages. Tables come from lorehub's own schema; every write goes to loreserver
//! (the provider writes no lorehub table) and its result comes back through the event bridge.
//!
//! Loreserver is reached over one lazily built client of the provider's own, on the bridge's
//! token cache: only the token is shared, the bridge's leader runs keep their own client. With
//! `LORE_GRPC_URL` unset there is no bridge and every loreserver-backed call answers Unavailable;
//! the table-backed panels still draw.
//! The health check goes to `LORE_HTTP_URL`, which needs no bridge.
//! A repository's Access tab reads its holders and the kind's roles from authz and adds, changes and
//! removes a holder through authz's checked grant writes; neither needs loreserver. Its Visibility
//! panel makes the repository public or private: public is the anonymous client
//! (`LOREHUB_PUBLIC_CLIENT_ID`) holding [`PUBLIC_ROLE`] there, written through the same checked writes,
//! and that client never shows as a holder. The Repositories table reads its Visibility column from
//! the anonymous client's grants.
//! The Server instance page probes loreserver on each render and shows this replica's
//! notification streams while it leads the bridge.

use std::collections::BTreeMap;
use std::future::Future;
use std::ops::Bound;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use accountsapi::{ClientDirectory, Directory};
use async_trait::async_trait;
use authzapi::{AuthzQuery, AuthzWrite, Principal, PrincipalKind, RoleInfo, CREATOR_ROLE, MAX_PAGE_LIMIT};
use controlplane::{
    ago, ActionDecl, ActionPoint, Align, Banner, Cell, CellKind, Column, ConfirmSpec, ConfirmTone, ContributionDecl,
    DataTable, Delta, Emphasis, EntityHeader, EntityKindDecl, EntityRef, Field, FieldKind, FilterDef, FilterKind,
    FormSpec, InvokeCall, InvokeOutcome, KpiTile, Layout, Link, Manifest, NavEntry, NavSection, Noun, PageDecl,
    PageInfo, Palette, PanelBody, PanelQuery, Point, PrepareCall, Primitive, PropertyList, Provider, ReasonReq, Role,
    Row, SearchDecl, SearchHit, SearchQuery, ServiceItem, ServiceState, ServiceStatus, SortDir, Then, Timeline,
    TimelineEntry, Tone, DEFAULT_PANEL_DEADLINE_MS, DEFAULT_SEARCH_DEADLINE_MS, EVENT_LOG_PAGE, EVENT_LOG_PAGE_MODULE,
    MAX_SELECTED,
};
use futures::StreamExt;
use lore_wire::urc::rpc::ServerInfoResponse;
use lorehubevents::{BRANCH_CREATED, BRANCH_DELETED, BRANCH_PUSHED, LOCK_CHANGED};
use opsapi::Error;
use sqlx::PgPool;
use tokio::time::Instant;
use tonic::codegen::http::Uri;
use tonic::Code;

use crate::admin_reads::{
    self, After, BranchAfter, BranchQuery, BranchRow, EventBefore, EventCounts, EventKind, EventRow, LockAfter,
    LockFilter, LockRow, LockScope, RepoDetail, RepoHit, RepoQuery, RepoRow, Tiles,
};
use crate::bridge::{Bridge, HealthTarget};
use crate::catalog::{KIND as AUTHZ_KIND, PRESET_ROLES, PUBLIC_ACTIONS, PUBLIC_ROLE, REPO_CREATOR_ROLE};
use crate::client::{
    health, Answered, LazyClient, LoreClient, NewRepository, HEALTH_DEADLINE, HEALTH_PATH, NO_LORESERVER,
};
use crate::leader::Health;
use crate::service::{from_hex, to_hex, CREATE_REPO};
use crate::store::RepositoryId;
use crate::token::is_setup_error;

const MODULE: &str = "lorehub";

/// The sidebar section the pages sit in, between Users and Economy as the mockup orders it.
pub(crate) const SECTION: &str = "lorehub";
const SECTION_ORDER: i32 = 20;

pub(crate) const REPOS: &str = "repos";
pub(crate) const LOCKS: &str = "locks";
pub(crate) const EVENTS: &str = "events";
pub(crate) const SERVER: &str = "server";
pub(crate) const BILLING: &str = "billing";

/// Each page as `(id, nav label, icon, nav order, title, subtitle, contribution)`, in nav order.
pub(crate) const PAGES: [(&str, &str, &str, i32, &str, &str, &str); 5] = [
    (
        REPOS,
        "Repositories",
        "repo",
        10,
        "Repositories",
        "Hosted Lore",
        REPOS_LIST,
    ),
    (
        LOCKS,
        "Locks",
        "lock",
        30,
        "Locks",
        "Every exclusive file lock across all repositories.",
        LOCKS_LIST,
    ),
    (
        SERVER,
        "Server instance",
        "server",
        40,
        "Server instance",
        "One loreserver per deployment.",
        SERVER_STATUS,
    ),
    (
        EVENTS,
        "Events",
        "activity",
        50,
        "Events",
        "Pushes, branch changes and locks across all repositories.",
        EVENT_TIMELINE,
    ),
    (
        BILLING,
        "Billing & usage",
        "chart",
        60,
        "Billing & usage",
        "Seats holding Lore access.",
        "billing.seats",
    ),
];

/// The Repositories page's tile row, table and nav counter.
pub(crate) const REPOS_TILES: &str = "repos.tiles";
pub(crate) const REPOS_LIST: &str = "repos.list";
pub(crate) const REPOS_COUNT: &str = "repos.count";

/// The New repository action and its form's fields.
pub(crate) const REPOS_CREATE: &str = "repos.create";
pub(crate) const FIELD_NAME: &str = "name";
pub(crate) const FIELD_DESCRIPTION: &str = "description";
pub(crate) const FIELD_DEFAULT_BRANCH: &str = "default_branch";
pub(crate) const DEFAULT_BRANCH: &str = "main";
pub(crate) const NAME_TAKEN: &str = "A repository with this name exists.";
pub(crate) const REQUIRED: &str = "required";

/// The table's lock filter: its page URL key and options.
pub(crate) const PARAM_LOCKS: &str = "locks";
pub(crate) const WITH_LOCKS: &str = "with locks";
pub(crate) const WITHOUT_LOCKS: &str = "without locks";

/// The entity kind of a repository; its id is the 32-character lowercase hex id, the authz
/// resource form.
pub(crate) const KIND: &str = "repository";

/// The repository page's head, facts, Branches tab and label.
pub(crate) const REPO_HEADER: &str = "repo.header";
pub(crate) const REPO_FACT_LAST_PUSH: &str = "repo.fact.last_push";
pub(crate) const REPO_FACT_CLONE: &str = "repo.fact.clone";
pub(crate) const REPO_FACT_ID: &str = "repo.fact.id";
pub(crate) const REPO_FACT_REGISTERED: &str = "repo.fact.registered";
pub(crate) const REPO_FACT_REGISTERED_BY: &str = "repo.fact.registered_by";
pub(crate) const TAB_BRANCHES: &str = "branches";
pub(crate) const REPO_BRANCHES: &str = "repo.branches";
pub(crate) const REPO_PROTECTION: &str = "repo.protection";
pub(crate) const REPO_BRANCHES_COUNT: &str = "repo.branches.count";
pub(crate) const REPO_LABEL: &str = "repo.label";

/// The Branches tab's URL key naming the selected branch, which a branch name links to.
pub(crate) const PARAM_BRANCH: &str = "branch";

/// The Protection form's Save and its fields.
pub(crate) const REPO_PROTECTION_SAVE: &str = "repo.protection.save";
pub(crate) const FIELD_BRANCH: &str = "branch";
pub(crate) const FIELD_PROTECTED: &str = "protected";
/// Reasons a user op answers, part of the lorehub contract.
pub(crate) use lorehubapi::reasons::{
    NO_SUCH_BRANCH, PUBLIC_NOT_CONFIGURED, PUBLIC_ROLE_MISSING, PUBLIC_ROLE_TOO_BROAD, SEVERAL_BRANCHES,
    VISIBILITY_CHANGED,
};
pub(crate) const PROTECTION_NOTE: &str = "Calls BranchProtect / BranchUnprotect on loreserver.";

/// The Locks page's table and the repository page's Locks tab with its count.
pub(crate) const LOCKS_LIST: &str = "locks.list";
pub(crate) const TAB_LOCKS: &str = "locks";
pub(crate) const REPO_LOCKS: &str = "repo.locks";
pub(crate) const REPO_LOCKS_COUNT: &str = "repo.locks.count";

/// Force unlock of one row of the Locks page and of the Locks tab.
pub(crate) const FORCE_UNLOCK: &str = "lock.force-unlock";
pub(crate) const REPO_FORCE_UNLOCK: &str = "repo.lock.force-unlock";

/// The repository page's Access tab, its Add User tool and each row's Change role and Remove.
pub(crate) const TAB_ACCESS: &str = "access";
pub(crate) const REPO_ACCESS: &str = "repo.access";
pub(crate) const ACCESS_ADD: &str = "repo.access.add";
pub(crate) const ACCESS_CHANGE: &str = "repo.access.change";
pub(crate) const ACCESS_REMOVE: &str = "repo.access.remove";
pub(crate) const FIELD_USER: &str = "user";
pub(crate) const FIELD_ROLE: &str = "role";
pub(crate) const NOT_A_ROLE: &str = "is not one of the roles";
/// Add User on a user who already holds a role on the repository.
pub(crate) const ALREADY_HAS_ACCESS: &str = "already has access to this repository; use Change role…";
/// Change role or Remove after the holder's role changed since the tab was drawn.
pub(crate) const ACCESS_CHANGED: &str = "This holder's role on the repository changed since the tab was shown; \
     reload the tab and try again.";
/// Every page of the repository's holders and the kind's roles, each call two hops in the split.
pub(crate) const ACCESS_DEADLINE_MS: u32 = 5000;
/// A role whose stored actions the catalog no longer lists.
pub(crate) const NO_ACCESS: &str = "no access";
/// What the Change role and Remove modals call a holder accounts no longer knows.
pub(crate) const UNKNOWN_USER_NAME: &str = "a deleted user";
pub(crate) const UNKNOWN_CLIENT_NAME: &str = "a deleted service client";

/// The user page's Repositories tab with its count, its Add Repository tool and each row's
/// Change role and Remove: the lorehub grants of the user, written as the Access tab writes them.
pub(crate) const TAB_REPOSITORIES: &str = "repositories";
pub(crate) const USER_REPOS: &str = "user.repos";
pub(crate) const USER_REPOS_COUNT: &str = "user.repos.count";
pub(crate) const USER_REPO_ADD: &str = "user.repos.add";
pub(crate) const USER_REPO_CHANGE: &str = "user.repos.change";
pub(crate) const USER_REPO_REMOVE: &str = "user.repos.remove";
/// The tab's "Can create repositories" panel and its switch: the user's global role on lorehub,
/// [`REPO_CREATOR_ROLE`] or none, written through authz's checked global grant and revoke.
pub(crate) const USER_REPO_CREATOR: &str = "user.repos.creator";
pub(crate) const USER_REPO_CREATOR_SET: &str = "user.repos.creator.set";
pub(crate) const CAN_CREATE: &str = "Can create repositories";
pub(crate) const FIELD_CAN_CREATE: &str = "can_create";
/// The switch form's hidden copy of the global role the form showed: empty for none, else
/// [`REPO_CREATOR_ROLE`].
pub(crate) const HIDDEN_SHOWN: &str = "shown";
/// The switch on a user whose global role on lorehub is another than [`REPO_CREATOR_ROLE`].
pub(crate) const GLOBAL_ROLE_MANAGED: &str =
    "This user's global role on lorehub is managed on the Access control page; change it there.";
/// The switch after the user's global role on lorehub changed since the form was shown.
pub(crate) const GLOBAL_ROLE_CHANGED: &str = "This user's global role on lorehub changed since the tab was shown; \
     reload the tab and try again.";
/// The Access tab's Visibility panel, a one-row table whose row offers the one action that
/// applies: [`VISIBILITY_PUBLIC`] grants the anonymous client [`PUBLIC_ROLE`] on the repository
/// while it holds none there, [`VISIBILITY_PRIVATE`] revokes [`PUBLIC_ROLE`] while it holds it. Two
/// actions, so the `admin.action` record names the direction.
pub(crate) const REPO_VISIBILITY: &str = "repo.visibility";
pub(crate) const VISIBILITY_PUBLIC: &str = "repo.visibility.public";
pub(crate) const VISIBILITY_PRIVATE: &str = "repo.visibility.private";
pub(crate) const VISIBILITY: &str = "Visibility";
pub(crate) const PUBLIC: &str = "Public";
pub(crate) const PRIVATE: &str = "Private";
pub(crate) const VISIBILITY_HELP: &str =
    "Anyone can browse this repository in the portal without signing in. Cloning still needs access.";
/// The panel when accounts no longer knows the configured anonymous client.
pub(crate) const PUBLIC_CLIENT_MISSING: &str = "Anonymous client missing: the configured client no longer exists in \
     accounts. Deleting the anonymous client makes every public repository private. Recreate the client, set \
     LOREHUB_PUBLIC_CLIENT_ID and make repositories public again.";
/// A visibility write while the anonymous client holds another role than [`PUBLIC_ROLE`] there.
pub(crate) const VISIBILITY_MANAGED: &str = "The anonymous client's role on this repository is managed on the \
     Access control page; change it there.";
pub(crate) const FIELD_REPOSITORY: &str = "repository";
/// A grant on a resource no granted repository row names: the `urc-*` wildcard, a pending or
/// unregistered id.
pub(crate) const UNKNOWN_REPOSITORY: &str = "unknown repository";
pub(crate) const NOT_A_REPOSITORY: &str = "is not a repository";
/// Add Repository of a repository on which the user already holds a role.
pub(crate) const ALREADY_ON_REPOSITORY: &str = "this user already has access to this repository; use Change role…";
/// The Locks tables' filters: the repository name (page only) and the stale select.
pub(crate) const PARAM_REPO: &str = "repo";
pub(crate) const PARAM_STALE: &str = "stale";
pub(crate) const OLDER_THAN_14_D: &str = "older than 14 d";

pub(crate) const ALREADY_RELEASED: &str = "This lock was already released.";
pub(crate) const UNLOCK_NOTE: &str = "The owner's local edits are kept but may conflict on push.";
pub(crate) const ALL_RELEASED: &str = "These locks were already released.";
/// The bound on a selection's whole force unlock, its read and its Unlock calls, below the
/// portal's `controlplane::INVOKE_DEADLINE`.
pub(crate) const UNLOCK_BUDGET: Duration = Duration::from_secs(8);
const _: () = assert!(UNLOCK_BUDGET.as_nanos() < controlplane::INVOKE_DEADLINE.as_nanos());
pub(crate) const UNLOCK_CONCURRENCY: usize = 8;

/// The Events page's timeline and its last 24 hours' counts, and the repository page's Events
/// tab.
pub(crate) const EVENT_TIMELINE: &str = "events.timeline";
pub(crate) const EVENT_COUNTS: &str = "events.counts";
pub(crate) const TAB_EVENTS: &str = "events";
pub(crate) const REPO_EVENTS: &str = "repo.events";
pub(crate) const EVENT_META: &str = "durable lorehub.* topics";
/// The timeline's type filter: its page URL key and options, each a link tool on the timeline
/// after its All tool.
pub(crate) const PARAM_TYPE: &str = "type";
pub(crate) const EVENT_TYPES: [&str; 4] = ["push", "branch", "lock", "unlock"];
pub(crate) const EVENT_ALL: &str = "events.type.all";
/// The counts panel's link to core admin's event-plane page.
pub(crate) const EVENT_PLANE: &str = "events.plane";
pub(crate) const NO_EVENTS_MATCH: &str = "No events match";
/// Entries per timeline page.
pub(crate) const EVENT_PAGE_SIZE: usize = 50;

/// The Server instance page: loreserver's info, this replica's notification streams and the
/// health check.
pub(crate) const SERVER_STATUS: &str = "server.status";
pub(crate) const SERVER_STREAMS: &str = "server.streams";
pub(crate) const SERVER_HEALTH: &str = "server.health";
/// Above the health check's deadline and the ServerInfo bound, so the provider's own answer
/// arrives before the portal cuts the panel.
pub(crate) const SERVER_DEADLINE_MS: u32 = 7000;
pub(crate) const SERVER_INFO_BOUND: Duration = Duration::from_secs(4);
pub(crate) const STREAMS_META: &str = "NotificationService.Subscribe, one per repository";
pub(crate) const STREAMS_FOOT: &str =
    "Stream events are hints: a reconcile copies what changed onto the durable lorehub.* topics.";
pub(crate) const NOT_LEADER: &str = "Not the bridge leader";
pub(crate) const NO_STREAMS: &str = "No repository streams";
/// The Unavailable answer of the health check when no HTTP URL is configured.
pub(crate) const NO_HEALTH_URL: &str = "LORE_HTTP_URL is not set: lorehub has no health endpoint to probe";

/// The search palette's hits per query.
pub(crate) const SEARCH_LIMIT: u32 = 4;

/// Rows per table page.
pub(crate) const PAGE_SIZE: usize = 25;

/// What a value the table has none of shows.
const NONE: &str = "—";

/// The handles the Access tab works through: authz's reads and grant writes, and accounts'
/// user and client lookups that name a holder in a modal.
pub(crate) struct AccessDeps {
    pub(crate) query: Arc<dyn AuthzQuery>,
    pub(crate) write: Arc<dyn AuthzWrite>,
    pub(crate) users: Arc<dyn Directory>,
    pub(crate) clients: Arc<dyn ClientDirectory>,
}

pub(crate) struct LorehubAdmin {
    /// Lore's schema, read by the table-backed panels.
    pool: PgPool,
    /// The Access tab's authz and accounts handles.
    access: AccessDeps,
    /// The configured bridge, shared with the leader's session for its config and token cache.
    bridge: Option<Arc<Bridge>>,
    /// Built on the first loreserver-backed call.
    client: LazyClient,
    /// `LORE_HTTP_URL`, the health check's target; `None` when unset.
    health: Option<HealthTarget>,
    /// The bridge's lead and streams in this process; `None` without a bridge.
    lead: Option<Arc<Health>>,
    /// `LOREHUB_CLONE_HOST`, the host of a repository's clone URL; `None` when unset.
    clone_host: Option<String>,
    /// `LOREHUB_PUBLIC_CLIENT_ID`, the anonymous client whose [`PUBLIC_ROLE`] grant makes a repository
    /// public; `None` when unset.
    public_client: Option<String>,
}

impl LorehubAdmin {
    pub(crate) fn new(
        pool: PgPool,
        access: AccessDeps,
        bridge: Option<Arc<Bridge>>,
        health: Option<HealthTarget>,
        clone_host: Option<String>,
    ) -> LorehubAdmin {
        LorehubAdmin {
            pool,
            access,
            bridge,
            client: LazyClient::default(),
            health,
            lead: None,
            clone_host,
            public_client: None,
        }
    }

    /// The provider with `client` as the anonymous client of the Visibility panel and column.
    pub(crate) fn with_public_client(self, client: Option<String>) -> LorehubAdmin {
        LorehubAdmin {
            public_client: client,
            ..self
        }
    }

    /// Shows the streams of the bridge whose lead `lead` records.
    pub(crate) fn leading_by(self, lead: Arc<Health>) -> LorehubAdmin {
        LorehubAdmin {
            lead: Some(lead),
            ..self
        }
    }

    /// The provider's loreserver client, built once over the bridge's token cache.
    fn lore(&self) -> Result<&LoreClient, Error> {
        self.client.get(self.bridge.as_deref())
    }

    /// ServerInfo and, with an HTTP URL, a health check, side by side.
    async fn server_status(&self) -> Result<PanelBody, Error> {
        let bridge = self.bridge.as_ref().ok_or_else(|| Error::unavailable(NO_LORESERVER))?;
        let lore = self.lore()?;
        let probe = async {
            match &self.health {
                Some(target) => Some(Probe::of(target).await),
                None => None,
            }
        };
        let (info, probe) = tokio::join!(tokio::time::timeout(SERVER_INFO_BOUND, lore.server_info()), probe);
        let info = info
            .map_err(|_| {
                Error::unavailable(format!(
                    "loreserver did not answer ServerInfo within {} s",
                    SERVER_INFO_BOUND.as_secs()
                ))
            })?
            .map_err(|e| Error::unavailable(format!("{e:#}")))?;
        let http = self.health.as_ref().map(|target| authority(&target.url));
        Ok(status_body(
            &info,
            &authority(&bridge.config.url),
            http.as_deref(),
            probe.as_ref(),
        ))
    }

    /// The streams of this replica's lead; another replica's lead shows on that replica's page.
    async fn server_streams(&self) -> Result<PanelBody, Error> {
        let lead = self.lead.as_ref().ok_or_else(|| Error::unavailable(NO_LORESERVER))?;
        if !lead.leading() {
            return Ok(PanelBody::new(Primitive::Empty {
                title: NOT_LEADER.to_string(),
                detail: "This replica does not run the bridge; the leader's streams show on its own page.".to_string(),
            }));
        }
        let board = lead.streams().snapshot();
        let names: BTreeMap<RepositoryId, String> = if board.is_empty() {
            BTreeMap::new()
        } else {
            let ids: Vec<RepositoryId> = board.iter().map(|(id, _)| *id).collect();
            let mut conn = self.conn().await?;
            admin_reads::names(&mut conn, &ids)
                .await
                .map_err(db_error)?
                .into_iter()
                .collect()
        };
        let rows = board
            .iter()
            .map(|(id, activity)| StreamRow {
                name: names.get(id).cloned().unwrap_or_else(|| to_hex(id)),
                open: activity.is_open(),
                opens: activity.opens(),
                last_error: activity.last_error(),
                hints: activity.hints(),
            })
            .collect();
        Ok(streams_body(rows))
    }

    async fn server_health(&self) -> Result<PanelBody, Error> {
        let target = self.health.as_ref().ok_or_else(|| Error::unavailable(NO_HEALTH_URL))?;
        Ok(health_body(&authority(&target.url), &Probe::of(target).await))
    }

    async fn conn(&self) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, Error> {
        self.pool.acquire().await.map_err(db_error)
    }

    async fn tiles(&self) -> Result<PanelBody, Error> {
        let mut conn = self.conn().await?;
        let tiles = admin_reads::tiles(&mut conn, lorehubevents::BRANCH_PUSHED.topic())
            .await
            .map_err(db_error)?;
        Ok(tiles_body(&tiles))
    }

    async fn count(&self) -> Result<PanelBody, Error> {
        let mut conn = self.conn().await?;
        let count = admin_reads::granted_count(&mut conn).await.map_err(db_error)?;
        Ok(PanelBody::new(Primitive::Cell(cell(
            CellKind::Number,
            count.to_string(),
        ))))
    }

    async fn list(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let search = req.search.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let locks = match req.params.get(PARAM_LOCKS).map(String::as_str).unwrap_or("") {
            "" => LockFilter::Any,
            WITH_LOCKS => LockFilter::With,
            WITHOUT_LOCKS => LockFilter::Without,
            other => return Err(Error::invalid(format!("{MODULE}: no lock filter {other:?}"))),
        };
        let after = req.cursor.as_deref().map(parse_cursor).transpose()?;
        let query = RepoQuery {
            search,
            locks,
            after: after.as_ref(),
            limit: PAGE_SIZE as i64 + 1,
        };
        let mut conn = self.conn().await?;
        let rows = admin_reads::repositories(&mut conn, &query).await.map_err(db_error)?;
        let narrowed = search.is_some() || locks != LockFilter::Any;
        let total = if narrowed {
            None
        } else {
            Some(admin_reads::granted_count(&mut conn).await.map_err(db_error)?)
        };
        drop(conn);
        let anonymous = match self.anonymous() {
            Some(anonymous) => self.grants_of(&anonymous).await?,
            None => BTreeMap::new(),
        };
        Ok(repos_body(rows, total, &anonymous))
    }

    /// Creates a repository on loreserver under two fresh random ids; lorehub's row appears once
    /// loreserver registers it and the bridge's next reads see it.
    async fn create(&self, input: &BTreeMap<String, String>) -> Result<InvokeOutcome, Error> {
        let lore = self.lore()?;
        let new = match new_repository(input) {
            Ok(new) => new,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        match lore.create_repository(&new).await {
            Ok(()) => Ok(InvokeOutcome::Ok {
                message: format!(
                    "Repository {} created with id {}. It appears here once the bridge registers it.",
                    new.name,
                    to_hex(&new.id)
                ),
                reveal: None,
                redirect: None,
            }),
            Err(e) => self.create_error(e),
        }
    }

    fn create_error(&self, e: anyhow::Error) -> Result<InvokeOutcome, Error> {
        if is_setup_error(&e) {
            return Err(Error::unavailable(format!("{e:#}")));
        }
        match e.downcast_ref::<Answered>().map(|a| a.code) {
            Some(Code::AlreadyExists) => Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(
                FIELD_NAME.to_string(),
                NAME_TAKEN.to_string(),
            )]))),
            Some(Code::PermissionDenied) => {
                let client = self.bridge.as_ref().map_or("", |b| b.config.client_id.as_str());
                Err(Error::unavailable(format!(
                    "lorehub: the service client {client} needs lorehub's global create-repo role to create a \
                     repository (docs/reference/lorehub.md): {e:#}"
                )))
            }
            Some(Code::InvalidArgument) => Err(Error::invalid(format!("{e:#}"))),
            _ => Err(Error::unavailable(format!("{e:#}"))),
        }
    }

    /// The granted repository `entity` names with its page head, or NotFound.
    async fn detail(&self, entity: Option<&EntityRef>) -> Result<(RepositoryId, RepoDetail), Error> {
        let id = repository_of(entity)?;
        let mut conn = self.conn().await?;
        let repo = admin_reads::repository(&mut conn, &id).await.map_err(db_error)?;
        Ok((id, repo.ok_or_else(|| no_repository(&id))?))
    }

    /// One fact of the repository page's head.
    async fn fact(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let (id, repo) = self.detail(req.entity.as_ref()).await?;
        let cell = match req.contribution.as_str() {
            REPO_FACT_LAST_PUSH => last_push_fact(&repo),
            REPO_FACT_CLONE => clone_fact(self.clone_host.as_deref(), &repo.name),
            REPO_FACT_ID => cell(CellKind::Mono, to_hex(&id)),
            REPO_FACT_REGISTERED => cell(CellKind::Text, format!("registered {}", repo.registered_at)),
            _ => registered_by_fact(&repo.registered_by),
        };
        Ok(PanelBody::new(Primitive::Cell(cell)))
    }

    async fn branch_count(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let (id, _) = self.detail(req.entity.as_ref()).await?;
        let mut conn = self.conn().await?;
        let count = admin_reads::branch_count(&mut conn, &id).await.map_err(db_error)?;
        Ok(PanelBody::new(Primitive::Cell(cell(
            CellKind::Number,
            count.to_string(),
        ))))
    }

    /// The Branches table; the selected branch (`PARAM_BRANCH`, else the first) is highlighted.
    async fn branches(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let (id, _) = self.detail(req.entity.as_ref()).await?;
        let search = req.search.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let after = req.cursor.as_deref().map(parse_branch_cursor).transpose()?;
        let query = BranchQuery {
            repository: &id,
            search,
            after: after.as_ref(),
            limit: PAGE_SIZE as i64 + 1,
        };
        let mut conn = self.conn().await?;
        let rows = admin_reads::branches(&mut conn, &query).await.map_err(db_error)?;
        let all = admin_reads::branch_count(&mut conn, &id).await.map_err(db_error)?;
        let wanted = req.params.get(PARAM_BRANCH).map(String::as_str);
        let selected = admin_reads::selected_branch(&mut conn, &id, wanted)
            .await
            .map_err(db_error)?;
        Ok(branches_body(&id, rows, all, search.is_some(), selected.as_deref()))
    }

    /// The Protection form on the selected branch (`PARAM_BRANCH`, else the first).
    async fn protection(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let (id, _) = self.detail(req.entity.as_ref()).await?;
        let mut conn = self.conn().await?;
        let names = admin_reads::branch_names(&mut conn, &id).await.map_err(db_error)?;
        Ok(protection_body(names, req.params.get(PARAM_BRANCH).map(String::as_str)))
    }

    /// Each requested repository's name, keyed by its id; an id naming no granted repository is
    /// left out.
    async fn labels(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let ids: Vec<RepositoryId> = req.refs.iter().filter_map(|r| from_hex(r)).collect();
        if ids.is_empty() {
            return Ok(PanelBody::new(Primitive::ColumnCells(BTreeMap::new())));
        }
        let mut conn = self.conn().await?;
        let names = admin_reads::names(&mut conn, &ids).await.map_err(db_error)?;
        let cells = names
            .into_iter()
            .map(|(id, name)| (to_hex(&id), cell(CellKind::Text, name)));
        Ok(PanelBody::new(Primitive::ColumnCells(cells.collect())))
    }

    /// Protects or unprotects the branch the form names: its id is looked up by name in
    /// `lorehub.branch_heads`. Loreserver reports no state back, so the answer says only what was sent.
    async fn protect(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let lore = self.lore()?;
        let (id, _) = self.detail(req.entity.as_ref()).await?;
        let (name, on) = match protection_input(&req.input) {
            Ok(input) => input,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        let mut conn = self.conn().await?;
        let found = branch_to_protect(&mut conn, &id, &name).await.map_err(db_error)?;
        drop(conn);
        let branch = match found {
            Ok(branch) => branch,
            Err(why) => return Ok(field_error(FIELD_BRANCH, why)),
        };
        let what = if on { "BranchProtect" } else { "BranchUnprotect" };
        match lore.protect(&id, &branch, on).await {
            Ok(()) => Ok(InvokeOutcome::Ok {
                message: format!("Sent {what} for {name}; loreserver does not report the state back."),
                reveal: None,
                redirect: None,
            }),
            Err(e) => Err(protect_error(e, self.bridge.as_deref(), protect_invalid_for_operator)),
        }
    }

    /// The Locks page's table (`repository` `None`) or a repository's Locks tab.
    async fn locks(&self, req: &PanelQuery, repository: Option<&RepositoryId>) -> Result<PanelBody, Error> {
        let search = req.search.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let stale = match req.params.get(PARAM_STALE).map(String::as_str).unwrap_or("") {
            "" => false,
            OLDER_THAN_14_D => true,
            other => return Err(Error::invalid(format!("{MODULE}: no stale filter {other:?}"))),
        };
        let repo_name = match repository {
            Some(_) => None,
            None => req.params.get(PARAM_REPO).map(String::as_str).filter(|s| !s.is_empty()),
        };
        let after = req.cursor.as_deref().map(parse_lock_cursor).transpose()?;
        let scope = LockScope {
            repository,
            repo_name,
            stale,
            search,
            ..LockScope::default()
        };
        let mut conn = self.conn().await?;
        let rows = admin_reads::locks(&mut conn, &scope, after.as_ref(), PAGE_SIZE as i64 + 1)
            .await
            .map_err(db_error)?;
        let total = admin_reads::lock_count(&mut conn, &scope).await.map_err(db_error)?;
        let repos = match repository {
            Some(_) => None,
            None => Some(admin_reads::granted_names(&mut conn).await.map_err(db_error)?),
        };
        Ok(locks_body(rows, total, repos))
    }

    async fn lock_count(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let (id, _) = self.detail(req.entity.as_ref()).await?;
        let mut conn = self.conn().await?;
        let scope = LockScope {
            repository: Some(&id),
            ..LockScope::default()
        };
        let count = admin_reads::lock_count(&mut conn, &scope).await.map_err(db_error)?;
        Ok(PanelBody::new(Primitive::Cell(cell(
            CellKind::Number,
            count.to_string(),
        ))))
    }

    /// The Events timeline (`repository` `None`) or a repository's Events tab, which has no type
    /// filter.
    async fn events(&self, req: &PanelQuery, repository: Option<&RepositoryId>) -> Result<PanelBody, Error> {
        let kind = match repository {
            Some(_) => None,
            None => {
                let raw = req.params.get(PARAM_TYPE).map(String::as_str).filter(|s| !s.is_empty());
                raw.map(event_kind).transpose()?
            }
        };
        let before = req.before.as_deref().map(parse_event_cursor).transpose()?;
        let mut conn = self.conn().await?;
        let limit = EVENT_PAGE_SIZE as i64 + 1;
        let rows = admin_reads::events(&mut conn, repository, kind, before.as_ref(), limit)
            .await
            .map_err(db_error)?;
        Ok(events_body(rows, kind.is_some(), repository.is_none()))
    }

    async fn event_counts(&self) -> Result<PanelBody, Error> {
        let mut conn = self.conn().await?;
        let counts = admin_reads::event_counts(&mut conn).await.map_err(db_error)?;
        Ok(counts_body(&counts))
    }

    /// The Access table: every principal holding a role on this repository, a page of them with
    /// the lorehub actions their role gives there.
    async fn access(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let (id, _) = self.detail(req.entity.as_ref()).await?;
        let after = req.cursor.as_deref().map(parse_access_cursor).transpose()?;
        let resource = to_hex(&id);
        let mut held: BTreeMap<(String, String), AccessRow> = BTreeMap::new();
        for holder in holders_on(self.access.query.as_ref(), &resource).await? {
            if self.is_anonymous(&holder.principal) {
                continue;
            }
            let row = AccessRow {
                principal: holder.principal,
                role: holder.role,
                actions: Vec::new(),
            };
            held.insert(access_key(&row.principal), row);
        }
        let total = held.len();
        let start = after.map_or(Bound::Unbounded, Bound::Excluded);
        let mut rows: Vec<AccessRow> = held
            .range((start, Bound::Unbounded))
            .take(PAGE_SIZE + 1)
            .map(|(_, row)| row.clone())
            .collect();
        let next_cursor = if rows.len() > PAGE_SIZE {
            rows.truncate(PAGE_SIZE);
            rows.last().map(|row| access_cursor_of(&row.principal))
        } else {
            None
        };
        let roles = self.access.query.roles(AUTHZ_KIND.into()).await?;
        for row in &mut rows {
            let actions = roles
                .iter()
                .find(|r| r.name == row.role)
                .map(|r| r.actions.as_slice())
                .unwrap_or_default();
            row.actions = actions.iter().filter(|a| *a != CREATE_REPO).cloned().collect();
        }
        Ok(access_body(rows, total as u64, next_cursor))
    }

    /// The roles an operator may give on a repository, as [`offered`] orders them.
    async fn offered_roles(&self) -> Result<Vec<RoleInfo>, Error> {
        Ok(offered(self.access.query.roles(AUTHZ_KIND.into()).await?))
    }

    /// The holder's name as accounts knows it: a user's handle, a client's display name; a
    /// holder accounts no longer knows is named as deleted.
    async fn holder_name(&self, p: &Principal) -> Result<String, Error> {
        Ok(match p.kind {
            PrincipalKind::User => match self.access.users.users_by_id(vec![p.id.clone()]).await?.pop() {
                Some(user) => user.handle,
                None => UNKNOWN_USER_NAME.to_string(),
            },
            PrincipalKind::Client => match self.access.clients.find_client(p.id.clone()).await? {
                Some(client) => client.display_name,
                None => UNKNOWN_CLIENT_NAME.to_string(),
            },
        })
    }

    /// The Add User form, the Change role form or the Remove confirmation of the repository
    /// `req.entity` names; the row actions name the holder their item binds.
    async fn prepare_access(&self, req: &PrepareCall) -> Result<Then, Error> {
        let (_, repo) = self.detail(req.entity.as_ref()).await?;
        if req.action == ACCESS_ADD {
            return Ok(Then::Form(add_user_form(&self.offered_roles().await?, &repo.name)));
        }
        let (role, principal) = parse_access_item(req.item.as_deref())?;
        let name = self.holder_name(&principal).await?;
        if req.action == ACCESS_CHANGE {
            return Ok(Then::Form(change_role_form(
                &self.offered_roles().await?,
                &role,
                &name,
                &repo.name,
            )));
        }
        Ok(Then::Confirm(remove_confirm(&role, &name, &repo.name)))
    }

    /// Gives a user a role on the repository (Add User), gives a holder another role (Change
    /// role) or removes its role (Remove), through authz's checked writes: Add only while the user
    /// holds no role there, Change role and Remove only while the holder's role is the one its row
    /// showed. Those two refusals answer the operator, even when the state asked for is already
    /// there (an Add with the role the user holds, a Remove of a holder already gone); authz's
    /// other refusals pass through, and a lost answer is Unavailable. Each write is logged with the
    /// operator who made it.
    async fn write_access(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let (id, repo) = self.detail(req.entity.as_ref()).await?;
        let resource = to_hex(&id);
        let (shown, principal) = match req.action.as_str() {
            ACCESS_REMOVE => {
                let (shown, principal) = parse_access_item(req.item.as_deref())?;
                let removed = self.access.write.revoke_checked(
                    AUTHZ_KIND.into(),
                    resource.clone(),
                    principal.clone(),
                    shown,
                    None,
                );
                removed.await.map_err(access_changed)?;
                tracing::info!(
                    operator = %req.operator, repository = %resource, principal = ?principal,
                    "lorehub admin: repository access removed"
                );
                return Ok(done(format!("Access to {} removed.", repo.name)));
            }
            ACCESS_CHANGE => {
                let (shown, principal) = parse_access_item(req.item.as_deref())?;
                (Some(shown), principal)
            }
            _ => {
                let user = req.input.get(FIELD_USER).map(String::as_str).unwrap_or_default();
                if user.is_empty() {
                    return Ok(field_error(FIELD_USER, REQUIRED));
                }
                (
                    None,
                    Principal {
                        kind: PrincipalKind::User,
                        id: user.to_string(),
                    },
                )
            }
        };
        let taken = (FIELD_USER, ALREADY_HAS_ACCESS);
        let role = match self.grant_chosen(req, &resource, &principal, shown, taken).await? {
            Ok(role) => role,
            Err(answer) => return Ok(answer),
        };
        tracing::info!(
            operator = %req.operator, repository = %resource, principal = ?principal, role = %role,
            "lorehub admin: repository access granted"
        );
        let what = if req.action == ACCESS_ADD {
            "User added"
        } else {
            "Role changed"
        };
        Ok(done(format!("{what}: {} on {}.", role_label(&role), repo.name)))
    }

    /// Gives `principal` the role `req`'s role field names on `resource` through authz's checked
    /// grant: with `shown` None only while it holds no role there, else only while its role is
    /// `shown`. The role written, or the form's answer: a role not offered, or, for an Add, the
    /// principal already holding one, which `taken` (field, message) points to Change role….
    async fn grant_chosen(
        &self,
        req: &InvokeCall,
        resource: &str,
        principal: &Principal,
        shown: Option<String>,
        taken: (&str, &str),
    ) -> Result<Result<String, InvokeOutcome>, Error> {
        let label = req.input.get(FIELD_ROLE).map(String::as_str).unwrap_or_default();
        let Some(role) = chosen_role(&self.offered_roles().await?, label) else {
            return Ok(Err(field_error(FIELD_ROLE, NOT_A_ROLE)));
        };
        let granted = self.access.write.grant_checked(
            AUTHZ_KIND.into(),
            resource.to_string(),
            principal.clone(),
            shown,
            role.clone(),
            None,
        );
        match granted.await {
            Ok(()) => Ok(Ok(role)),
            Err(e) if is_conflict(&e, authzapi::ALREADY_GRANTED) => Ok(Err(field_error(taken.0, taken.1))),
            Err(e) => Err(access_changed(e)),
        }
    }

    /// Every lorehub grant of `principal` by resource, read across authz's pages; never a global role.
    async fn grants_of(&self, principal: &Principal) -> Result<BTreeMap<String, String>, Error> {
        let mut grants = BTreeMap::new();
        let mut cursor = None;
        loop {
            let query = &self.access.query;
            let page = query
                .grants_of(principal.clone(), AUTHZ_KIND.into(), cursor, MAX_PAGE_LIMIT)
                .await?;
            grants.extend(page.grants.into_iter().map(|g| (g.resource, g.role)));
            match page.next {
                Some(next) => cursor = Some(next),
                None => return Ok(grants),
            }
        }
    }

    /// The names of the granted repositories among `resources`, by resource; a resource no granted
    /// row names (the `urc-*` wildcard, a pending or unregistered id) is left out.
    async fn repo_names<'a>(
        &self,
        resources: impl IntoIterator<Item = &'a str>,
    ) -> Result<BTreeMap<String, String>, Error> {
        let ids: Vec<RepositoryId> = resources.into_iter().filter_map(from_hex).collect();
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut conn = self.conn().await?;
        let names = admin_reads::names(&mut conn, &ids).await.map_err(db_error)?;
        Ok(names.into_iter().map(|(id, name)| (to_hex(&id), name)).collect())
    }

    /// How a modal names the repository of `resource`: its name, else [`unknown_repository`].
    async fn repo_label(&self, resource: &str) -> Result<String, Error> {
        let name = self.repo_names([resource]).await?.remove(resource);
        Ok(name.unwrap_or_else(|| unknown_repository(resource)))
    }

    /// The user's Repositories tab: a page of the user's lorehub grants in authz's resource order,
    /// each with its repository's name, or [`UNKNOWN_REPOSITORY`] and the short id.
    async fn user_repos(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let principal = user_of(req.entity.as_ref())?;
        let start = match req.cursor.as_deref() {
            Some(cursor) => Bound::Excluded(parse_user_repo_cursor(cursor)?),
            None => Bound::Unbounded,
        };
        let grants = self.grants_of(&principal).await?;
        let total = grants.len();
        let mut page: Vec<(String, String)> = grants
            .range((start, Bound::Unbounded))
            .take(PAGE_SIZE + 1)
            .map(|(resource, role)| (resource.clone(), role.clone()))
            .collect();
        let next_cursor = if page.len() > PAGE_SIZE {
            page.truncate(PAGE_SIZE);
            page.last().map(|(resource, _)| resource.clone())
        } else {
            None
        };
        let mut names = self
            .repo_names(page.iter().map(|(resource, _)| resource.as_str()))
            .await?;
        let rows = page
            .into_iter()
            .map(|(resource, role)| UserRepoRow {
                name: names.remove(&resource),
                resource,
                role,
            })
            .collect();
        Ok(user_repos_body(rows, total as u64, next_cursor))
    }

    async fn user_repo_count(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let grants = self.grants_of(&user_of(req.entity.as_ref())?).await?;
        Ok(PanelBody::new(Primitive::Cell(cell(
            CellKind::Number,
            grants.len().to_string(),
        ))))
    }

    /// The Add Repository form, the Change role form or the Remove confirmation of the user
    /// `req.entity` names; the row actions name the grant their item binds.
    async fn prepare_user_repos(&self, req: &PrepareCall) -> Result<Then, Error> {
        let principal = user_of(req.entity.as_ref())?;
        if req.action == USER_REPO_ADD {
            let name = self.holder_name(&principal).await?;
            return Ok(Then::Form(add_repository_form(&self.offered_roles().await?, &name)));
        }
        let (role, resource) = parse_user_repo_item(req.item.as_deref())?;
        let (name, repo) = (self.holder_name(&principal).await?, self.repo_label(&resource).await?);
        if req.action == USER_REPO_CHANGE {
            return Ok(Then::Form(change_role_form(
                &self.offered_roles().await?,
                &role,
                &name,
                &repo,
            )));
        }
        Ok(Then::Confirm(remove_confirm(&role, &name, &repo)))
    }

    /// Gives the user `req.entity` names a role on a repository (Add Repository), another role
    /// (Change role) or removes it (Remove), through authz's checked writes as [`Self::write_access`]
    /// does: Add only on a granted repository and while the user holds no role there, Change role
    /// and Remove only while the user's role is the one the row showed.
    async fn write_user_repos(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let principal = user_of(req.entity.as_ref())?;
        let (resource, shown, repo) = match req.action.as_str() {
            USER_REPO_REMOVE => {
                let (shown, resource) = parse_user_repo_item(req.item.as_deref())?;
                let repo = self.repo_label(&resource).await?;
                let write = &self.access.write;
                let removed = write.revoke_checked(AUTHZ_KIND.into(), resource.clone(), principal.clone(), shown, None);
                removed.await.map_err(access_changed)?;
                tracing::info!(
                    operator = %req.operator, repository = %resource, principal = ?principal,
                    "lorehub admin: repository access removed"
                );
                return Ok(done(format!("Access to {repo} removed.")));
            }
            USER_REPO_CHANGE => {
                let (shown, resource) = parse_user_repo_item(req.item.as_deref())?;
                let repo = self.repo_label(&resource).await?;
                (resource, Some(shown), repo)
            }
            _ => {
                let picked = req.input.get(FIELD_REPOSITORY).map(String::as_str).unwrap_or_default();
                if picked.is_empty() {
                    return Ok(field_error(FIELD_REPOSITORY, REQUIRED));
                }
                let Some(repo) = self.repo_names([picked]).await?.remove(picked) else {
                    return Ok(field_error(FIELD_REPOSITORY, NOT_A_REPOSITORY));
                };
                (picked.to_string(), None, repo)
            }
        };
        let taken = (FIELD_REPOSITORY, ALREADY_ON_REPOSITORY);
        let role = match self.grant_chosen(req, &resource, &principal, shown, taken).await? {
            Ok(role) => role,
            Err(answer) => return Ok(answer),
        };
        tracing::info!(
            operator = %req.operator, repository = %resource, principal = ?principal, role = %role,
            "lorehub admin: repository access granted"
        );
        let what = if req.action == USER_REPO_ADD {
            "Repository added"
        } else {
            "Role changed"
        };
        Ok(done(format!("{what}: {} on {repo}.", role_label(&role))))
    }

    /// The user's global role on lorehub, as authz answers it.
    async fn global_role_of(&self, principal: &Principal) -> Result<Option<String>, Error> {
        self.access
            .query
            .global_role(principal.clone(), AUTHZ_KIND.into())
            .await
    }

    /// The tab's "Can create repositories" panel of the user `req.entity` names.
    async fn user_creator(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let global = self.global_role_of(&user_of(req.entity.as_ref())?).await?;
        Ok(can_create_body(global.as_deref()))
    }

    /// The switch's form, preset to the user's global role on lorehub and carrying it; Invalid
    /// while the user holds another global role, which the switch never replaces.
    async fn prepare_can_create(&self, req: &PrepareCall) -> Result<Then, Error> {
        let principal = user_of(req.entity.as_ref())?;
        let shown = self.global_role_of(&principal).await?;
        if shown.as_deref().is_some_and(|role| role != REPO_CREATOR_ROLE) {
            return Err(Error::invalid(GLOBAL_ROLE_MANAGED));
        }
        let name = self.holder_name(&principal).await?;
        Ok(Then::Form(can_create_form(shown.as_deref(), &name)))
    }

    /// Sets or clears the user's global [`REPO_CREATOR_ROLE`] on lorehub through authz's checked
    /// global grant and revoke, against the global role the form showed: on from none grants it,
    /// off from [`REPO_CREATOR_ROLE`] revokes it, the shown state again writes nothing. Another
    /// global role is never replaced: a form showing one is Invalid, and one set since the form was
    /// shown makes authz refuse the write, which asks the operator to reload.
    async fn write_can_create(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let principal = user_of(req.entity.as_ref())?;
        let shown = match req.input.get(HIDDEN_SHOWN).map(String::as_str) {
            Some("") => None,
            Some(REPO_CREATOR_ROLE) => Some(REPO_CREATOR_ROLE),
            Some(_) => return Err(Error::invalid(GLOBAL_ROLE_MANAGED)),
            None => {
                return Err(Error::invalid(format!(
                    "{MODULE}: needs the global role the form showed"
                )))
            }
        };
        // An unchecked box posts nothing.
        let on = match req.input.get(FIELD_CAN_CREATE).map(String::as_str) {
            Some("true") => true,
            Some("false") | None => false,
            Some(_) => return Ok(field_error(FIELD_CAN_CREATE, "must be true or false")),
        };
        if on == shown.is_some() {
            return Ok(InvokeOutcome::NoOp {
                message: "Nothing changed.".to_string(),
            });
        }
        // Named before the write: a name lookup failing after it would answer Unavailable for a
        // write that landed, and the resubmit would be asked to reload.
        let name = self.holder_name(&principal).await?;
        let (write, kind, role) = (
            &self.access.write,
            AUTHZ_KIND.to_string(),
            REPO_CREATOR_ROLE.to_string(),
        );
        let written = if on {
            write.grant_global_checked(kind, principal.clone(), None, role).await
        } else {
            write.revoke_global_checked(kind, principal.clone(), role).await
        };
        written.map_err(global_role_changed)?;
        tracing::info!(
            operator = %req.operator, principal = ?principal, on,
            "lorehub admin: global repo-creator set"
        );
        let what = if on {
            "can now create repositories"
        } else {
            "can no longer create repositories"
        };
        Ok(done(format!("{name} {what}.")))
    }

    /// The anonymous client as an authz principal; `None` with `LOREHUB_PUBLIC_CLIENT_ID` unset.
    fn anonymous(&self) -> Option<Principal> {
        self.public_client.as_ref().map(|id| Principal {
            kind: PrincipalKind::Client,
            id: id.clone(),
        })
    }

    /// Whether `p` is the anonymous client, which the Access tab never lists as a holder.
    fn is_anonymous(&self, p: &Principal) -> bool {
        p.kind == PrincipalKind::Client && self.public_client.as_deref() == Some(p.id.as_str())
    }

    /// The anonymous client's role on `resource`; none while no anonymous client is configured.
    async fn anonymous_role(&self, resource: &str) -> Result<Option<String>, Error> {
        match self.anonymous() {
            Some(anonymous) => anonymous_role_on(self.access.query.as_ref(), resource, &anonymous).await,
            None => Ok(None),
        }
    }

    /// The Access tab's Visibility panel of the repository `req.entity` names: a note with no
    /// action while the anonymous client is not configured or accounts no longer knows it, else the
    /// repository's visibility with the one action that changes it.
    async fn visibility(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let (id, _) = self.detail(req.entity.as_ref()).await?;
        let Some(anonymous) = self.anonymous() else {
            return Ok(visibility_note("not configured", Tone::Info, PUBLIC_NOT_CONFIGURED));
        };
        if self.access.clients.find_client(anonymous.id).await?.is_none() {
            return Ok(visibility_note(
                "anonymous client missing",
                Tone::Warn,
                PUBLIC_CLIENT_MISSING,
            ));
        }
        let refused = public_refusal(&self.access.query.roles(AUTHZ_KIND.into()).await?).map(|r| r.text());
        Ok(visibility_body(
            self.anonymous_role(&to_hex(&id)).await?.as_deref(),
            refused.as_deref(),
        ))
    }

    /// The confirmation of Make public or Make private, once the anonymous client's role on the
    /// repository is still the one the panel offered that action for.
    async fn prepare_visibility(&self, req: &PrepareCall) -> Result<Then, Error> {
        let (id, repo) = self.detail(req.entity.as_ref()).await?;
        if self.anonymous().is_none() {
            return Err(Error::invalid(PUBLIC_NOT_CONFIGURED));
        }
        visibility_offered(&req.action, self.anonymous_role(&to_hex(&id)).await?.as_deref())?;
        if req.action == VISIBILITY_PUBLIC {
            public_role_sound(self.access.query.as_ref(), PublicRefusal::operator_error).await?;
        }
        Ok(Then::Confirm(visibility_confirm(&req.action, &repo.name)))
    }

    /// Makes the repository public (grants the anonymous client [`PUBLIC_ROLE`] while it holds no
    /// role there) or private (revokes [`PUBLIC_ROLE`] while it holds it), through authz's checked
    /// grant and revoke: the action names the state the panel showed. Make public is refused, and
    /// writes nothing, while [`PUBLIC_ROLE`] is missing or holds more than [`PUBLIC_ACTIONS`]. Any
    /// other role there, set on the Access control page, is never replaced: authz refuses the write,
    /// which asks the operator to reload, and the reloaded panel names that role.
    async fn write_visibility(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let (id, repo) = self.detail(req.entity.as_ref()).await?;
        let Some(anonymous) = self.anonymous() else {
            return Err(Error::invalid(PUBLIC_NOT_CONFIGURED));
        };
        let resource = to_hex(&id);
        let public = req.action == VISIBILITY_PUBLIC;
        let (query, write) = (self.access.query.as_ref(), self.access.write.as_ref());
        write_visibility(
            query,
            write,
            &resource,
            anonymous,
            public,
            PublicRefusal::operator_error,
        )
        .await?;
        tracing::info!(
            operator = %req.operator, repository = %resource, public,
            "lorehub admin: repository visibility set"
        );
        let what = if public { "public" } else { "private" };
        Ok(done(format!("{} is now {what}.", repo.name)))
    }

    /// The lock `item` names, read from `lorehub.locks` of a granted repository; Invalid for a
    /// malformed item or one of another repository than `entity`, `None` once it is released.
    async fn held(&self, entity: Option<&EntityRef>, item: Option<&str>) -> Result<Option<LockRow>, Error> {
        let (repository, branch, hash) = item
            .and_then(parse_lock_item)
            .ok_or_else(|| Error::invalid(format!("{MODULE}: the lock item is malformed")))?;
        if entity.is_some() && repository_of(entity)? != repository {
            return Err(Error::invalid(format!("{MODULE}: the lock is not of this {KIND}")));
        }
        let mut conn = self.conn().await?;
        admin_reads::lock(&mut conn, &repository, &branch, &hash)
            .await
            .map_err(db_error)
    }

    /// The still-held locks of `keys` in `keys` order, `None` for each one released, read from
    /// `lorehub.locks` of granted repositories in one query.
    async fn held_set(&self, keys: &[LockKey]) -> Result<Vec<Option<LockRow>>, Error> {
        let mut conn = self.conn().await?;
        let rows = admin_reads::locks_by_key(&mut conn, keys).await.map_err(db_error)?;
        let find = |(repository, branch, hash): &LockKey| {
            rows.iter()
                .find(|l| l.repository == *repository && l.branch == *branch && l.hash == *hash)
                .cloned()
        };
        Ok(keys.iter().map(find).collect())
    }

    /// A selection of one prepares as its row alone.
    async fn prepare_unlock(&self, req: &PrepareCall) -> Result<Then, Error> {
        let item = match selection(req.item.as_deref(), &req.items)? {
            Selection::One(item) => item,
            Selection::Set(items) => return self.prepare_unlock_set(req.entity.as_ref(), items).await,
        };
        let lock = self.held(req.entity.as_ref(), Some(item)).await?;
        let lock = lock.ok_or_else(|| Error::not_found(ALREADY_RELEASED))?;
        Ok(Then::Confirm(unlock_spec(&lock)))
    }

    async fn prepare_unlock_set(&self, entity: Option<&EntityRef>, items: &[String]) -> Result<Then, Error> {
        let keys = lock_keys(entity, items)?;
        let found = self.held_set(&keys).await?;
        let released = found.iter().filter(|lock| lock.is_none()).count();
        let held: Vec<LockRow> = found.into_iter().flatten().collect();
        if held.is_empty() {
            return Err(Error::not_found(ALL_RELEASED));
        }
        Ok(Then::Confirm(bulk_unlock_spec(&held, released)))
    }

    /// Sends one Unlock per lock the call names, as `lorehub.locks` holds it; a selection of one
    /// answers as its row alone.
    async fn force_unlock(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let lore = self.lore()?;
        let item = match selection(req.item.as_deref(), &req.items)? {
            Selection::One(item) => item,
            Selection::Set(items) => return self.force_unlock_set(lore, req.entity.as_ref(), items).await,
        };
        let Some(lock) = self.held(req.entity.as_ref(), Some(item)).await? else {
            return Ok(InvokeOutcome::NoOp {
                message: ALREADY_RELEASED.to_string(),
            });
        };
        match lore
            .unlock(&lock.repository, &lock.branch, &lock.hash, &lock.path)
            .await
        {
            Ok(()) => Ok(InvokeOutcome::Ok {
                message: format!(
                    "Unlock sent for {}; the table updates when the bridge next reconciles.",
                    lock.path
                ),
                reveal: None,
                redirect: None,
            }),
            Err(e) => match self.unlock_refusal(&e) {
                None => Ok(InvokeOutcome::NoOp {
                    message: format!("{} was already released.", lock.path),
                }),
                Some(refusal) => Err(refusal),
            },
        }
    }

    /// Unlocks only the confirmed `items`, at most `UNLOCK_CONCURRENCY` at a time, the read and
    /// the calls all within `UNLOCK_BUDGET`; a lock `lorehub.locks` no longer holds counts as
    /// already released.
    async fn force_unlock_set(
        &self,
        lore: &LoreClient,
        entity: Option<&EntityRef>,
        items: &[String],
    ) -> Result<InvokeOutcome, Error> {
        let deadline = Instant::now() + UNLOCK_BUDGET;
        let keys = lock_keys(entity, items)?;
        let read = tokio::time::timeout_at(deadline, self.held_set(&keys)).await;
        let found = read.map_err(|_| {
            let secs = UNLOCK_BUDGET.as_secs();
            Error::unavailable(format!(
                "{MODULE}: the locks were not read within {secs} s; no Unlock was sent"
            ))
        })??;
        let released = found.iter().filter(|lock| lock.is_none()).count();
        let held: Vec<LockRow> = found.into_iter().flatten().collect();
        let unlock = unlock_within(
            &held,
            deadline,
            |lock| lore.unlock(&lock.repository, &lock.branch, &lock.hash, &lock.path),
            |e| self.unlock_refusal(e),
        );
        let results = unlock.await;
        bulk_unlock_outcome(items.len(), released, results)
    }

    /// What a failed Unlock answers; `None` for `NOT_FOUND`, a lock no longer held.
    fn unlock_refusal(&self, e: &anyhow::Error) -> Option<Error> {
        if is_setup_error(e) {
            return Some(Error::unavailable(format!("{e:#}")));
        }
        match e.downcast_ref::<Answered>().map(|a| a.code) {
            Some(Code::NotFound) => None,
            Some(Code::PermissionDenied) => {
                let client = self.bridge.as_ref().map_or("", |b| b.config.client_id.as_str());
                Some(Error::unavailable(format!(
                    "lorehub: the service client {client} needs lorehub's global admin role to force unlock a file \
                     (docs/reference/lorehub.md): {e:#}"
                )))
            }
            Some(Code::InvalidArgument) => Some(Error::invalid(format!("{e:#}"))),
            _ => Some(Error::unavailable(format!("{e:#}"))),
        }
    }

    /// Granted repositories whose name contains the query, as palette hits.
    async fn search_repositories(&self, req: &SearchQuery) -> Result<Vec<SearchHit>, Error> {
        let q = req.q.trim();
        if req.kind != KIND || q.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.conn().await?;
        let limit = i64::from(req.limit.min(SEARCH_LIMIT));
        let hits = admin_reads::search(&mut conn, q, limit).await.map_err(db_error)?;
        Ok(hits.iter().map(search_hit).collect())
    }
}

/// The form's input as a repository to create, or the errors of each field.
fn new_repository(input: &BTreeMap<String, String>) -> Result<NewRepository, BTreeMap<String, String>> {
    let text = |key: &str| input.get(key).map(|v| v.trim().to_string()).unwrap_or_default();
    let (name, description, branch) = (text(FIELD_NAME), text(FIELD_DESCRIPTION), text(FIELD_DEFAULT_BRANCH));
    let mut errors = BTreeMap::new();
    for (key, value) in [(FIELD_NAME, &name), (FIELD_DEFAULT_BRANCH, &branch)] {
        if value.is_empty() {
            errors.insert(key.to_string(), REQUIRED.to_string());
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(NewRepository {
        id: rand::random(),
        name,
        description,
        default_branch_id: rand::random(),
        default_branch_name: branch,
    })
}

fn db_error(e: sqlx::Error) -> Error {
    Error::internal(format!("{MODULE}: {e}"))
}

/// The repository an entity names: Invalid for no entity or another kind, NotFound for an id
/// that is not 32 lowercase hex characters.
fn repository_of(entity: Option<&EntityRef>) -> Result<RepositoryId, Error> {
    let entity = entity.ok_or_else(|| Error::invalid(format!("{MODULE}: no {KIND} named")))?;
    if entity.kind != KIND {
        return Err(Error::invalid(format!("{MODULE}: {:?} is not a {KIND}", entity.kind)));
    }
    from_hex(&entity.id).ok_or_else(|| Error::not_found(format!("{MODULE}: no {KIND} {:?}", entity.id)))
}

/// A lock's whole key: repository, branch and hash.
type LockKey = (RepositoryId, Vec<u8>, Vec<u8>);

/// What a force unlock names: its row's `item`, or a selection.
enum Selection<'a> {
    One(&'a str),
    Set(&'a [String]),
}

/// A selection of one reads as that one item; Invalid for neither `item` nor `items`, or both.
fn selection<'a>(item: Option<&'a str>, items: &'a [String]) -> Result<Selection<'a>, Error> {
    match (item, items) {
        (Some(item), []) => Ok(Selection::One(item)),
        (None, [item]) => Ok(Selection::One(item)),
        (None, []) => Err(Error::invalid(format!("{MODULE}: no lock named"))),
        (None, items) => Ok(Selection::Set(items)),
        (Some(_), _) => Err(Error::invalid(format!("{MODULE}: both a lock and a selection named"))),
    }
}

/// The keys of `items` in order; Invalid over `MAX_SELECTED`, for any malformed item, or for one
/// of another repository than `entity`.
fn lock_keys(entity: Option<&EntityRef>, items: &[String]) -> Result<Vec<LockKey>, Error> {
    if items.len() > MAX_SELECTED {
        return Err(Error::invalid(format!(
            "{MODULE}: {} locks, over the cap of {MAX_SELECTED}",
            items.len()
        )));
    }
    let tab = entity.map(|entity| repository_of(Some(entity))).transpose()?;
    let key = |item: &String| {
        let key =
            parse_lock_item(item).ok_or_else(|| Error::invalid(format!("{MODULE}: the lock item is malformed")))?;
        if tab.as_ref().is_some_and(|repository| *repository != key.0) {
            return Err(Error::invalid(format!("{MODULE}: the lock is not of this {KIND}")));
        }
        Ok(key)
    };
    items.iter().map(key).collect()
}

/// Runs `unlock` on each of `locks`, at most `UNLOCK_CONCURRENCY` at a time, until `deadline`:
/// each lock's path and result in `locks` order, a failed call judged by `refusal` (`None` for a
/// lock no longer held).
pub(crate) async fn unlock_within<'a, F, Fut, R>(
    locks: &'a [LockRow],
    deadline: Instant,
    unlock: F,
    refusal: R,
) -> Vec<(String, UnlockResult)>
where
    F: Fn(&'a LockRow) -> Fut,
    Fut: Future<Output = anyhow::Result<()>>,
    R: Fn(&anyhow::Error) -> Option<Error>,
{
    let started: Vec<AtomicBool> = locks.iter().map(|_| AtomicBool::new(false)).collect();
    let mut answers: Vec<Option<anyhow::Result<()>>> = locks.iter().map(|_| None).collect();
    let started_ref = &started;
    let calls: Vec<_> = locks
        .iter()
        .map(unlock)
        .enumerate()
        .map(|(i, call)| async move {
            started_ref[i].store(true, Ordering::Relaxed);
            (i, call.await)
        })
        .collect();
    let mut calls = pin!(futures::stream::iter(calls).buffer_unordered(UNLOCK_CONCURRENCY));
    while let Ok(Some((i, answer))) = tokio::time::timeout_at(deadline, calls.next()).await {
        answers[i] = Some(answer);
    }
    let result = |(i, answer): (usize, Option<anyhow::Result<()>>)| match answer {
        Some(Ok(())) => UnlockResult::Sent,
        Some(Err(e)) => refusal(&e).map_or(UnlockResult::Released, UnlockResult::Refused),
        None if started[i].load(Ordering::Relaxed) => UnlockResult::Unknown,
        None => UnlockResult::NotSent,
    };
    locks
        .iter()
        .map(|lock| lock.path.clone())
        .zip(answers.into_iter().enumerate().map(result))
        .collect()
}

/// How the Unlock of one lock of a selection ended.
#[derive(Debug)]
pub(crate) enum UnlockResult {
    /// loreserver confirmed the Unlock.
    Sent,
    /// `NOT_FOUND`: the lock was no longer held.
    Released,
    Refused(Error),
    /// Started but not answered by the deadline: loreserver may have applied it.
    Unknown,
    /// Not started by the deadline.
    NotSent,
}

/// A selection's answer over the `n` locks named, `released` of which `lorehub.locks` no longer
/// held, and each other one's result by path: Ok with the counts once one Unlock was confirmed, NoOp
/// when every lock was already released, the first refusal when every other one was refused, else
/// Unavailable with the counts.
pub(crate) fn bulk_unlock_outcome(
    n: usize,
    mut released: usize,
    results: Vec<(String, UnlockResult)>,
) -> Result<InvokeOutcome, Error> {
    let (mut sent, mut failed, mut unknown, mut not_sent, mut refusal) = (0, Vec::new(), Vec::new(), Vec::new(), None);
    for (path, result) in results {
        match result {
            UnlockResult::Sent => sent += 1,
            UnlockResult::Released => released += 1,
            UnlockResult::Refused(e) => {
                refusal.get_or_insert(e);
                failed.push(path);
            }
            UnlockResult::Unknown => unknown.push(path),
            UnlockResult::NotSent => not_sent.push(path),
        }
    }
    if sent == 0 && unknown.is_empty() && not_sent.is_empty() {
        return match refusal {
            Some(e) => Err(e),
            None => Ok(InvokeOutcome::NoOp {
                message: ALL_RELEASED.to_string(),
            }),
        };
    }
    let mut parts = Vec::new();
    if released > 0 {
        parts.push(format!("{released} already released"));
    }
    if let Some(e) = &refusal {
        let first = if failed.len() > 1 { "first: " } else { "" };
        parts.push(format!(
            "{} failed: {} ({first}{})",
            failed.len(),
            failed.join(", "),
            e.msg
        ));
    }
    if !unknown.is_empty() {
        let secs = UNLOCK_BUDGET.as_secs();
        parts.push(format!(
            "{} no answer within {secs} s, outcome unknown: {}",
            unknown.len(),
            unknown.join(", ")
        ));
    }
    if !not_sent.is_empty() {
        parts.push(format!("{} not sent: {}", not_sent.len(), not_sent.join(", ")));
    }
    if sent == 0 {
        return Err(Error::unavailable(format!(
            "{MODULE}: no Unlock confirmed for {n}; {}.",
            parts.join("; ")
        )));
    }
    parts.insert(0, format!("Unlock confirmed for {sent} of {n}"));
    let message = format!(
        "{}. The table updates when the bridge next reconciles.",
        parts.join("; ")
    );
    Ok(InvokeOutcome::Ok {
        message,
        reveal: None,
        redirect: None,
    })
}

/// An unknown repository, or one whose registration is not granted yet.
fn no_repository(id: &RepositoryId) -> Error {
    Error::not_found(format!("{MODULE}: no {KIND} {}", to_hex(id)))
}

pub(crate) fn repo_ref(id: &RepositoryId) -> EntityRef {
    EntityRef {
        kind: KIND.to_string(),
        id: to_hex(id),
    }
}

/// accounts' entity kinds of a user and of an OIDC client, each labelled with its name.
pub(crate) const USER_KIND: &str = "user";
pub(crate) const CLIENT_KIND: &str = "oidc_client";

/// A holder's cell: a user labelled with its handle, a service client with its display name.
fn holder_cell(p: &Principal) -> Cell {
    match p.kind {
        PrincipalKind::User => principal(CellKind::User, &p.id),
        PrincipalKind::Client => Cell {
            label: Some(EntityRef {
                kind: CLIENT_KIND.to_string(),
                id: p.id.clone(),
            }),
            ..cell(CellKind::Text, p.id.clone())
        },
    }
}

/// The user `entity` names, as an authz principal; Invalid for any other entity.
fn user_of(entity: Option<&EntityRef>) -> Result<Principal, Error> {
    match entity {
        Some(e) if e.kind == USER_KIND && !e.id.is_empty() => Ok(Principal {
            kind: PrincipalKind::User,
            id: e.id.clone(),
        }),
        _ => Err(Error::invalid(format!("{MODULE}: needs the {USER_KIND} it acts on"))),
    }
}

/// A resource no granted repository row names, as the tab and its modals show it.
pub(crate) fn unknown_repository(resource: &str) -> String {
    format!("{UNKNOWN_REPOSITORY} {}", short_hex(resource))
}

/// A principal's cell, labelled as a user: the portal draws the user's handle, and a
/// service client's id, which names no user, as it is.
fn principal(kind: CellKind, id: &str) -> Cell {
    Cell {
        label: Some(EntityRef {
            kind: USER_KIND.to_string(),
            id: id.to_string(),
        }),
        ..cell(kind, id)
    }
}

fn done(message: String) -> InvokeOutcome {
    InvokeOutcome::Ok {
        message,
        reveal: None,
        redirect: None,
    }
}

fn field_error(key: &str, message: &str) -> InvokeOutcome {
    InvokeOutcome::FieldErrors(BTreeMap::from([(key.to_string(), message.to_string())]))
}

/// Whether `e` is authz's Conflict `code`.
pub(crate) fn is_conflict(e: &Error, code: &str) -> bool {
    e.status == opsapi::Status::Conflict && e.msg == code
}

/// authz's "the grant changed" as a Conflict asking the operator to reload; any other error as it is.
fn access_changed(e: Error) -> Error {
    if is_conflict(&e, authzapi::GRANT_CHANGED) {
        return Error::conflict(ACCESS_CHANGED);
    }
    e
}

/// authz's refusal of a visibility write, the anonymous client's role on the repository no longer
/// being the one the panel showed, as a Conflict asking the operator to reload; any other error as
/// it is.
fn visibility_changed(e: Error) -> Error {
    if is_conflict(&e, authzapi::GRANT_CHANGED) || is_conflict(&e, authzapi::ALREADY_GRANTED) {
        return Error::conflict(VISIBILITY_CHANGED);
    }
    e
}

/// Refuses Make public, as `refuse` answers the refusal, while lorehub's [`PUBLIC_ROLE`] is missing or
/// holds an action beyond [`PUBLIC_ACTIONS`], as authz lists it now.
pub(crate) async fn public_role_sound(query: &dyn AuthzQuery, refuse: fn(PublicRefusal) -> Error) -> Result<(), Error> {
    match public_refusal(&query.roles(AUTHZ_KIND.into()).await?) {
        Some(refusal) => Err(refuse(refusal)),
        None => Ok(()),
    }
}

/// Makes `resource` public (grants `anonymous` [`PUBLIC_ROLE`] while it holds no role there) or
/// private (revokes [`PUBLIC_ROLE`] while it holds it) through authz's checked grant and revoke, so
/// the state the caller saw is the one written over: another state is Conflict
/// [`VISIBILITY_CHANGED`]. Make public writes nothing while [`public_role_sound`] refuses it, answered
/// as `refuse` answers it. The Visibility panel and the user's `set_visibility` both write through
/// it.
pub(crate) async fn write_visibility(
    query: &dyn AuthzQuery,
    write: &dyn AuthzWrite,
    resource: &str,
    anonymous: Principal,
    public: bool,
    refuse: fn(PublicRefusal) -> Error,
) -> Result<(), Error> {
    let kind = AUTHZ_KIND.to_string();
    let written = if public {
        public_role_sound(query, refuse).await?;
        write
            .grant_checked(
                kind,
                resource.to_string(),
                anonymous,
                None,
                PUBLIC_ROLE.to_string(),
                None,
            )
            .await
    } else {
        write
            .revoke_checked(kind, resource.to_string(), anonymous, PUBLIC_ROLE.to_string(), None)
            .await
    };
    written.map_err(visibility_changed)
}

/// Whether the panel offers `action` while the anonymous client holds `held` on the repository:
/// Make public with no role, Make private with [`PUBLIC_ROLE`]. The other one is a Conflict asking
/// the operator to reload; any other role is Invalid, as it is managed on the Access control page.
pub(crate) fn visibility_offered(action: &str, held: Option<&str>) -> Result<(), Error> {
    match (held, action == VISIBILITY_PUBLIC) {
        (None, true) | (Some(PUBLIC_ROLE), false) => Ok(()),
        (None, false) | (Some(PUBLIC_ROLE), true) => Err(Error::conflict(VISIBILITY_CHANGED)),
        (Some(_), _) => Err(Error::invalid(VISIBILITY_MANAGED)),
    }
}

/// authz's refusal of a checked global write, the global role held no longer being the one the
/// form showed, as a Conflict asking the operator to reload; any other error as it is.
fn global_role_changed(e: Error) -> Error {
    if is_conflict(&e, authzapi::GRANT_CHANGED) || is_conflict(&e, authzapi::ALREADY_GRANTED) {
        return Error::conflict(GLOBAL_ROLE_CHANGED);
    }
    e
}

/// "last push 2 h ago by <pusher>", the pusher when the row has one; a dash with no push.
pub(crate) fn last_push_fact(repo: &RepoDetail) -> Cell {
    let Some(secs) = repo.last_push_ago_s else {
        return cell(CellKind::Muted, NONE);
    };
    let by = repo
        .pusher
        .iter()
        .flat_map(|p| [cell(CellKind::Text, "by"), principal(CellKind::Text, p)]);
    Cell {
        row: true,
        more: by.collect(),
        ..cell(CellKind::Text, format!("last push {}", ago(secs)))
    }
}

/// `lore://<host>/<name>`; a dash without `LOREHUB_CLONE_HOST`.
pub(crate) fn clone_fact(host: Option<&str>, name: &str) -> Cell {
    match host {
        Some(host) => cell(CellKind::Mono, format!("lore://{host}/{name}")),
        None => cell(CellKind::Muted, NONE),
    }
}

pub(crate) fn registered_by_fact(by: &str) -> Cell {
    Cell {
        row: true,
        more: vec![principal(CellKind::Text, by)],
        ..cell(CellKind::Text, "registered by")
    }
}

/// `"<branch id hex>.<name>"` of the last row shown; the name goes last, since it may hold dots.
pub(crate) fn branch_cursor_of(row: &BranchRow) -> String {
    format!("{}.{}", to_hex(&row.branch), row.name)
}

/// A hand-edited cursor is `Invalid` here, never a database error from the page query. A
/// branch name is loreserver's, so only a NUL, which PostgreSQL text cannot hold, is refused.
pub(crate) fn parse_branch_cursor(raw: &str) -> Result<BranchAfter, Error> {
    let invalid = || Error::invalid(format!("{MODULE}: the page cursor is malformed"));
    let (branch, name) = raw.split_once('.').ok_or_else(invalid)?;
    let branch = from_hex(branch).ok_or_else(invalid)?;
    if name.contains('\0') {
        return Err(invalid());
    }
    Ok(BranchAfter {
        name: name.to_string(),
        branch: branch.to_vec(),
    })
}

fn branch_row(repo: &RepositoryId, row: &BranchRow, selected: Option<&str>) -> Row {
    let params = BTreeMap::from([(PARAM_BRANCH.to_string(), row.name.clone())]);
    let select = Link::EntityTab {
        entity: repo_ref(repo),
        tab: TAB_BRANCHES.to_string(),
        params,
    };
    let updated = match row.updated_ago_s {
        Some(secs) => Cell {
            row: true,
            more: row.pusher.iter().map(|p| principal(CellKind::User, p)).collect(),
            ..cell(CellKind::Dim, ago(secs))
        },
        None => cell(CellKind::Muted, NONE),
    };
    Row {
        entity: None,
        cells: vec![
            Cell {
                link: Some(select),
                ..cell(CellKind::Text, row.name.clone())
            },
            cell(CellKind::Mono, to_hex(&row.head)),
            updated,
            cell(CellKind::Muted, NONE),
            cell(CellKind::Muted, NONE),
            cell(CellKind::Number, row.locks.to_string()),
        ],
        highlight: selected == Some(row.name.as_str()),
        item: None,
        actions: Vec::new(),
    }
}

/// The Branches table from up to `PAGE_SIZE + 1` rows, as `repos_body`; `all` is the
/// repository's branch count, the meta's total and, unless `narrowed`, the pager's.
pub(crate) fn branches_body(
    repo: &RepositoryId,
    mut rows: Vec<BranchRow>,
    all: i64,
    narrowed: bool,
    selected: Option<&str>,
) -> PanelBody {
    let next_cursor = if rows.len() > PAGE_SIZE {
        rows.truncate(PAGE_SIZE);
        rows.last().map(branch_cursor_of)
    } else {
        None
    };
    let table = DataTable {
        columns: vec![
            column("branch", "Branch", CellKind::Text, Align::Left),
            column("head", "Head", CellKind::Mono, Align::Left),
            column("updated", "Updated", CellKind::Dim, Align::Left),
            column("vs_default", "vs default", CellKind::Muted, Align::Left),
            column("protected", "Protected", CellKind::Muted, Align::Left),
            column("locks", "Locks", CellKind::Number, Align::Right),
        ],
        rows: rows.iter().map(|row| branch_row(repo, row, selected)).collect(),
        page: PageInfo {
            next_cursor,
            size: PAGE_SIZE as u32,
            total: (!narrowed).then_some(all.max(0) as u64),
        },
        filters: Vec::new(),
        search_placeholder: Some("Branch name".to_string()),
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(Noun::new("branch", "branches")),
    };
    PanelBody {
        meta: Some(format!("{} of {all}", rows.len())),
        ..PanelBody::new(Primitive::DataTable(table))
    }
}

/// The Protection form on `wanted` when a branch has that name, else on the first; an empty
/// state when the repository has no branch. The protected switch starts off: no RPC reads it.
pub(crate) fn protection_body(names: Vec<String>, wanted: Option<&str>) -> PanelBody {
    let selected = match wanted.filter(|w| names.iter().any(|n| n == w)) {
        Some(w) => w.to_string(),
        None => match names.first() {
            Some(first) => first.clone(),
            None => {
                return PanelBody::new(Primitive::Empty {
                    title: "No branches".to_string(),
                    detail: "The bridge has seen no branch of this repository.".to_string(),
                })
            }
        },
    };
    let field = |key: &str, label: &str, kind: FieldKind| Field {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        required: false,
        help: None,
        default: None,
        readonly: false,
        mono: false,
        placeholder: None,
    };
    let form = FormSpec {
        fields: vec![
            Field {
                required: true,
                mono: true,
                default: Some(selected.clone()),
                ..field(FIELD_BRANCH, "Branch", FieldKind::Enum(names))
            },
            Field {
                help: Some(
                    "Protection is a per-branch flag on loreserver. No call reads it back, so this switch \
                     does not show the branch's current state."
                        .to_string(),
                ),
                ..field(FIELD_PROTECTED, "Protected", FieldKind::Bool)
            },
        ],
        hidden: BTreeMap::new(),
        submit_label: "Save".to_string(),
        note: Some(PROTECTION_NOTE.to_string()),
        revision: None,
        title: None,
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    };
    PanelBody {
        heading: Some(selected),
        ..PanelBody::new(Primitive::Form(form))
    }
}

/// The id of the one branch of repository `id` named `name` (as given, not trimmed), or why
/// there is none to protect: [`NO_SUCH_BRANCH`] or [`SEVERAL_BRANCHES`]. The admin Protection form
/// and the user `protect` op both look the branch up here.
pub(crate) async fn branch_to_protect(
    conn: &mut sqlx::PgConnection,
    id: &RepositoryId,
    name: &str,
) -> Result<Result<Vec<u8>, &'static str>, sqlx::Error> {
    let mut ids = admin_reads::branch_ids(conn, id, name).await?;
    Ok(match ids.len() {
        1 => Ok(ids.remove(0)),
        0 => Err(NO_SUCH_BRANCH),
        _ => Err(SEVERAL_BRANCHES),
    })
}

/// A failed `BranchProtect` or `BranchUnprotect` as the admin Protection form and the user
/// `protect` op answer it: a bridge setup error, or loreserver's PERMISSION_DENIED (`bridge`'s
/// service client lacks lorehub's global admin role, an operator's fix), is Unavailable;
/// INVALID_ARGUMENT is answered as `invalid` answers it; anything else Unavailable.
pub(crate) fn protect_error(e: anyhow::Error, bridge: Option<&Bridge>, invalid: fn(anyhow::Error) -> Error) -> Error {
    if is_setup_error(&e) {
        return Error::unavailable(format!("{e:#}"));
    }
    match e.downcast_ref::<Answered>().map(|a| a.code) {
        Some(Code::PermissionDenied) => {
            let client = bridge.map_or("", |b| b.config.client_id.as_str());
            Error::unavailable(format!(
                "lorehub: the service client {client} needs lorehub's global admin role to protect a branch \
                 (docs/reference/lorehub.md): {e:#}"
            ))
        }
        Some(Code::InvalidArgument) => invalid(e),
        _ => Error::unavailable(format!("{e:#}")),
    }
}

/// loreserver's INVALID_ARGUMENT to a protect, for the admin Protection form: Invalid with its text.
pub(crate) fn protect_invalid_for_operator(e: anyhow::Error) -> Error {
    Error::invalid(format!("{e:#}"))
}

/// The Protection form's branch name, as typed since a branch name may hold edge whitespace, and
/// switch, or the errors of each field. An absent switch is off, as an unchecked box posts nothing.
pub(crate) fn protection_input(input: &BTreeMap<String, String>) -> Result<(String, bool), BTreeMap<String, String>> {
    let mut errors = BTreeMap::new();
    let name = input.get(FIELD_BRANCH).cloned().unwrap_or_default();
    if name.trim().is_empty() {
        errors.insert(FIELD_BRANCH.to_string(), REQUIRED.to_string());
    }
    let on = match input.get(FIELD_PROTECTED).map(String::as_str) {
        Some("true") => true,
        Some("false") | None => false,
        Some(_) => {
            errors.insert(FIELD_PROTECTED.to_string(), "must be true or false".to_string());
            false
        }
    };
    if errors.is_empty() {
        Ok((name, on))
    } else {
        Err(errors)
    }
}

pub(crate) fn search_hit(hit: &RepoHit) -> SearchHit {
    SearchHit {
        link: Link::Entity(repo_ref(&hit.id)),
        title: hit.name.clone(),
        subtitle: format!(
            "{} {}",
            hit.branches,
            Noun::new("branch", "branches").of(hit.branches.max(0) as u64)
        ),
        badge: Some(format!(
            "{} {}",
            hit.locks,
            Noun::new("lock", "locks").of(hit.locks.max(0) as u64)
        )),
    }
}

pub(crate) fn manifest() -> Manifest {
    Manifest {
        module: MODULE.to_string(),
        sections: vec![NavSection {
            id: SECTION.to_string(),
            label: "LoreHub".to_string(),
            order: SECTION_ORDER,
        }],
        entries: PAGES
            .iter()
            .map(|(id, label, icon, order, _, _, _)| NavEntry {
                section: SECTION.to_string(),
                id: id.to_string(),
                label: label.to_string(),
                icon: icon.to_string(),
                order: *order,
                page: id.to_string(),
                counter: (*id == REPOS).then(|| REPOS_COUNT.to_string()),
            })
            .collect(),
        pages: PAGES
            .iter()
            .map(|(id, _, _, _, title, subtitle, contribution)| page(id, title, subtitle, contribution))
            .collect(),
        entity_kinds: vec![EntityKindDecl {
            kind: KIND.to_string(),
            label: "Repository".to_string(),
            icon: "repo".to_string(),
        }],
        contributions: PAGES
            .iter()
            .map(|(id, _, _, _, title, _, list)| {
                // The Repositories and Locks tables have no head: an empty title draws none.
                let title = match *id {
                    REPOS | LOCKS => "",
                    EVENTS => "Timeline",
                    SERVER => "loreserver",
                    _ => title,
                };
                let decl = contribution(
                    list,
                    Point::Page(id.to_string()),
                    if *id == REPOS { 20 } else { 10 },
                    title,
                );
                match *id {
                    SERVER => ContributionDecl {
                        deadline_ms: SERVER_DEADLINE_MS,
                        ..decl
                    },
                    _ => decl,
                }
            })
            .chain([
                contribution(REPOS_TILES, Point::Page(REPOS.to_string()), 10, "Repositories"),
                contribution(REPOS_COUNT, Point::NavCounter, 0, "Repositories"),
                contribution(EVENT_COUNTS, Point::Page(EVENTS.to_string()), 20, "Last 24 h"),
                ContributionDecl {
                    deadline_ms: SERVER_DEADLINE_MS,
                    ..contribution(
                        SERVER_STREAMS,
                        Point::Page(SERVER.to_string()),
                        20,
                        "Notification streams",
                    )
                },
                ContributionDecl {
                    deadline_ms: SERVER_DEADLINE_MS,
                    ..contribution(SERVER_HEALTH, Point::Page(SERVER.to_string()), 30, "Health checks")
                },
            ])
            .chain(repository_contributions())
            .chain(user_contributions())
            .collect(),
        actions: vec![
            ActionDecl {
                id: REPOS_CREATE.to_string(),
                point: ActionPoint::PageHead(REPOS.to_string()),
                label: "New repository".to_string(),
                icon: "plus".to_string(),
                order: 10,
                danger: false,
                multi: false,
                min_role: Role::Operator,
                then: Then::Form(create_form()),
                implemented: true,
                emphasis: Emphasis::Primary,
                trailing_icon: false,
                icon_only: false,
                when_empty: false,
                prepare: false,
            },
            ActionDecl {
                id: REPO_PROTECTION_SAVE.to_string(),
                point: ActionPoint::PanelForm(REPO_PROTECTION.to_string()),
                label: "Save".to_string(),
                icon: String::new(),
                order: 10,
                danger: false,
                multi: false,
                min_role: Role::Operator,
                then: Then::Invoke,
                implemented: true,
                emphasis: Emphasis::Default,
                trailing_icon: false,
                icon_only: false,
                when_empty: false,
                prepare: false,
            },
        ]
        .into_iter()
        .chain([lock_action(true), lock_action(false)])
        .chain(access_actions())
        .chain(visibility_actions())
        .chain(user_repo_actions())
        .chain(event_actions())
        .collect(),
        search: vec![SearchDecl {
            kind: KIND.to_string(),
            label: "Lore repositories".to_string(),
            icon: "repo".to_string(),
            deadline_ms: DEFAULT_SEARCH_DEADLINE_MS,
        }],
        writes: true,
    }
}

fn page(id: &str, title: &str, subtitle: &str, contribution: &str) -> PageDecl {
    let repos = id == REPOS;
    PageDecl {
        id: id.to_string(),
        title: title.to_string(),
        subtitle: subtitle.to_string(),
        head_actions: if repos {
            vec![REPOS_CREATE.to_string()]
        } else {
            Vec::new()
        },
        tiles: if repos {
            vec![REPOS_TILES.to_string()]
        } else {
            Vec::new()
        },
        layout: match id {
            EVENTS => Layout::Grid21(vec![contribution.to_string()], vec![EVENT_COUNTS.to_string()]),
            SERVER => Layout::Rows(vec![
                Layout::Stack(vec![contribution.to_string()]),
                Layout::Grid2(vec![SERVER_STREAMS.to_string()], vec![SERVER_HEALTH.to_string()]),
            ]),
            _ => Layout::Stack(vec![contribution.to_string()]),
        },
        params: match id {
            REPOS => vec![PARAM_LOCKS.to_string()],
            LOCKS => vec![PARAM_REPO.to_string(), PARAM_STALE.to_string()],
            EVENTS => vec![PARAM_TYPE.to_string()],
            _ => Vec::new(),
        },
    }
}

fn contribution(id: &str, point: Point, order: i32, title: &str) -> ContributionDecl {
    ContributionDecl {
        id: id.to_string(),
        point,
        order,
        title: title.to_string(),
        icon: String::new(),
        min_role: Role::Viewer,
        cache_ttl_s: None,
        deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
        readonly: None,
    }
}

/// The repository page: its head, five facts, the Branches and Locks tabs with their counts, the
/// Access and Events tabs, and the label.
fn repository_contributions() -> Vec<ContributionDecl> {
    let summary = Point::EntitySummary(KIND.to_string());
    let fact = |id: &str, order: i32, icon: &str| ContributionDecl {
        icon: icon.to_string(),
        ..contribution(id, summary.clone(), order, "")
    };
    let tab = || Point::EntityTab {
        kind: KIND.to_string(),
        tab: TAB_BRANCHES.to_string(),
        tab_label: "Branches".to_string(),
        columns: 2,
        params: vec![PARAM_BRANCH.to_string()],
    };
    let locks_tab = || Point::EntityTab {
        kind: KIND.to_string(),
        tab: TAB_LOCKS.to_string(),
        tab_label: "Locks".to_string(),
        columns: 1,
        params: vec![PARAM_STALE.to_string()],
    };
    let access_tab = Point::EntityTab {
        kind: KIND.to_string(),
        tab: TAB_ACCESS.to_string(),
        tab_label: "Access".to_string(),
        columns: 1,
        params: Vec::new(),
    };
    let visibility = ContributionDecl {
        deadline_ms: ACCESS_DEADLINE_MS,
        ..contribution(REPO_VISIBILITY, access_tab.clone(), 5, VISIBILITY)
    };
    let events_tab = Point::EntityTab {
        kind: KIND.to_string(),
        tab: TAB_EVENTS.to_string(),
        tab_label: "Events".to_string(),
        columns: 1,
        params: Vec::new(),
    };
    vec![
        contribution(REPO_HEADER, Point::EntityHeader(KIND.to_string()), 0, ""),
        fact(REPO_FACT_LAST_PUSH, 10, "clock"),
        fact(REPO_FACT_CLONE, 20, "download"),
        fact(REPO_FACT_ID, 30, "hash"),
        fact(REPO_FACT_REGISTERED, 40, "plus"),
        fact(REPO_FACT_REGISTERED_BY, 50, "user"),
        contribution(REPO_BRANCHES, tab(), 10, "Branches"),
        contribution(REPO_PROTECTION, tab(), 20, "Protection"),
        contribution(
            REPO_BRANCHES_COUNT,
            Point::EntityTabCount {
                kind: KIND.to_string(),
                tab: TAB_BRANCHES.to_string(),
            },
            0,
            "Branches",
        ),
        contribution(REPO_LOCKS, locks_tab(), 10, ""),
        contribution(
            REPO_LOCKS_COUNT,
            Point::EntityTabCount {
                kind: KIND.to_string(),
                tab: TAB_LOCKS.to_string(),
            },
            0,
            "Locks",
        ),
        visibility,
        ContributionDecl {
            deadline_ms: ACCESS_DEADLINE_MS,
            ..contribution(REPO_ACCESS, access_tab, 10, "Who can access this repository")
        },
        contribution(REPO_EVENTS, events_tab, 10, "Events"),
        contribution(
            REPO_LABEL,
            Point::EntityLabel { kind: KIND.to_string() },
            0,
            "Repository",
        ),
    ]
}

/// The user page's Repositories tab: the "Can create repositories" panel above the table, and
/// the tab's count, each table and count reading every page of the user's grants.
fn user_contributions() -> Vec<ContributionDecl> {
    let tab = Point::EntityTab {
        kind: USER_KIND.to_string(),
        tab: TAB_REPOSITORIES.to_string(),
        tab_label: "Repositories".to_string(),
        columns: 1,
        params: Vec::new(),
    };
    let count = Point::EntityTabCount {
        kind: USER_KIND.to_string(),
        tab: TAB_REPOSITORIES.to_string(),
    };
    vec![
        ContributionDecl {
            deadline_ms: ACCESS_DEADLINE_MS,
            ..contribution(USER_REPO_CREATOR, tab.clone(), 5, CAN_CREATE)
        },
        ContributionDecl {
            deadline_ms: ACCESS_DEADLINE_MS,
            ..contribution(USER_REPOS, tab, 10, "Lore repositories this user can access")
        },
        ContributionDecl {
            deadline_ms: ACCESS_DEADLINE_MS,
            ..contribution(USER_REPOS_COUNT, count, 0, "Repositories")
        },
    ]
}

/// The Locks table's Force unlock of a row or a selection: `page` the Locks page's, else the
/// Locks tab's.
fn lock_action(page: bool) -> ActionDecl {
    let (table, id) = if page {
        (LOCKS_LIST, FORCE_UNLOCK)
    } else {
        (REPO_LOCKS, REPO_FORCE_UNLOCK)
    };
    ActionDecl {
        id: id.to_string(),
        point: ActionPoint::TableRow(table.to_string()),
        label: "Force unlock…".to_string(),
        icon: "unlock".to_string(),
        order: 10,
        danger: true,
        multi: true,
        min_role: Role::Operator,
        then: Then::Confirm(unlock_confirm(UNLOCK_NOTE.to_string(), Vec::new())),
        implemented: true,
        emphasis: Emphasis::Ghost,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: true,
    }
}

/// The Access tab's Add User tool and each row's Change role and Remove, every one prepared so
/// its modal lists the kind's current roles and names the repository and the holder.
fn access_actions() -> Vec<ActionDecl> {
    let ids = [ACCESS_ADD, ACCESS_CHANGE, ACCESS_REMOVE];
    grant_actions(REPO_ACCESS, ids, "Add User…", add_user_form(&[], ""))
}

/// The Visibility row's Make public and Make private, each prepared so its confirmation names the
/// repository and is refused once the visibility changed; the row lists the one that applies.
fn visibility_actions() -> Vec<ActionDecl> {
    let row = ActionPoint::TableRow(REPO_VISIBILITY.to_string());
    [
        (VISIBILITY_PUBLIC, "Make public", "unlock"),
        (VISIBILITY_PRIVATE, "Make private", "lock"),
    ]
    .into_iter()
    .map(|(id, label, icon)| ActionDecl {
        id: id.to_string(),
        point: row.clone(),
        label: label.to_string(),
        icon: icon.to_string(),
        order: 10,
        danger: false,
        multi: false,
        min_role: Role::Operator,
        then: Then::Confirm(visibility_confirm(id, "")),
        implemented: true,
        emphasis: Emphasis::Default,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: true,
    })
    .collect()
}

/// The user Repositories tab's Add Repository tool and each row's Change role and Remove,
/// prepared as the Access tab's, and the "Can create repositories" switch, prepared so its form
/// shows and carries the user's global role.
fn user_repo_actions() -> Vec<ActionDecl> {
    let ids = [USER_REPO_ADD, USER_REPO_CHANGE, USER_REPO_REMOVE];
    let mut actions = grant_actions(USER_REPOS, ids, "Add Repository…", add_repository_form(&[], ""));
    actions.push(ActionDecl {
        id: USER_REPO_CREATOR_SET.to_string(),
        point: ActionPoint::PanelTool(USER_REPO_CREATOR.to_string()),
        label: format!("{CAN_CREATE}…"),
        icon: "shield".to_string(),
        order: 10,
        danger: false,
        multi: false,
        min_role: Role::Operator,
        then: Then::Form(can_create_form(None, "")),
        implemented: true,
        emphasis: Emphasis::Ghost,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: true,
    });
    actions
}

/// A grant table's `[add, change, remove]` actions: the add tool labelled `add_label` over
/// `add_form`, and the row actions.
fn grant_actions(
    table: &str,
    [add, change, remove]: [&str; 3],
    add_label: &str,
    add_form: FormSpec,
) -> Vec<ActionDecl> {
    let action = |id: &str, point: ActionPoint, label: &str, icon: &str, order: i32, then: Then| ActionDecl {
        id: id.to_string(),
        point,
        label: label.to_string(),
        icon: icon.to_string(),
        order,
        danger: false,
        multi: false,
        min_role: Role::Operator,
        then,
        implemented: true,
        emphasis: Emphasis::Ghost,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: true,
    };
    let tool = ActionPoint::PanelTool(table.to_string());
    let row = ActionPoint::TableRow(table.to_string());
    vec![
        ActionDecl {
            emphasis: Emphasis::Default,
            when_empty: true,
            ..action(add, tool, add_label, "plus", 10, Then::Form(add_form))
        },
        action(
            change,
            row.clone(),
            "Change role…",
            "shield",
            10,
            Then::Form(change_role_form(&[], "", "", "")),
        ),
        ActionDecl {
            danger: true,
            ..action(
                remove,
                row,
                "Remove",
                "trash",
                20,
                Then::Confirm(remove_confirm("", "", "")),
            )
        },
    ]
}

/// The timeline's type links, All first, and the counts panel's link to core admin's event plane.
/// A type link stays on a timeline its type narrowed to nothing.
fn event_actions() -> Vec<ActionDecl> {
    let tool = |id: String, panel: &str, label: &str, order: i32, link: Link| ActionDecl {
        id,
        point: ActionPoint::PanelTool(panel.to_string()),
        label: label.to_string(),
        icon: String::new(),
        order,
        danger: false,
        multi: false,
        min_role: Role::Viewer,
        then: Then::Link(link),
        implemented: true,
        emphasis: Emphasis::Ghost,
        trailing_icon: false,
        icon_only: false,
        when_empty: true,
        prepare: false,
    };
    let types = EVENT_TYPES.iter().zip(2..).map(|(t, i)| {
        tool(
            format!("events.type.{t}"),
            EVENT_TIMELINE,
            t,
            10 * i,
            events_link(Some(t)),
        )
    });
    let plane = Link::Page {
        module: EVENT_LOG_PAGE_MODULE.to_string(),
        page: EVENT_LOG_PAGE.to_string(),
        params: BTreeMap::new(),
    };
    let plane = ActionDecl {
        icon: "right".to_string(),
        trailing_icon: true,
        ..tool(EVENT_PLANE.to_string(), EVENT_COUNTS, "Event plane", 10, plane)
    };
    std::iter::once(tool(
        EVENT_ALL.to_string(),
        EVENT_TIMELINE,
        "All",
        10,
        events_link(None),
    ))
    .chain(types)
    .chain([plane])
    .collect()
}

/// The Events page, narrowed to `kind` when it names one.
pub(crate) fn events_link(kind: Option<&str>) -> Link {
    Link::Page {
        module: MODULE.to_string(),
        page: EVENTS.to_string(),
        params: kind
            .map(|k| (PARAM_TYPE.to_string(), k.to_string()))
            .into_iter()
            .collect(),
    }
}

/// A required field of an Access modal's form.
fn access_field(key: &str, label: &str, kind: FieldKind) -> Field {
    Field {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        required: true,
        help: None,
        default: None,
        readonly: false,
        mono: false,
        placeholder: None,
    }
}

/// An Access modal's form titled `title`: `fields` and a `submit` button.
fn access_form(fields: Vec<Field>, submit: &str, title: String) -> FormSpec {
    FormSpec {
        fields,
        hidden: BTreeMap::new(),
        submit_label: submit.to_string(),
        note: None,
        revision: None,
        title: Some(title),
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

/// The role picker over `roles`, each shown as [`role_label`] shows it.
fn role_field(roles: &[RoleInfo]) -> Field {
    access_field(
        FIELD_ROLE,
        "Role",
        FieldKind::Enum(roles.iter().map(|r| role_label(&r.name)).collect()),
    )
}

/// Add User on the repository `repo`: a user picked by name, and one of `roles`.
pub(crate) fn add_user_form(roles: &[RoleInfo], repo: &str) -> FormSpec {
    let user = Field {
        placeholder: Some("Search users by name".to_string()),
        ..access_field(FIELD_USER, "User", FieldKind::Ref(USER_KIND.to_string()))
    };
    access_form(vec![user, role_field(roles)], "Add", format!("Add a user to {repo}"))
}

/// Add Repository for the user `user`: a repository picked by name from lorehub's own table, and
/// one of `roles`.
pub(crate) fn add_repository_form(roles: &[RoleInfo], user: &str) -> FormSpec {
    let repository = Field {
        placeholder: Some("Search repositories by name".to_string()),
        ..access_field(FIELD_REPOSITORY, "Repository", FieldKind::Ref(KIND.to_string()))
    };
    access_form(
        vec![repository, role_field(roles)],
        "Add",
        format!("Give {user} access to a repository"),
    )
}

/// The "Can create repositories" switch of the user `user`, preset to `shown`, the global role
/// on lorehub the tab showed (none or [`REPO_CREATOR_ROLE`]), which the form carries so the write is
/// checked against it. Optional, as an unchecked box posts nothing.
pub(crate) fn can_create_form(shown: Option<&str>, user: &str) -> FormSpec {
    let on = shown == Some(REPO_CREATOR_ROLE);
    let switch = Field {
        required: false,
        default: Some(on.to_string()),
        help: Some(format!(
            "The global {REPO_CREATOR_ROLE} role on lorehub: the user may register repositories."
        )),
        ..access_field(FIELD_CAN_CREATE, CAN_CREATE, FieldKind::Bool)
    };
    let mut form = access_form(vec![switch], "Save", format!("Can {user} create repositories?"));
    form.hidden
        .insert(HIDDEN_SHOWN.to_string(), shown.unwrap_or_default().to_string());
    form
}

/// The tab's "Can create repositories" panel: yes for [`REPO_CREATOR_ROLE`], no for no global role,
/// and another global role, set on the Access control page, by its name.
pub(crate) fn can_create_body(global: Option<&str>) -> PanelBody {
    let value = match global {
        None => "no".to_string(),
        Some(REPO_CREATOR_ROLE) => "yes".to_string(),
        Some(other) => format!("{other}, set on the Access control page"),
    };
    PanelBody::new(Primitive::PropertyList(PropertyList {
        items: vec![(CAN_CREATE.to_string(), cell(CellKind::Text, value))],
        columns: 1,
        item: None,
        code: None,
    }))
}

/// Change role of the holder `name` on the repository `repo`: one of `roles`, `current` preselected
/// when it is one of them. A role not offered (`repo-creator`, which authz's own page can grant on a
/// repository, or one since deleted) is no default, since a default must be one of the choices.
pub(crate) fn change_role_form(roles: &[RoleInfo], current: &str, name: &str, repo: &str) -> FormSpec {
    let default = roles.iter().any(|r| r.name == current).then(|| role_label(current));
    let role = Field {
        default,
        ..role_field(roles)
    };
    access_form(vec![role], "Save", format!("Change the role of {name} on {repo}"))
}

/// Remove of the holder `name`, holding `role` on the repository `repo`.
pub(crate) fn remove_confirm(role: &str, name: &str, repo: &str) -> ConfirmSpec {
    ConfirmSpec {
        title: format!("Remove {name} from {repo}?"),
        body: format!(
            "{name} loses every action the {} role gives on {repo}.",
            role_label(role)
        ),
        tone: ConfirmTone::Danger,
        impact: Vec::new(),
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: "Remove".to_string(),
    }
}

/// The roles of `roles` an operator may give on a repository: the presets in [`PRESET_ROLES`]
/// order, then the others by name; never [`REPO_CREATOR_ROLE`], which acts only globally, nor
/// [`PUBLIC_ROLE`], which only the Visibility panel gives, to the anonymous client.
pub(crate) fn offered(roles: Vec<RoleInfo>) -> Vec<RoleInfo> {
    let rank = |name: &str| {
        PRESET_ROLES
            .iter()
            .position(|(preset, _)| *preset == name)
            .unwrap_or(PRESET_ROLES.len())
    };
    let mut roles: Vec<RoleInfo> = roles
        .into_iter()
        .filter(|r| r.name != REPO_CREATOR_ROLE && r.name != PUBLIC_ROLE)
        .collect();
    roles.sort_by(|a, b| (rank(&a.name), &a.name).cmp(&(rank(&b.name), &b.name)));
    roles
}

/// A role as the admin shows it: authz's creator role as "Admin (creator)", any other with its
/// first letter capitalised. Role names are lowercase ASCII, so no two roles show alike.
pub(crate) fn role_label(name: &str) -> String {
    if name == CREATOR_ROLE {
        return "Admin (creator)".to_string();
    }
    let mut chars = name.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_ascii_uppercase().to_string() + chars.as_str()
    })
}

/// The role of `roles` the picker showed as `label`; `None` for any other text.
pub(crate) fn chosen_role(roles: &[RoleInfo], label: &str) -> Option<String> {
    roles
        .iter()
        .find(|r| role_label(&r.name) == label)
        .map(|r| r.name.clone())
}

pub(crate) fn create_form() -> FormSpec {
    let field = |key: &str, label: &str, kind: FieldKind, required: bool| Field {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        required,
        help: None,
        default: None,
        readonly: false,
        mono: false,
        placeholder: None,
    };
    FormSpec {
        fields: vec![
            Field {
                mono: true,
                ..field(FIELD_NAME, "Name", FieldKind::String, true)
            },
            field(FIELD_DESCRIPTION, "Description", FieldKind::Text, false),
            Field {
                default: Some(DEFAULT_BRANCH.to_string()),
                ..field(FIELD_DEFAULT_BRANCH, "Default branch", FieldKind::String, true)
            },
        ],
        hidden: BTreeMap::new(),
        submit_label: "Create".to_string(),
        note: None,
        revision: None,
        title: Some("New repository".to_string()),
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

fn cell(kind: CellKind, value: impl Into<String>) -> Cell {
    Cell {
        kind,
        value: value.into(),
        tone: None,
        link: None,
        bar: None,
        more: Vec::new(),
        row: false,
        label: None,
    }
}

fn column(key: &str, label: &str, kind: CellKind, align: Align) -> Column {
    Column {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        sortable: false,
        align,
        sorted: None,
        wrap: false,
    }
}

fn tile(label: &str, value: i64) -> KpiTile {
    KpiTile {
        label: label.to_string(),
        value: value.to_string(),
        unit: None,
        delta: None,
        series: Vec::new(),
        spark: Palette::Chart1,
        capacity: None,
        link: None,
    }
}

/// Repositories with this month's registrations, open locks with the stale ones and a link to
/// the Locks page, and pushes of the last 24 hours with their three-hour spark.
pub(crate) fn tiles_body(t: &Tiles) -> PanelBody {
    let locks_page = Link::Page {
        module: MODULE.to_string(),
        page: LOCKS.to_string(),
        params: BTreeMap::new(),
    };
    PanelBody::new(Primitive::KpiTiles(vec![
        KpiTile {
            delta: Some(Delta {
                value: format!("{} created", t.created_this_month),
                period: "this month".to_string(),
                tone: None,
            }),
            ..tile("Repositories", t.repositories)
        },
        KpiTile {
            delta: Some(Delta {
                value: format!("{} stale (> 14 d)", t.stale_locks),
                period: String::new(),
                tone: (t.stale_locks > 0).then_some(Tone::Warn),
            }),
            link: Some(locks_page),
            ..tile("Open locks", t.locks)
        },
        KpiTile {
            series: t.spark.iter().map(|n| *n as f64).collect(),
            ..tile("Pushes (24 h)", t.pushes)
        },
    ]))
}

/// `"<last push µs or ->.<id hex>.<name>"` of the last row shown; the name goes last, since it
/// may hold dots.
pub(crate) fn cursor_of(row: &RepoRow) -> String {
    let last = row.last_push_us.map_or_else(|| "-".to_string(), |us| us.to_string());
    format!("{last}.{}.{}", to_hex(&row.id), row.name)
}

/// A hand-edited cursor is `Invalid` here, never a database error from the page query. A name
/// with a control character is refused, as `register` refuses it.
pub(crate) fn parse_cursor(raw: &str) -> Result<After, Error> {
    let invalid = || Error::invalid(format!("{MODULE}: the page cursor is malformed"));
    let (last, rest) = raw.split_once('.').ok_or_else(invalid)?;
    let (id, name) = rest.split_once('.').ok_or_else(invalid)?;
    let last_push_us = match last {
        "-" => None,
        digits if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => {
            Some(digits.parse().map_err(|_| invalid())?)
        }
        _ => return Err(invalid()),
    };
    let id = from_hex(id).ok_or_else(invalid)?;
    if name.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(After {
        last_push_us,
        name: name.to_string(),
        id,
    })
}

/// A repository's visibility from the anonymous client's role `held` on it: Public for
/// [`PUBLIC_ROLE`], Private for none, and another role, set on the Access control page, by name.
fn visibility_cell(held: Option<&str>) -> Cell {
    match held {
        None => cell(CellKind::Badge, PRIVATE),
        Some(PUBLIC_ROLE) => Cell {
            tone: Some(Tone::Info),
            ..cell(CellKind::Badge, PUBLIC)
        },
        Some(other) => Cell {
            tone: Some(Tone::Warn),
            ..cell(CellKind::Badge, format!("{PUBLIC} ({})", role_label(other)))
        },
    }
}

/// The Visibility panel with no action: its `state`, and `text` in a `tone` banner.
pub(crate) fn visibility_note(state: &str, tone: Tone, text: &str) -> PanelBody {
    let list = PropertyList {
        items: vec![(VISIBILITY.to_string(), cell(CellKind::Muted, state))],
        columns: 1,
        item: None,
        code: None,
    };
    PanelBody {
        banner: Some(Banner {
            tone,
            text: text.to_string(),
        }),
        ..PanelBody::new(Primitive::PropertyList(list))
    }
}

/// The Visibility panel of a repository on which the anonymous client holds `held`: one row with
/// the visibility and the action that changes it, Make public for none, Make private for
/// [`PUBLIC_ROLE`]; another role offers neither and the banner sends the operator to the Access
/// control page. `refused`, from [`public_refusal`], withholds Make public and shows in a warning
/// banner; Make private stays.
pub(crate) fn visibility_body(held: Option<&str>, refused: Option<&str>) -> PanelBody {
    let warn = |text: &str| {
        Some(Banner {
            tone: Tone::Warn,
            text: text.to_string(),
        })
    };
    let (actions, meta, banner) = match held {
        None => match refused {
            Some(text) => (Vec::new(), Some("private"), warn(text)),
            None => (vec![VISIBILITY_PUBLIC.to_string()], Some("private"), None),
        },
        Some(PUBLIC_ROLE) => (
            vec![VISIBILITY_PRIVATE.to_string()],
            Some("public"),
            refused.and_then(warn),
        ),
        Some(other) => {
            let text = format!(
                "Managed on the Access control page: the anonymous client holds role {other} on this repository. \
                 Change it there."
            );
            (Vec::new(), None, Some(Banner { tone: Tone::Info, text }))
        }
    };
    let table = DataTable {
        columns: vec![column("visibility", VISIBILITY, CellKind::Badge, Align::Left)],
        rows: vec![Row {
            entity: None,
            cells: vec![visibility_cell(held)],
            highlight: false,
            item: None,
            actions,
        }],
        page: PageInfo {
            next_cursor: None,
            size: 1,
            total: None,
        },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: None,
    };
    PanelBody {
        meta: meta.map(str::to_string),
        banner,
        foot: Some(VISIBILITY_HELP.to_string()),
        ..PanelBody::new(Primitive::DataTable(table))
    }
}

/// Every holder of a role on `resource`, read across authz's pages.
pub(crate) async fn holders_on(query: &dyn AuthzQuery, resource: &str) -> Result<Vec<authzapi::Holder>, Error> {
    let mut holders = Vec::new();
    let mut cursor = None;
    loop {
        let page = query
            .holders(AUTHZ_KIND.into(), resource.to_string(), cursor, MAX_PAGE_LIMIT)
            .await?;
        holders.extend(page.holders);
        match page.next {
            Some(next) => cursor = Some(next),
            None => return Ok(holders),
        }
    }
}

/// `anonymous`'s own role on `resource` (never a global one), read across the pages of its
/// holders.
pub(crate) async fn anonymous_role_on(
    query: &dyn AuthzQuery,
    resource: &str,
    anonymous: &Principal,
) -> Result<Option<String>, Error> {
    let mut cursor = None;
    loop {
        let page = query
            .holders(AUTHZ_KIND.into(), resource.to_string(), cursor, MAX_PAGE_LIMIT)
            .await?;
        if let Some(holder) = page
            .holders
            .into_iter()
            .find(|h| !h.global && h.principal == *anonymous)
        {
            return Ok(Some(holder.role));
        }
        match page.next {
            Some(next) => cursor = Some(next),
            None => return Ok(None),
        }
    }
}

/// Why Make public is refused.
pub(crate) enum PublicRefusal {
    /// [`PUBLIC_ROLE`] is absent.
    Missing,
    /// [`PUBLIC_ROLE`] holds these actions beyond [`PUBLIC_ACTIONS`].
    TooBroad(Vec<String>),
}

impl PublicRefusal {
    /// The operator's text: [`PUBLIC_ROLE_MISSING`], or the actions beyond [`PUBLIC_ACTIONS`] by name.
    pub(crate) fn text(&self) -> String {
        match self {
            Self::Missing => PUBLIC_ROLE_MISSING.to_string(),
            Self::TooBroad(extra) => format!(
                "Make public is refused: lorehub's {PUBLIC_ROLE} role also holds {}, and anonymous visitors may only \
                 read and presign. Remove those actions from the role on the Access control page.",
                extra.join(", ")
            ),
        }
    }

    /// Invalid with [`text`](Self::text), for the Visibility panel.
    pub(crate) fn operator_error(self) -> Error {
        Error::invalid(self.text())
    }

    /// Invalid with the contract's reason, for the user op: [`PUBLIC_ROLE_MISSING`] or
    /// [`PUBLIC_ROLE_TOO_BROAD`]; the actions beyond [`PUBLIC_ACTIONS`] go to the log.
    pub(crate) fn user_error(self) -> Error {
        match self {
            Self::Missing => Error::invalid(PUBLIC_ROLE_MISSING),
            Self::TooBroad(extra) => {
                let extra = extra.join(", ");
                tracing::warn!(extra = %extra, "lorehub: make public refused, {PUBLIC_ROLE} holds more than read and presign");
                Error::invalid(PUBLIC_ROLE_TOO_BROAD)
            }
        }
    }
}

/// Why Make public is refused, from lorehub's `roles` as authz lists them: `None` while
/// [`PUBLIC_ROLE`] is present and holds no action beyond [`PUBLIC_ACTIONS`].
pub(crate) fn public_refusal(roles: &[RoleInfo]) -> Option<PublicRefusal> {
    let Some(role) = roles.iter().find(|r| r.name == PUBLIC_ROLE) else {
        return Some(PublicRefusal::Missing);
    };
    let extra: Vec<String> = role
        .actions
        .iter()
        .filter(|a| !PUBLIC_ACTIONS.contains(&a.as_str()))
        .cloned()
        .collect();
    if extra.is_empty() {
        return None;
    }
    Some(PublicRefusal::TooBroad(extra))
}

/// Make public or Make private (`action`) of the repository `repo`.
pub(crate) fn visibility_confirm(action: &str, repo: &str) -> ConfirmSpec {
    let (title, body, label) = if action == VISIBILITY_PUBLIC {
        (
            format!("Make {repo} public?"),
            format!("Anyone can browse {repo} in the portal without signing in. Cloning still needs access."),
            "Make public",
        )
    } else {
        (
            format!("Make {repo} private?"),
            format!("Only users granted access can browse {repo}; anonymous visitors no longer can."),
            "Make private",
        )
    };
    ConfirmSpec {
        title,
        body,
        tone: ConfirmTone::Warn,
        impact: Vec::new(),
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: label.to_string(),
    }
}

/// A Repositories row; `anonymous` is the anonymous client's role by resource.
fn repo_row(row: &RepoRow, anonymous: &BTreeMap<String, String>) -> Row {
    let last_push = match row.last_push_ago_s {
        Some(secs) => Cell {
            row: true,
            more: row.pusher.iter().map(|p| principal(CellKind::User, p)).collect(),
            ..cell(CellKind::Dim, ago(secs))
        },
        None => cell(CellKind::Muted, NONE),
    };
    let tab = Link::EntityTab {
        entity: repo_ref(&row.id),
        tab: TAB_LOCKS.to_string(),
        params: BTreeMap::new(),
    };
    let count = Cell {
        link: Some(tab),
        ..cell(CellKind::Number, row.locks.to_string())
    };
    let locks = if row.stale_locks > 0 {
        Cell {
            tone: Some(Tone::Warn),
            row: true,
            more: vec![count],
            ..cell(CellKind::Badge, format!("{} stale", row.stale_locks))
        }
    } else {
        count
    };
    Row {
        entity: Some(repo_ref(&row.id)),
        cells: vec![
            Cell {
                link: Some(Link::Entity(repo_ref(&row.id))),
                ..cell(CellKind::Text, row.name.clone())
            },
            visibility_cell(anonymous.get(&to_hex(&row.id)).map(String::as_str)),
            cell(CellKind::Muted, NONE),
            last_push,
            cell(CellKind::Number, row.branches.to_string()),
            cell(CellKind::Muted, NONE),
            locks,
        ],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

/// The Repositories table from up to `PAGE_SIZE + 1` rows: the surplus row only decides that a
/// next page exists, and the cursor is then the last drawn row. `total` is `None` when narrowed.
/// `anonymous` is the anonymous client's role by resource, every page of its grants, empty when
/// it is not configured.
pub(crate) fn repos_body(
    mut rows: Vec<RepoRow>,
    total: Option<i64>,
    anonymous: &BTreeMap<String, String>,
) -> PanelBody {
    let next_cursor = if rows.len() > PAGE_SIZE {
        rows.truncate(PAGE_SIZE);
        rows.last().map(cursor_of)
    } else {
        None
    };
    let table = DataTable {
        columns: vec![
            column("name", "Repository", CellKind::Text, Align::Left),
            column("visibility", VISIBILITY, CellKind::Badge, Align::Left),
            column("default_branch", "Default branch", CellKind::Muted, Align::Left),
            Column {
                sorted: Some(SortDir::Desc),
                ..column("last_push", "Last push", CellKind::Dim, Align::Left)
            },
            column("branches", "Branches", CellKind::Number, Align::Right),
            column("protected", "Protected", CellKind::Muted, Align::Right),
            column("locks", "Locks", CellKind::Number, Align::Right),
        ],
        rows: rows.iter().map(|row| repo_row(row, anonymous)).collect(),
        page: PageInfo {
            next_cursor,
            size: PAGE_SIZE as u32,
            total: total.map(|t| t.max(0) as u64),
        },
        filters: vec![FilterDef {
            key: PARAM_LOCKS.to_string(),
            label: "Has locks".to_string(),
            kind: FilterKind::Select(vec![WITH_LOCKS.to_string(), WITHOUT_LOCKS.to_string()]),
        }],
        search_placeholder: Some("Repository name".to_string()),
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(Noun::new("repository", "repositories")),
    };
    PanelBody::new(Primitive::DataTable(table))
}

/// `bytes` of lowercase hex, two digits each; `None` for anything else.
fn hex_bytes(text: &str) -> Option<Vec<u8>> {
    let digits = text.as_bytes();
    if !digits.len().is_multiple_of(2) || !digits.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

/// `"<repository hex>.<branch hex>.<hash hex>"`, a lock's whole key.
pub(crate) fn lock_item(lock: &LockRow) -> String {
    format!(
        "{}.{}.{}",
        to_hex(&lock.repository),
        to_hex(&lock.branch),
        to_hex(&lock.hash)
    )
}

pub(crate) fn parse_lock_item(item: &str) -> Option<(RepositoryId, Vec<u8>, Vec<u8>)> {
    let mut parts = item.split('.');
    let (repository, branch, hash) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    Some((from_hex(repository)?, hex_bytes(branch)?, hex_bytes(hash)?))
}

/// `"<locked_at µs or ->.<lock item>"` of the last row shown.
pub(crate) fn lock_cursor_of(lock: &LockRow) -> String {
    let at = lock.locked_us.map_or_else(|| "-".to_string(), |us| us.to_string());
    format!("{at}.{}", lock_item(lock))
}

fn event_kind(raw: &str) -> Result<EventKind, Error> {
    match raw {
        "push" => Ok(EventKind::Push),
        "branch" => Ok(EventKind::Branch),
        "lock" => Ok(EventKind::Lock),
        "unlock" => Ok(EventKind::Unlock),
        other => Err(Error::invalid(format!("{MODULE}: no event type {other:?}"))),
    }
}

/// `"<at µs>.<id>"` of the oldest entry shown.
pub(crate) fn event_cursor_of(row: &EventRow) -> String {
    format!("{}.{}", row.at_us, row.id)
}

/// The largest `at` an older-events cursor may carry: 9999-12-31T23:59:59.999999Z in microseconds
/// since the epoch, so the timeline query's timestamp never leaves PostgreSQL's range.
pub(crate) const MAX_EVENT_CURSOR_MICROS: i64 = 253_402_300_799_999_999;

/// A hand-edited cursor is `Invalid` here, never a database error from the timeline query.
pub(crate) fn parse_event_cursor(raw: &str) -> Result<EventBefore, Error> {
    let invalid = || Error::invalid(format!("{MODULE}: the older-events cursor is malformed"));
    let number = |s: &str| {
        let digits = !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| s.parse::<i64>().ok()).flatten().ok_or_else(invalid)
    };
    let (at, id) = raw.split_once('.').ok_or_else(invalid)?;
    let at_us = number(at)?;
    if at_us > MAX_EVENT_CURSOR_MICROS {
        return Err(invalid());
    }
    Ok(EventBefore { at_us, id: number(id)? })
}

/// A timeline from up to `EVENT_PAGE_SIZE + 1` rows, newest first; the extra row only says an
/// older page exists. `filtered`: a type filter narrowed it, so no row is "No events match".
/// `page`: the Events page's, with its meta and count.
pub(crate) fn events_body(mut rows: Vec<EventRow>, filtered: bool, page: bool) -> PanelBody {
    if rows.is_empty() && filtered {
        return PanelBody::new(Primitive::Empty {
            title: NO_EVENTS_MATCH.to_string(),
            detail: "Clear a filter to see more.".to_string(),
        });
    }
    let older = rows.len() > EVENT_PAGE_SIZE;
    rows.truncate(EVENT_PAGE_SIZE);
    let timeline = Timeline {
        entries: rows.iter().map(event_entry).collect(),
        cursor_before: if older { rows.last().map(event_cursor_of) } else { None },
        live: false,
        days: true,
        date_only: false,
    };
    let mut body = PanelBody::new(Primitive::Timeline(timeline));
    if page {
        let shown = rows.len() as u64;
        body.meta = Some(EVENT_META.to_string());
        body.foot = (shown > 0).then(|| format!("Showing {shown} {}", Noun::new("event", "events").of(shown)));
    }
    body
}

/// The branch's name, else the first 7 hex digits of its id; none for an event on no branch.
fn event_branch_cell(row: &EventRow) -> Option<Cell> {
    match (&row.branch_name, &row.branch) {
        (Some(name), _) => Some(cell(CellKind::Label, name.clone())),
        (None, Some(branch)) => Some(cell(CellKind::Mono, short_hex(&to_hex(branch)))),
        (None, None) => None,
    }
}

fn short_hex(hex: &str) -> String {
    hex.get(..7).unwrap_or(hex).to_string()
}

/// One timeline entry: who did what to which file or branch, its repository and a detail line.
/// A released lock names no actor: the row's actor is the lock's owner, whoever released it.
pub(crate) fn event_entry(row: &EventRow) -> TimelineEntry {
    let short = |hex: &Option<String>| hex.as_deref().map(short_hex);
    let mut entry = TimelineEntry {
        at: row.at.clone(),
        actor: row.actor.as_deref().map(|a| principal(CellKind::User, a)),
        title: None,
        verb: String::new(),
        target: Some(repo_ref(&row.repository)),
        summary: String::new(),
        badges: event_branch_cell(row).into_iter().collect(),
        detail: None,
        icon: String::new(),
        tone: None,
    };
    let topic = row.topic.as_str();
    if topic == BRANCH_PUSHED.topic() {
        entry.verb = "pushed".to_string();
        entry.icon = "up".to_string();
        entry.tone = Some(Tone::Accent);
        if let (Some(from), Some(to)) = (short(&row.previous_head), short(&row.head)) {
            entry.detail = Some(format!("{from} → {to}"));
        }
    } else if topic == BRANCH_CREATED.topic() {
        entry.verb = "created branch".to_string();
        entry.icon = "branch".to_string();
        entry.tone = Some(Tone::Info);
        entry.detail = short(&row.head).map(|head| format!("at {head}"));
    } else if topic == BRANCH_DELETED.topic() {
        entry.verb = "deleted branch".to_string();
        entry.icon = "branch".to_string();
        entry.tone = Some(Tone::Err);
        entry.detail = short(&row.last_head).map(|head| format!("head {head}"));
    } else if topic == LOCK_CHANGED.topic() && row.locked == Some(true) {
        entry.verb = "locked".to_string();
        entry.icon = "lock".to_string();
        entry.tone = Some(Tone::Warn);
        entry.summary = row.path.clone().unwrap_or_default();
    } else if topic == LOCK_CHANGED.topic() {
        entry.actor = None;
        entry.verb = "released".to_string();
        entry.icon = "unlock".to_string();
        let path = row.path.clone().unwrap_or_default();
        match row.owner.as_deref().or(row.actor.as_deref()) {
            Some(owner) => {
                entry.summary = format!("{path} held by");
                entry.badges.insert(0, principal(CellKind::User, owner));
            }
            None => entry.summary = path,
        }
    } else {
        entry.verb = row.change.clone().unwrap_or_else(|| topic.to_string());
        entry.icon = "repo".to_string();
    }
    entry
}

/// The last 24 hours' counts. Pushes are counted, not sized: no summary carries a size.
pub(crate) fn counts_body(c: &EventCounts) -> PanelBody {
    let pair = |a: i64, b: i64| cell(CellKind::Text, format!("{a} / {b}"));
    PanelBody::new(Primitive::PropertyList(PropertyList {
        items: vec![
            ("Pushes".to_string(), cell(CellKind::Number, c.pushes.to_string())),
            ("Branches created / deleted".to_string(), pair(c.created, c.deleted)),
            ("Locks taken / released".to_string(), pair(c.taken, c.released)),
        ],
        columns: 1,
        item: None,
        code: None,
    }))
}

/// One health check: loreserver's status code or why there was none, and how long it took.
#[derive(Clone, Debug)]
pub(crate) struct Probe {
    pub(crate) answer: Result<u16, String>,
    pub(crate) took: Duration,
}

impl Probe {
    pub(crate) async fn of(target: &HealthTarget) -> Probe {
        let started = Instant::now();
        let answer = health(target).await.map_err(|e| format!("{e:#}"));
        Probe {
            answer,
            took: started.elapsed(),
        }
    }

    /// An error ends the check before its deadline; only the deadline itself takes this long.
    fn timed_out(&self) -> bool {
        self.answer.is_err() && self.took >= HEALTH_DEADLINE
    }

    fn result(&self) -> Cell {
        let fail = |why: Option<String>| Cell {
            tone: Some(Tone::Err),
            more: why.into_iter().map(|why| cell(CellKind::Dim, why)).collect(),
            ..cell(CellKind::Badge, "fail")
        };
        match &self.answer {
            Ok(200) => Cell {
                tone: Some(Tone::Ok),
                ..cell(CellKind::Badge, "ok")
            },
            Ok(code) => fail(Some(format!("HTTP {code}"))),
            Err(_) if self.timed_out() => fail(None),
            Err(e) => fail(Some(e.clone())),
        }
    }

    fn latency(&self) -> String {
        if self.timed_out() {
            "timeout".to_string()
        } else {
            format!("{} ms", self.took.as_millis())
        }
    }
}

fn authority(url: &Uri) -> String {
    url.authority().map_or_else(|| url.to_string(), |a| a.to_string())
}

fn or_none(value: &str) -> &str {
    if value.is_empty() {
        NONE
    } else {
        value
    }
}

/// loreserver's version, host, the configured endpoints, the last health check and what else
/// ServerInfo tells; `settings` are never shown.
pub(crate) fn status_body(
    info: &ServerInfoResponse,
    grpc: &str,
    http: Option<&str>,
    probe: Option<&Probe>,
) -> PanelBody {
    let host = info.host.clone().unwrap_or_default();
    let version = if info.version.is_empty() {
        NONE.to_string()
    } else {
        format!("loreserver {}", info.version)
    };
    let endpoints = Cell {
        more: http
            .map(|http| cell(CellKind::Label, format!("HTTP {http}")))
            .into_iter()
            .collect(),
        row: true,
        ..cell(CellKind::Label, format!("gRPC {grpc}"))
    };
    let checked = match probe {
        Some(probe) => {
            let mut checked = probe.result();
            checked.more.extend([
                cell(CellKind::Mono, format!("GET {HEALTH_PATH}")),
                cell(CellKind::Dim, format!("just now · {}", probe.latency())),
            ]);
            Cell { row: true, ..checked }
        }
        None => cell(CellKind::Dim, "LORE_HTTP_URL is not set"),
    };
    let features = match info.features.split_first() {
        Some((first, rest)) => Cell {
            more: rest.iter().map(|f| cell(CellKind::Label, f.clone())).collect(),
            row: true,
            ..cell(CellKind::Label, first.clone())
        },
        None => cell(CellKind::Dim, NONE),
    };
    let platform: Vec<&str> = [&host.arch, &host.cpu, &host.ram, &host.environment]
        .into_iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    let mut body = PanelBody::new(Primitive::PropertyList(PropertyList {
        items: vec![
            ("Version".to_string(), cell(CellKind::Mono, version)),
            ("Host".to_string(), cell(CellKind::Mono, or_none(&host.hostname))),
            ("Endpoints".to_string(), endpoints),
            ("Last health check".to_string(), checked),
            ("Features".to_string(), features),
            (
                "Platform".to_string(),
                cell(CellKind::Text, or_none(&platform.join(" · "))),
            ),
        ],
        columns: 1,
        item: None,
        code: None,
    }));
    body.meta = Some(or_none(&host.hostname).to_string());
    body
}

/// One row: this render's health check.
pub(crate) fn health_body(http: &str, probe: &Probe) -> PanelBody {
    let table = DataTable {
        columns: vec![
            column("time", "Time", CellKind::Dim, Align::Left),
            column("probe", "Probe", CellKind::Mono, Align::Left),
            column("result", "Result", CellKind::Badge, Align::Left),
            column("latency", "Latency", CellKind::Number, Align::Right),
        ],
        rows: vec![Row {
            entity: None,
            cells: vec![
                cell(CellKind::Dim, "just now"),
                cell(CellKind::Mono, format!("GET {HEALTH_PATH}")),
                probe.result(),
                cell(CellKind::Number, probe.latency()),
            ],
            highlight: false,
            item: None,
            actions: Vec::new(),
        }],
        page: PageInfo {
            next_cursor: None,
            size: 1,
            total: Some(1),
        },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(Noun::new("probe", "probes")),
    };
    let mut body = PanelBody::new(Primitive::DataTable(table));
    body.meta = Some(format!("HTTP {http} · on page load"));
    body
}

/// One repository's stream as the Notification streams panel draws it.
#[derive(Clone, Debug)]
pub(crate) struct StreamRow {
    pub(crate) name: String,
    pub(crate) open: bool,
    pub(crate) opens: usize,
    pub(crate) last_error: Option<String>,
    pub(crate) hints: usize,
}

/// Open is Running, closed after an open is Degraded (reopening), never opened is Down.
fn stream_item(row: &StreamRow) -> ServiceItem {
    let state = match (row.open, row.opens) {
        (true, _) => ServiceState::Running,
        (false, 0) => ServiceState::Down,
        (false, _) => ServiceState::Degraded,
    };
    let mut note = Vec::new();
    if row.opens > 1 {
        note.push(format!("reopened {}× since this replica took the lead", row.opens - 1));
    }
    match &row.last_error {
        Some(e) => note.push(format!("last error: {e}")),
        None if state == ServiceState::Down => note.push("waiting for its first open".to_string()),
        None => {}
    }
    let hints = row.hints as u64;
    ServiceItem {
        name: row.name.clone(),
        state,
        version: None,
        value: Some(format!("{hints} {}", Noun::new("event", "events").of(hints))),
        uptime: None,
        note: (!note.is_empty()).then(|| note.join("; ")),
        history: Vec::new(),
    }
}

pub(crate) fn streams_body(mut rows: Vec<StreamRow>) -> PanelBody {
    let mut body = if rows.is_empty() {
        PanelBody::new(Primitive::Empty {
            title: NO_STREAMS.to_string(),
            detail: "Streams open for registered, granted repositories.".to_string(),
        })
    } else {
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        PanelBody::new(Primitive::ServiceStatus(ServiceStatus {
            items: rows.iter().map(stream_item).collect(),
            columns: 1,
            value_label: Some("events".to_string()),
        }))
    };
    body.meta = Some(STREAMS_META.to_string());
    body.foot = Some(STREAMS_FOOT.to_string());
    body
}

/// A hand-edited cursor is `Invalid` here, never a database error from the page query.
pub(crate) fn parse_lock_cursor(raw: &str) -> Result<LockAfter, Error> {
    let invalid = || Error::invalid(format!("{MODULE}: the page cursor is malformed"));
    let (at, item) = raw.split_once('.').ok_or_else(invalid)?;
    let locked_us = match at {
        "-" => None,
        digits if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => {
            Some(digits.parse().map_err(|_| invalid())?)
        }
        _ => return Err(invalid()),
    };
    let (repository, branch, hash) = parse_lock_item(item).ok_or_else(invalid)?;
    Ok(LockAfter {
        locked_us,
        repository,
        branch,
        hash,
    })
}

/// The file's name, then its directory dimmed when it has one.
fn file_cell(path: &str) -> Cell {
    match path.rsplit_once('/') {
        Some((dir, name)) => Cell {
            more: vec![cell(CellKind::MonoMuted, dir)],
            ..cell(CellKind::Mono, name)
        },
        None => cell(CellKind::Mono, path),
    }
}

/// How long the lock is held: a warning badge once stale, a dash with no `locked_at`.
fn held_cell(lock: &LockRow) -> Cell {
    match lock.held_s {
        Some(secs) if lock.stale => Cell {
            tone: Some(Tone::Warn),
            ..cell(CellKind::Badge, ago(secs))
        },
        Some(secs) => cell(CellKind::Dim, ago(secs)),
        None => cell(CellKind::Muted, NONE),
    }
}

fn branch_cell(lock: &LockRow) -> Cell {
    match &lock.branch_name {
        Some(name) => cell(CellKind::Label, name.clone()),
        None => cell(CellKind::Muted, NONE),
    }
}

/// A Locks row; the Repository column only on the page (`page`). The row has no entity, so it
/// is no repository link and its action binds the tab's repository, or none on the page.
fn lock_table_row(lock: &LockRow, page: bool) -> Row {
    let mut cells = vec![file_cell(&lock.path)];
    if page {
        let link = Link::Entity(repo_ref(&lock.repository));
        cells.push(Cell {
            link: Some(link),
            ..cell(CellKind::Text, lock.repo_name.clone())
        });
    }
    cells.extend([
        principal(CellKind::User, &lock.owner),
        branch_cell(lock),
        held_cell(lock),
    ]);
    Row {
        entity: None,
        cells,
        highlight: false,
        item: Some(lock_item(lock)),
        actions: vec![if page { FORCE_UNLOCK } else { REPO_FORCE_UNLOCK }.to_string()],
    }
}

/// A Locks table from up to `PAGE_SIZE + 1` rows, as `repos_body`; `total` counts the rows its
/// filters keep. `repos` are the page's repository filter options; `None` draws the tab's table.
pub(crate) fn locks_body(mut rows: Vec<LockRow>, total: i64, repos: Option<Vec<String>>) -> PanelBody {
    let page = repos.is_some();
    let next_cursor = if rows.len() > PAGE_SIZE {
        rows.truncate(PAGE_SIZE);
        rows.last().map(lock_cursor_of)
    } else {
        None
    };
    let mut columns = vec![column("file", "File", CellKind::Mono, Align::Left)];
    if page {
        columns.push(column("repository", "Repository", CellKind::Text, Align::Left));
    }
    columns.extend([
        column("owner", "Owner", CellKind::User, Align::Left),
        column("branch", "Branch", CellKind::Label, Align::Left),
        Column {
            sorted: Some(SortDir::Desc),
            ..column("held", "Held", CellKind::Dim, Align::Left)
        },
    ]);
    let mut filters = Vec::new();
    if let Some(repos) = repos {
        filters.push(FilterDef {
            key: PARAM_REPO.to_string(),
            label: "Repository".to_string(),
            kind: FilterKind::Select(repos),
        });
    }
    filters.push(FilterDef {
        key: PARAM_STALE.to_string(),
        label: "Held".to_string(),
        kind: FilterKind::Select(vec![OLDER_THAN_14_D.to_string()]),
    });
    let table = DataTable {
        columns,
        rows: rows.iter().map(|lock| lock_table_row(lock, page)).collect(),
        page: PageInfo {
            next_cursor,
            size: PAGE_SIZE as u32,
            total: Some(total.max(0) as u64),
        },
        filters,
        search_placeholder: Some("Path contains…".to_string()),
        selectable: true,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(Noun::new("lock", "locks")),
    };
    PanelBody::new(Primitive::DataTable(table))
}

/// One holder of the Access tab: its role on the repository and the lorehub actions that role gives
/// there.
#[derive(Clone, Debug)]
pub(crate) struct AccessRow {
    pub(crate) principal: Principal,
    pub(crate) role: String,
    pub(crate) actions: Vec<String>,
}

/// A principal's place in authz's holder order: its stored kind text, then its id, bytewise.
fn access_key(p: &Principal) -> (String, String) {
    let kind = match p.kind {
        PrincipalKind::User => "user",
        PrincipalKind::Client => "client",
    };
    (kind.to_string(), p.id.clone())
}

/// `"<kind>:<id>"` of the last principal shown; the id goes last, since a client id may hold colons.
pub(crate) fn access_cursor_of(p: &Principal) -> String {
    let (kind, id) = access_key(p);
    format!("{kind}:{id}")
}

pub(crate) fn parse_access_cursor(raw: &str) -> Result<(String, String), Error> {
    match raw.split_once(':') {
        Some((kind @ ("user" | "client"), id)) if !id.is_empty() => Ok((kind.to_string(), id.to_string())),
        _ => Err(Error::invalid(format!("{MODULE}: malformed cursor {raw:?}"))),
    }
}

/// A row's item, `"<role> <kind>:<id>"`: a role name holds no space. Within
/// `controlplane::MAX_ITEM_BYTES`, as a role name and a client id are each at most 64 bytes.
pub(crate) fn access_item(role: &str, p: &Principal) -> String {
    format!("{role} {}", access_cursor_of(p))
}

/// The role and the holder an [`access_item`] names; Invalid for anything else.
pub(crate) fn parse_access_item(item: Option<&str>) -> Result<(String, Principal), Error> {
    let refused = || Error::invalid(format!("{MODULE}: needs the access row it acts on"));
    let (role, who) = item.and_then(|item| item.split_once(' ')).ok_or_else(refused)?;
    if role.is_empty() {
        return Err(refused());
    }
    let (kind, id) = parse_access_cursor(who).map_err(|_| refused())?;
    let kind = if kind == "user" {
        PrincipalKind::User
    } else {
        PrincipalKind::Client
    };
    Ok((role.to_string(), Principal { kind, id }))
}

/// One grant of the user's Repositories tab: the resource, the role there, and the repository's
/// name when a granted row names the resource.
#[derive(Clone, Debug)]
pub(crate) struct UserRepoRow {
    pub(crate) resource: String,
    pub(crate) role: String,
    pub(crate) name: Option<String>,
}

/// A hand-edited cursor only moves the page; an empty one names no resource and is Invalid.
pub(crate) fn parse_user_repo_cursor(raw: &str) -> Result<String, Error> {
    if raw.is_empty() {
        return Err(Error::invalid(format!("{MODULE}: malformed cursor {raw:?}")));
    }
    Ok(raw.to_string())
}

/// A grant row's item, `"<role> <resource>"`: a role name holds no space. Within
/// `controlplane::MAX_ITEM_BYTES`: a role name is at most `authzapi::MAX_NAME_BYTES` (64) and a
/// resource at most `authzapi::MAX_RESOURCE_BYTES` (256), so an item is at most 321 bytes.
pub(crate) fn user_repo_item(role: &str, resource: &str) -> String {
    format!("{role} {resource}")
}

/// The role and the resource a [`user_repo_item`] names; Invalid for anything else.
pub(crate) fn parse_user_repo_item(item: Option<&str>) -> Result<(String, String), Error> {
    let refused = || Error::invalid(format!("{MODULE}: needs the repository row it acts on"));
    match item.and_then(|item| item.split_once(' ')) {
        Some((role, resource)) if !role.is_empty() && !resource.is_empty() => {
            Ok((role.to_string(), resource.to_string()))
        }
        _ => Err(refused()),
    }
}

fn user_repo_row(row: &UserRepoRow) -> Row {
    let id = from_hex(&row.resource);
    let (entity, repository) = match (&row.name, id) {
        (Some(name), Some(id)) => (
            Some(repo_ref(&id)),
            Cell {
                link: Some(Link::Entity(repo_ref(&id))),
                ..cell(CellKind::Text, name.clone())
            },
        ),
        _ => (
            None,
            Cell {
                row: true,
                more: vec![cell(CellKind::Mono, short_hex(&row.resource))],
                ..cell(CellKind::Muted, UNKNOWN_REPOSITORY)
            },
        ),
    };
    Row {
        entity,
        cells: vec![repository, cell(CellKind::Label, role_label(&row.role))],
        highlight: false,
        item: Some(user_repo_item(&row.role, &row.resource)),
        actions: vec![USER_REPO_CHANGE.to_string(), USER_REPO_REMOVE.to_string()],
    }
}

/// The user's Repositories table of `rows`, one page of the user's `total` grants.
pub(crate) fn user_repos_body(rows: Vec<UserRepoRow>, total: u64, next_cursor: Option<String>) -> PanelBody {
    let table = DataTable {
        columns: vec![
            column("repository", "Repository", CellKind::Text, Align::Left),
            column("role", "Role", CellKind::Label, Align::Left),
        ],
        rows: rows.iter().map(user_repo_row).collect(),
        page: PageInfo {
            next_cursor,
            size: PAGE_SIZE as u32,
            total: Some(total),
        },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(Noun::new("repository", "repositories")),
    };
    PanelBody::new(Primitive::DataTable(table))
}

fn access_row(row: &AccessRow) -> Row {
    let role = cell(CellKind::Label, role_label(&row.role));
    let actions = match row.actions.split_first() {
        Some((first, rest)) => Cell {
            row: true,
            more: rest.iter().map(|action| cell(CellKind::Ref, action.clone())).collect(),
            ..cell(CellKind::Ref, first.clone())
        },
        None => Cell {
            tone: Some(Tone::Err),
            ..cell(CellKind::Text, NO_ACCESS)
        },
    };
    Row {
        entity: None,
        cells: vec![holder_cell(&row.principal), role, actions],
        highlight: false,
        item: Some(access_item(&row.role, &row.principal)),
        actions: vec![ACCESS_CHANGE.to_string(), ACCESS_REMOVE.to_string()],
    }
}

/// The Access table of `rows`, one page of the repository's `total` holders.
pub(crate) fn access_body(rows: Vec<AccessRow>, total: u64, next_cursor: Option<String>) -> PanelBody {
    let table = DataTable {
        columns: vec![
            column("user", "User", CellKind::User, Align::Left),
            column("role", "Role", CellKind::Label, Align::Left),
            Column {
                wrap: true,
                ..column("actions", "Actions", CellKind::Ref, Align::Left)
            },
        ],
        rows: rows.iter().map(access_row).collect(),
        page: PageInfo {
            next_cursor,
            size: PAGE_SIZE as u32,
            total: Some(total),
        },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(Noun::new("user", "users")),
    };
    PanelBody::new(Primitive::DataTable(table))
}

/// The force unlock modal of one lock.
pub(crate) fn unlock_spec(lock: &LockRow) -> ConfirmSpec {
    let held = match lock.held_s {
        Some(secs) if lock.stale => Cell {
            row: true,
            more: vec![Cell {
                tone: Some(Tone::Warn),
                ..cell(CellKind::Badge, "stale")
            }],
            ..cell(CellKind::Dim, ago(secs))
        },
        _ => held_cell(lock),
    };
    let impact = vec![
        ("Owner".to_string(), principal(CellKind::User, &lock.owner)),
        ("Branch".to_string(), branch_cell(lock)),
        ("Held for".to_string(), held),
    ];
    unlock_confirm(format!("{}: {}. {UNLOCK_NOTE}", lock.repo_name, lock.path), impact)
}

/// The force unlock modal of a selection: one row per lock still `held`, in selection order, and
/// the count of the selected locks already `released`.
pub(crate) fn bulk_unlock_spec(held: &[LockRow], released: usize) -> ConfirmSpec {
    let n = held.len();
    let impact = held
        .iter()
        .map(|lock| {
            let value = format!("{} · {}", lock.path, lock.held_s.map_or_else(|| NONE.to_string(), ago));
            let file = match lock.held_s {
                Some(_) if lock.stale => Cell {
                    row: true,
                    more: vec![Cell {
                        tone: Some(Tone::Warn),
                        ..cell(CellKind::Badge, "stale")
                    }],
                    ..cell(CellKind::Dim, value)
                },
                _ => cell(CellKind::Dim, value),
            };
            (lock.repo_name.clone(), file)
        })
        .collect();
    let mut body = format!("Releases the locks listed. {UNLOCK_NOTE}");
    if released > 0 {
        body.push_str(&format!(" {released} already released."));
    }
    ConfirmSpec {
        title: format!("Force unlock {n} {}?", if n == 1 { "lock" } else { "locks" }),
        confirm_label: format!("Force unlock {n}"),
        ..unlock_confirm(body, impact)
    }
}

fn unlock_confirm(body: String, impact: Vec<(String, Cell)>) -> ConfirmSpec {
    ConfirmSpec {
        title: "Force unlock this file?".to_string(),
        body,
        tone: ConfirmTone::Danger,
        impact,
        reason: ReasonReq::Optional,
        reason_hint: Some("e.g. owner offboarded, blocking release".to_string()),
        type_to_confirm: None,
        confirm_label: "Force unlock".to_string(),
    }
}

#[async_trait]
impl Provider for LorehubAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            REPOS_TILES => self.tiles().await,
            REPOS_LIST => self.list(&req).await,
            REPOS_COUNT => self.count().await,
            REPO_HEADER => {
                let (_, repo) = self.detail(req.entity.as_ref()).await?;
                Ok(PanelBody::new(Primitive::EntityHeader(EntityHeader {
                    title: repo.name.clone(),
                    crumb: Some(repo.name.clone()),
                    subtitle: String::new(),
                    status: None,
                    badges: Vec::new(),
                    avatar_seed: repo.name,
                })))
            }
            REPO_FACT_LAST_PUSH | REPO_FACT_CLONE | REPO_FACT_ID | REPO_FACT_REGISTERED | REPO_FACT_REGISTERED_BY => {
                self.fact(&req).await
            }
            REPO_BRANCHES => self.branches(&req).await,
            REPO_PROTECTION => self.protection(&req).await,
            REPO_BRANCHES_COUNT => self.branch_count(&req).await,
            REPO_LABEL => self.labels(&req).await,
            LOCKS_LIST => self.locks(&req, None).await,
            REPO_LOCKS => {
                let (id, _) = self.detail(req.entity.as_ref()).await?;
                self.locks(&req, Some(&id)).await
            }
            REPO_LOCKS_COUNT => self.lock_count(&req).await,
            REPO_ACCESS => self.access(&req).await,
            REPO_VISIBILITY => self.visibility(&req).await,
            USER_REPOS => self.user_repos(&req).await,
            USER_REPO_CREATOR => self.user_creator(&req).await,
            USER_REPOS_COUNT => self.user_repo_count(&req).await,
            EVENT_TIMELINE => self.events(&req, None).await,
            EVENT_COUNTS => self.event_counts().await,
            REPO_EVENTS => {
                let (id, _) = self.detail(req.entity.as_ref()).await?;
                self.events(&req, Some(&id)).await
            }
            SERVER_STATUS => self.server_status().await,
            SERVER_STREAMS => self.server_streams().await,
            SERVER_HEALTH => self.server_health().await,
            other
                if PAGES
                    .iter()
                    .any(|(_, _, _, _, _, _, contribution)| *contribution == other) =>
            {
                Ok(PanelBody::new(Primitive::Empty {
                    title: "Nothing to show".to_string(),
                    detail: "This panel has no data source yet.".to_string(),
                }))
            }
            other => Err(Error::not_found(format!("{MODULE} has no contribution {other:?}"))),
        }
    }

    async fn search(&self, req: SearchQuery) -> Result<Vec<SearchHit>, Error> {
        self.search_repositories(&req).await
    }

    /// Refuses an input value over the cap first. The Access, Visibility and user Repositories
    /// writes go to authz alone, so they run with no loreserver; every other lorehub write calls loreserver, so a
    /// provider with none answers it Unavailable before it looks at the action.
    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, Error> {
        if !controlplane::input_within_cap(&req.input) {
            return Err(Error::invalid(format!(
                "an input value is longer than {} bytes",
                controlplane::MAX_INPUT_VALUE_BYTES
            )));
        }
        if matches!(req.action.as_str(), ACCESS_ADD | ACCESS_CHANGE | ACCESS_REMOVE) {
            return self.write_access(&req).await;
        }
        if matches!(req.action.as_str(), USER_REPO_ADD | USER_REPO_CHANGE | USER_REPO_REMOVE) {
            return self.write_user_repos(&req).await;
        }
        if req.action == USER_REPO_CREATOR_SET {
            return self.write_can_create(&req).await;
        }
        if matches!(req.action.as_str(), VISIBILITY_PUBLIC | VISIBILITY_PRIVATE) {
            return self.write_visibility(&req).await;
        }
        self.lore()?;
        match req.action.as_str() {
            REPOS_CREATE => self.create(&req.input).await,
            REPO_PROTECTION_SAVE => self.protect(&req).await,
            FORCE_UNLOCK | REPO_FORCE_UNLOCK => self.force_unlock(&req).await,
            other => Err(Error::not_found(format!("{MODULE} has no action {other:?}"))),
        }
    }

    /// As `invoke`: the Access and user Repositories modals with or without loreserver, any other Unavailable with no
    /// loreserver before it looks at the action.
    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        if matches!(req.action.as_str(), ACCESS_ADD | ACCESS_CHANGE | ACCESS_REMOVE) {
            return self.prepare_access(&req).await;
        }
        if matches!(req.action.as_str(), USER_REPO_ADD | USER_REPO_CHANGE | USER_REPO_REMOVE) {
            return self.prepare_user_repos(&req).await;
        }
        if req.action == USER_REPO_CREATOR_SET {
            return self.prepare_can_create(&req).await;
        }
        if matches!(req.action.as_str(), VISIBILITY_PUBLIC | VISIBILITY_PRIVATE) {
            return self.prepare_visibility(&req).await;
        }
        self.lore()?;
        match req.action.as_str() {
            FORCE_UNLOCK | REPO_FORCE_UNLOCK => self.prepare_unlock(&req).await,
            other => Err(Error::not_found(format!("{MODULE} prepares no action {other:?}"))),
        }
    }
}
