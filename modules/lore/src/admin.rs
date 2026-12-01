//! The `lore` control-plane provider: the Lore section's Repositories, Locks, Events, Server
//! instance and Billing pages. Tables come from lore's own schema; every write goes to loreserver
//! (the provider writes no lore table) and its result comes back through the event bridge.
//!
//! Loreserver is reached over one lazily built client of the provider's own, on the bridge's
//! token cache: only the token is shared, the bridge's leader runs keep their own client. With
//! `LORE_GRPC_URL` unset there is no bridge and every loreserver-backed call answers Unavailable;
//! the table-backed panels still draw.
//! The health check goes to `LORE_HTTP_URL`, which needs no bridge.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use controlplane::{
    ago, ActionDecl, ActionPoint, Align, Cell, CellKind, Column, ContributionDecl, DataTable, Delta, Emphasis,
    Field, FieldKind, FilterDef, FilterKind, FormSpec, InvokeCall, InvokeOutcome, KpiTile, Layout, Link, Manifest,
    NavEntry, NavSection, Noun, PageDecl, PageInfo, Palette, PanelBody, PanelQuery, Point, Primitive, Provider,
    ReasonReq, Role, Row, SearchHit, SearchQuery, SortDir, Then, Tone, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::Error;
use sqlx::PgPool;
use tonic::Code;

use crate::admin_reads::{self, After, LockFilter, RepoQuery, RepoRow, Tiles};
use crate::bridge::{Bridge, HealthTarget};
use crate::client::{Answered, LoreClient, NewRepository};
use crate::service::{from_hex, to_hex};
use crate::token::is_setup_error;

const MODULE: &str = "lore";

/// The sidebar section the pages sit in, between Players and Economy as the mockup orders it.
pub(crate) const SECTION: &str = "lore";
const SECTION_ORDER: i32 = 20;

pub(crate) const REPOS: &str = "repos";
pub(crate) const LOCKS: &str = "locks";
pub(crate) const EVENTS: &str = "events";
pub(crate) const SERVER: &str = "server";
pub(crate) const BILLING: &str = "billing";

/// Each page as `(id, nav label, icon, nav order, title, subtitle, contribution)`, in nav order.
pub(crate) const PAGES: [(&str, &str, &str, i32, &str, &str, &str); 5] = [
    (REPOS, "Repositories", "repo", 10, "Repositories", "Hosted Lore", REPOS_LIST),
    (LOCKS, "Locks", "lock", 30, "Locks", "File locks held on every repository.", "locks.list"),
    (SERVER, "Server instance", "server", 40, "Server instance", "The loreserver this module talks to.", "server.status"),
    (EVENTS, "Events", "activity", 50, "Events", "Pushes, branches and locks as the bridge saw them.", "events.timeline"),
    (BILLING, "Billing & usage", "chart", 60, "Billing & usage", "Seats holding Lore access.", "billing.seats"),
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

/// Rows per table page.
pub(crate) const PAGE_SIZE: usize = 25;

/// What a value the table has none of shows.
const NONE: &str = "—";

/// The Unavailable answer of a loreserver-backed call when no bridge is configured.
pub(crate) const NO_LORESERVER: &str = "LORE_GRPC_URL is not set: lore has no loreserver to call";

pub(crate) struct LoreAdmin {
    /// Lore's schema, read by the table-backed panels.
    pool: PgPool,
    /// The configured bridge, shared with the leader's session for its config and token cache.
    bridge: Option<Arc<Bridge>>,
    /// Built on the first loreserver-backed call; the channel connects lazily.
    client: OnceLock<LoreClient>,
    /// `LORE_HTTP_URL`, the health check's target; `None` when unset.
    #[expect(dead_code, reason = "no admin page reads it yet; the first reader removes this")]
    health: Option<HealthTarget>,
}

impl LoreAdmin {
    pub(crate) fn new(pool: PgPool, bridge: Option<Arc<Bridge>>, health: Option<HealthTarget>) -> LoreAdmin {
        LoreAdmin { pool, bridge, client: OnceLock::new(), health }
    }

    /// The provider's loreserver client, built once over the bridge's token cache.
    fn lore(&self) -> Result<&LoreClient, Error> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        let bridge = self.bridge.as_ref().ok_or_else(|| Error::unavailable(NO_LORESERVER))?;
        let client = LoreClient::new(&bridge.config, bridge.tokens.clone())
            .map_err(|e| Error::unavailable(format!("lore: no loreserver client: {e:#}")))?;
        // A concurrent first call may have set it; either client is equivalent.
        let _ = self.client.set(client);
        Ok(self.client.get().expect("set above"))
    }

    async fn conn(&self) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, Error> {
        self.pool.acquire().await.map_err(db_error)
    }

    async fn tiles(&self) -> Result<PanelBody, Error> {
        let mut conn = self.conn().await?;
        let tiles = admin_reads::tiles(&mut conn, loreevents::BRANCH_PUSHED.topic()).await.map_err(db_error)?;
        Ok(tiles_body(&tiles))
    }

    async fn count(&self) -> Result<PanelBody, Error> {
        let mut conn = self.conn().await?;
        let count = admin_reads::granted_count(&mut conn).await.map_err(db_error)?;
        Ok(PanelBody::new(Primitive::Cell(cell(CellKind::Number, count.to_string()))))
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
            topic: loreevents::BRANCH_PUSHED.topic(),
            search,
            locks,
            after: after.as_ref(),
            limit: PAGE_SIZE as i64 + 1,
        };
        let mut conn = self.conn().await?;
        let rows = admin_reads::repositories(&mut conn, &query).await.map_err(db_error)?;
        let narrowed = search.is_some() || locks != LockFilter::Any;
        let total = if narrowed { None } else { Some(admin_reads::granted_count(&mut conn).await.map_err(db_error)?) };
        Ok(repos_body(rows, total))
    }

    /// Creates a repository on loreserver under two fresh random ids; lore's row appears once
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
            Some(Code::AlreadyExists) => {
                Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(FIELD_NAME.to_string(), NAME_TAKEN.to_string())])))
            }
            Some(Code::PermissionDenied) => {
                let client = self.bridge.as_ref().map_or("", |b| b.config.client_id.as_str());
                Err(Error::unavailable(format!(
                    "lore: the service client {client} needs lore's global create-repo role to create a \
                     repository (docs/reference/lore.md): {e:#}"
                )))
            }
            Some(Code::InvalidArgument) => Err(Error::invalid(format!("{e:#}"))),
            _ => Err(Error::unavailable(format!("{e:#}"))),
        }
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

pub(crate) fn manifest() -> Manifest {
    Manifest {
        module: MODULE.to_string(),
        sections: vec![NavSection { id: SECTION.to_string(), label: "Lore".to_string(), order: SECTION_ORDER }],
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
        pages: PAGES.iter().map(|(id, _, _, _, title, subtitle, contribution)| page(id, title, subtitle, contribution)).collect(),
        entity_kinds: Vec::new(),
        contributions: PAGES
            .iter()
            .map(|(id, _, _, _, title, _, list)| {
                // The Repositories table has no head: an empty title draws none.
                let title = if *id == REPOS { "" } else { title };
                contribution(list, Point::Page(id.to_string()), if *id == REPOS { 20 } else { 10 }, title)
            })
            .chain([
                contribution(REPOS_TILES, Point::Page(REPOS.to_string()), 10, "Repositories"),
                contribution(REPOS_COUNT, Point::NavCounter, 0, "Repositories"),
            ])
            .collect(),
        actions: vec![ActionDecl {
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
        }],
        search: Vec::new(),
        writes: true,
    }
}

fn page(id: &str, title: &str, subtitle: &str, contribution: &str) -> PageDecl {
    let repos = id == REPOS;
    PageDecl {
        id: id.to_string(),
        title: title.to_string(),
        subtitle: subtitle.to_string(),
        head_actions: if repos { vec![REPOS_CREATE.to_string()] } else { Vec::new() },
        tiles: if repos { vec![REPOS_TILES.to_string()] } else { Vec::new() },
        layout: Layout::Stack(vec![contribution.to_string()]),
        params: if repos { vec![PARAM_LOCKS.to_string()] } else { Vec::new() },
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
            Field { mono: true, ..field(FIELD_NAME, "Name", FieldKind::String, true) },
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
    let locks_page = Link::Page { module: MODULE.to_string(), page: LOCKS.to_string(), params: BTreeMap::new() };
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
        KpiTile { series: t.spark.iter().map(|n| *n as f64).collect(), ..tile("Pushes (24 h)", t.pushes) },
    ]))
}

/// `"<last push µs or ->.<id hex>.<name>"` of the last row shown; the name goes last, since it
/// may hold dots.
pub(crate) fn cursor_of(row: &RepoRow) -> String {
    let last = row.last_push_us.map_or_else(|| "-".to_string(), |us| us.to_string());
    format!("{last}.{}.{}", to_hex(&row.id), row.name)
}

/// A hand-edited cursor is `Invalid` here, never a database error from the page query.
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
    Ok(After { last_push_us, name: name.to_string(), id })
}

fn repo_row(row: &RepoRow) -> Row {
    let last_push = match row.last_push_ago_s {
        Some(secs) => Cell {
            row: true,
            more: row.pusher.iter().map(|p| cell(CellKind::User, p.clone())).collect(),
            ..cell(CellKind::Dim, ago(secs))
        },
        None => cell(CellKind::Muted, NONE),
    };
    let locks = if row.stale_locks > 0 {
        Cell {
            tone: Some(Tone::Warn),
            row: true,
            more: vec![cell(CellKind::Number, row.locks.to_string())],
            ..cell(CellKind::Badge, format!("{} stale", row.stale_locks))
        }
    } else {
        cell(CellKind::Number, row.locks.to_string())
    };
    Row {
        entity: None,
        cells: vec![
            cell(CellKind::Text, row.name.clone()),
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
pub(crate) fn repos_body(mut rows: Vec<RepoRow>, total: Option<i64>) -> PanelBody {
    let next_cursor = if rows.len() > PAGE_SIZE {
        rows.truncate(PAGE_SIZE);
        rows.last().map(cursor_of)
    } else {
        None
    };
    let table = DataTable {
        columns: vec![
            column("name", "Repository", CellKind::Text, Align::Left),
            column("default_branch", "Default branch", CellKind::Muted, Align::Left),
            Column { sorted: Some(SortDir::Desc), ..column("last_push", "Last push", CellKind::Dim, Align::Left) },
            column("branches", "Branches", CellKind::Number, Align::Right),
            column("protected", "Protected", CellKind::Muted, Align::Right),
            column("locks", "Locks", CellKind::Number, Align::Right),
        ],
        rows: rows.iter().map(repo_row).collect(),
        page: PageInfo { next_cursor, size: PAGE_SIZE as u32, total: total.map(|t| t.max(0) as u64) },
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

#[async_trait]
impl Provider for LoreAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            REPOS_TILES => self.tiles().await,
            REPOS_LIST => self.list(&req).await,
            REPOS_COUNT => self.count().await,
            other if PAGES.iter().any(|(_, _, _, _, _, _, contribution)| *contribution == other) => {
                Ok(PanelBody::new(Primitive::Empty {
                    title: "Nothing to show".to_string(),
                    detail: "This panel has no data source yet.".to_string(),
                }))
            }
            other => Err(Error::not_found(format!("{MODULE} has no contribution {other:?}"))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, Error> {
        Ok(Vec::new())
    }

    /// Every lore write calls loreserver, so a provider with no loreserver answers Unavailable
    /// before it looks at the action.
    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, Error> {
        self.lore()?;
        match req.action.as_str() {
            REPOS_CREATE => self.create(&req.input).await,
            other => Err(Error::not_found(format!("{MODULE} has no action {other:?}"))),
        }
    }
}
