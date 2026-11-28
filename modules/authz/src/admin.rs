//! The `authz` control-plane provider: the Access control page, whose kinds table lists every
//! declared resource kind (owner, action count, creator role, role count), and the
//! `authzkind` entity's header and its Roles, Global, Grants and Effective tabs. It calls
//! [`Service`] and the store in-process.

use std::sync::Arc;

use async_trait::async_trait;
use authzapi::{HoldersPage, Principal, PrincipalKind};
use controlplane::order;
use controlplane::{
    Align, Banner, Cell, CellKind, Column, ContributionDecl, DataTable, EntityHeader, EntityKindDecl, EntityRef,
    FilterDef, FilterKind, InvokeCall, InvokeOutcome, Layout, Link, Manifest, NavEntry, Noun, PageDecl, PageInfo,
    PanelBody, PanelQuery, Point, Primitive, Provider, Role, Row, SearchHit, SearchQuery, Tone,
    DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::Error;

use crate::service::{canonical_player_id, check_name, Explanation, GrantsPage};
use crate::store::{HeldRole, KindEntry, KindRow, RoleEntry};
use crate::Service;

const MODULE: &str = "authz";
pub(crate) const PAGE: &str = "authz";
pub(crate) const KIND: &str = "authzkind";

pub(crate) const KINDS: &str = "kinds";
pub(crate) const HEADER: &str = "authzkind.header";
pub(crate) const ROLES: &str = "authzkind.roles";
pub(crate) const GLOBAL: &str = "authzkind.global";
pub(crate) const GRANTS: &str = "authzkind.grants";
pub(crate) const EFFECTIVE: &str = "authzkind.effective";

/// The Grants and Effective tabs' filters: an exact resource, and a player's handle or id.
pub(crate) const PARAM_RESOURCE: &str = "resource";
pub(crate) const PARAM_PLAYER: &str = "player";

/// Rows per Global and Grants page.
pub(crate) const PAGE_SIZE: u32 = 25;

/// The entity kind a user principal links to.
const PLAYER_KIND: &str = "player";

pub(crate) const NO_KINDS: &str = "No resource kinds";
pub(crate) const NO_KINDS_DETAIL: &str = "A module declares its kinds and their actions when it starts.";
pub(crate) const NO_ROLES: &str = "No roles";
pub(crate) const NO_ROLES_DETAIL: &str = "The kind has no roles.";
pub(crate) const NO_GLOBAL: &str = "No global roles";
pub(crate) const NO_GLOBAL_DETAIL: &str = "No player holds a role on every resource of this kind.";
pub(crate) const NO_GRANTS: &str = "No grants";
pub(crate) const NO_GRANTS_DETAIL: &str = "No player holds a role on a resource of this kind.";
pub(crate) const NO_MATCHING_GRANTS: &str = "No grant matches the resource and player filters.";
pub(crate) const NO_PLAYER: &str =
    "Set the player filter to a handle or a player id; the resource filter adds that resource's role.";
pub(crate) const PURGE_PENDING: &str =
    "Deleted, purge pending: these roles answer until the purge sweep removes them.";

pub(crate) struct AuthzAdmin {
    svc: Arc<Service>,
}

impl AuthzAdmin {
    pub(crate) fn new(svc: Arc<Service>) -> AuthzAdmin {
        AuthzAdmin { svc }
    }

    async fn kinds(&self) -> Result<PanelBody, Error> {
        Ok(kinds_body(&self.svc.kinds().await?))
    }

    /// The bound kind's row: Invalid for another entity kind or a malformed name, NotFound
    /// [`authzapi::UNKNOWN_KIND`] for an undeclared one.
    async fn kind_row<'a>(&self, entity: Option<&'a EntityRef>) -> Result<(&'a str, KindRow), Error> {
        let kind = bound_kind(entity)?;
        Ok((kind, self.svc.kind_now(kind).await?))
    }

    async fn header(&self, entity: Option<&EntityRef>) -> Result<PanelBody, Error> {
        let (kind, row) = self.kind_row(entity).await?;
        Ok(PanelBody::new(Primitive::EntityHeader(header(kind, &row))))
    }

    async fn roles(&self, entity: Option<&EntityRef>) -> Result<PanelBody, Error> {
        let (kind, row) = self.kind_row(entity).await?;
        Ok(roles_body(&row.actions, &self.svc.roles_of_kind(kind).await?))
    }

    async fn global(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let kind = bound_kind(req.entity.as_ref())?;
        Ok(global_body(&self.svc.global_holders_page(kind, req.cursor.as_deref(), PAGE_SIZE).await?))
    }

    /// The player a filter value names: a player id as given, a handle through the directory;
    /// `None` for a handle no player has. An id is not looked up, so a deleted player's rows,
    /// which answer until the sweep, stay reachable after accounts forgets the handle.
    async fn player(&self, value: &str) -> Result<Option<Principal>, Error> {
        let id = match canonical_player_id(value) {
            Some(id) => Some(id),
            None => self.svc.find_player_by_handle(value).await?,
        };
        Ok(id.map(|id| Principal { kind: PrincipalKind::User, id }))
    }

    async fn grants(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let kind = bound_kind(req.entity.as_ref())?;
        let resource = param(req, PARAM_RESOURCE);
        let principal = match param(req, PARAM_PLAYER) {
            None => None,
            Some(value) => match self.player(value).await? {
                Some(p) => Some(p),
                None => return Ok(narrowed(grants_table(Vec::new(), None), unknown_player(value))),
            },
        };
        let page =
            self.svc.grants_page(kind, resource, principal.as_ref(), req.cursor.as_deref(), PAGE_SIZE).await?;
        Ok(grants_body(&page, resource.is_some() || principal.is_some()))
    }

    async fn effective(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let (kind, row) = self.kind_row(req.entity.as_ref()).await?;
        let Some(value) = param(req, PARAM_PLAYER) else {
            return Ok(narrowed(effective_table(Vec::new()), NO_PLAYER.to_string()));
        };
        let Some(principal) = self.player(value).await? else {
            return Ok(narrowed(effective_table(Vec::new()), unknown_player(value)));
        };
        let resource = param(req, PARAM_RESOURCE);
        let explanation = self.svc.explain(&principal, kind, resource).await?;
        Ok(effective_body(value, resource, &row.actions, &explanation))
    }
}

/// The kind a tab is bound to: Invalid for another entity kind or a malformed name. The
/// service's reads answer an undeclared one.
fn bound_kind(entity: Option<&EntityRef>) -> Result<&str, Error> {
    let kind = entity
        .filter(|e| e.kind == KIND)
        .map(|e| e.id.as_str())
        .ok_or_else(|| Error::invalid("needs a resource kind"))?;
    check_name("kind", kind)?;
    Ok(kind)
}

/// A forwarded filter's value; the portal sends an empty one as absent.
fn param<'a>(req: &'a PanelQuery, key: &str) -> Option<&'a str> {
    req.params.get(key).map(String::as_str).filter(|v| !v.is_empty())
}

fn empty(title: &str, detail: &str) -> PanelBody {
    PanelBody::new(Primitive::Empty { title: title.to_string(), detail: detail.to_string() })
}

fn unknown_player(handle: &str) -> String {
    format!("No player has the handle {handle}.")
}

/// An empty table that keeps the tab's filters drawn, so they can be changed or cleared, with
/// `message` in its note.
fn narrowed(table: DataTable, message: String) -> PanelBody {
    PanelBody {
        note: Some(message),
        ..PanelBody::new(Primitive::DataTable(table))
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

fn kind_row(entry: &KindEntry) -> Row {
    Row {
        entity: Some(EntityRef {
            kind: KIND.to_string(),
            id: entry.kind.clone(),
        }),
        cells: vec![
            cell(CellKind::Strong, entry.kind.clone()),
            cell(CellKind::Mono, entry.row.owner.clone()),
            cell(CellKind::Number, entry.row.actions.len().to_string()),
            cell(CellKind::Mono, entry.row.creator_role.clone()),
            cell(CellKind::Number, entry.roles.to_string()),
        ],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

/// The kinds table, by kind name with no pager, or the empty state when no module has
/// declared a kind.
pub(crate) fn kinds_body(kinds: &[KindEntry]) -> PanelBody {
    if kinds.is_empty() {
        return PanelBody::new(Primitive::Empty {
            title: NO_KINDS.to_string(),
            detail: NO_KINDS_DETAIL.to_string(),
        });
    }
    let table = DataTable {
        columns: vec![
            column("kind", "Kind", CellKind::Strong, Align::Left),
            column("owner", "Owner", CellKind::Mono, Align::Left),
            column("actions", "Actions", CellKind::Number, Align::Right),
            column("creator", "Creator role", CellKind::Mono, Align::Left),
            column("roles", "Roles", CellKind::Number, Align::Right),
        ],
        rows: kinds.iter().map(kind_row).collect(),
        page: PageInfo {
            next_cursor: None,
            size: 0,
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
        meta: Some(kinds.len().to_string()),
        ..PanelBody::new(Primitive::DataTable(table))
    }
}

/// The kind's header: its name, owner, creator role and revision, and one badge per catalog
/// action in catalog order.
pub(crate) fn header(kind: &str, row: &KindRow) -> EntityHeader {
    EntityHeader {
        title: kind.to_string(),
        crumb: None,
        subtitle: format!(
            "Owned by {} · creator role {} · revision {}",
            row.owner, row.creator_role, row.revision
        ),
        status: None,
        badges: row.actions.iter().map(|a| cell(CellKind::Label, a.clone())).collect(),
        avatar_seed: kind.to_string(),
    }
}

fn table(columns: Vec<Column>, rows: Vec<Row>, next_cursor: Option<String>, noun: Noun) -> DataTable {
    DataTable {
        columns,
        rows,
        page: PageInfo {
            next_cursor,
            size: PAGE_SIZE,
            total: None,
        },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(noun),
    }
}

fn row(cells: Vec<Cell>) -> Row {
    Row {
        entity: None,
        cells,
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

fn text_filter(key: &str, label: &str) -> FilterDef {
    FilterDef {
        key: key.to_string(),
        label: label.to_string(),
        kind: FilterKind::Text,
    }
}

/// A player links to its `player` entity; a client shows its raw id.
pub(crate) fn principal_cell(p: &Principal) -> Cell {
    match p.kind {
        PrincipalKind::User => Cell {
            link: Some(Link::Entity(EntityRef {
                kind: PLAYER_KIND.to_string(),
                id: p.id.clone(),
            })),
            ..cell(CellKind::User, p.id.clone())
        },
        PrincipalKind::Client => cell(CellKind::Mono, p.id.clone()),
    }
}

fn toggle(on: bool) -> Cell {
    cell(CellKind::Toggle, on.to_string())
}

/// The role matrix: one row per role, one display-only switch per catalog action in catalog
/// order, and how many grants and global roles hold the role.
pub(crate) fn roles_body(catalog: &[String], roles: &[RoleEntry]) -> PanelBody {
    if roles.is_empty() {
        return empty(NO_ROLES, NO_ROLES_DETAIL);
    }
    let mut columns = vec![column("role", "Role", CellKind::Strong, Align::Left)];
    columns.extend(catalog.iter().map(|a| column(&format!("action:{a}"), a, CellKind::Toggle, Align::Left)));
    columns.push(column("holders", "Holders", CellKind::Number, Align::Right));
    let rows = roles
        .iter()
        .map(|r| {
            let mut name = cell(CellKind::Strong, r.name.clone());
            if r.full_catalog {
                name.more.push(cell(CellKind::Label, "full catalog"));
            }
            let mut cells = vec![name];
            cells.extend(catalog.iter().map(|a| toggle(r.actions.contains(a))));
            cells.push(cell(CellKind::Number, r.holders.to_string()));
            row(cells)
        })
        .collect();
    PanelBody {
        meta: Some(roles.len().to_string()),
        ..PanelBody::new(Primitive::DataTable(DataTable {
            page: PageInfo {
                next_cursor: None,
                size: 0,
                total: None,
            },
            ..table(columns, rows, None, Noun::new("role", "roles"))
        }))
    }
}

/// A page of the kind's global roles by principal.
pub(crate) fn global_body(page: &HoldersPage) -> PanelBody {
    if page.holders.is_empty() && page.next.is_none() {
        return empty(NO_GLOBAL, NO_GLOBAL_DETAIL);
    }
    let rows = page
        .holders
        .iter()
        .map(|h| row(vec![principal_cell(&h.principal), cell(CellKind::Mono, h.role.clone())]))
        .collect();
    let columns = vec![
        column("principal", "Player", CellKind::User, Align::Left),
        column("role", "Role", CellKind::Mono, Align::Left),
    ];
    PanelBody::new(Primitive::DataTable(table(columns, rows, page.next.clone(), Noun::new("holder", "holders"))))
}

/// A page of the kind's grants by resource then principal; `filtered` names the empty state.
pub(crate) fn grants_body(page: &GrantsPage, filtered: bool) -> PanelBody {
    if page.grants.is_empty() && page.next.is_none() {
        return if filtered {
            narrowed(grants_table(Vec::new(), None), NO_MATCHING_GRANTS.to_string())
        } else {
            empty(NO_GRANTS, NO_GRANTS_DETAIL)
        };
    }
    let rows = page
        .grants
        .iter()
        .map(|g| {
            row(vec![
                cell(CellKind::Mono, g.resource.clone()),
                principal_cell(&g.principal),
                cell(CellKind::Mono, g.role.clone()),
            ])
        })
        .collect();
    PanelBody::new(Primitive::DataTable(grants_table(rows, page.next.clone())))
}

fn grants_table(rows: Vec<Row>, next_cursor: Option<String>) -> DataTable {
    let columns = vec![
        column("resource", "Resource", CellKind::Mono, Align::Left),
        column("principal", "Player", CellKind::User, Align::Left),
        column("role", "Role", CellKind::Mono, Align::Left),
    ];
    DataTable {
        filters: vec![text_filter(PARAM_RESOURCE, "Resource"), text_filter(PARAM_PLAYER, "Player")],
        ..table(columns, rows, next_cursor, Noun::new("grant", "grants"))
    }
}

fn effective_table(rows: Vec<Row>) -> DataTable {
    let columns = vec![
        column("action", "Action", CellKind::Mono, Align::Left),
        column("allowed", "Allowed", CellKind::Toggle, Align::Left),
        column("global", "Global role", CellKind::Mono, Align::Left),
        column("resource", "Resource role", CellKind::Mono, Align::Left),
    ];
    DataTable {
        page: PageInfo {
            next_cursor: None,
            size: 0,
            total: None,
        },
        filters: vec![text_filter(PARAM_PLAYER, "Player"), text_filter(PARAM_RESOURCE, "Resource")],
        ..table(columns, rows, None, Noun::new("action", "actions"))
    }
}

/// The role that answers `action`, or a dash.
fn via(held: Option<&HeldRole>, action: &str) -> Cell {
    match held.filter(|h| h.actions.iter().any(|a| a == action)) {
        Some(h) => cell(CellKind::Mono, h.role.clone()),
        None => cell(CellKind::Muted, "—"),
    }
}

/// What `player` is answered on the kind, and on `resource` when given: one row per catalog
/// action with the global and the resource role that answer it, the roles held in the note, and
/// a warning while the player is deleted but not yet swept.
pub(crate) fn effective_body(
    player: &str,
    resource: Option<&str>,
    catalog: &[String],
    e: &Explanation,
) -> PanelBody {
    let (global, on_resource) = (e.global.as_ref(), e.resource.as_ref());
    let allows = |a: &String| [global, on_resource].into_iter().flatten().any(|h| h.actions.contains(a));
    let rows = catalog
        .iter()
        .map(|a| row(vec![cell(CellKind::Mono, a.clone()), toggle(allows(a)), via(global, a), via(on_resource, a)]))
        .collect();
    let allowed = catalog.iter().filter(|a| allows(a)).count();
    let global_note = global.map_or("none", |h| h.role.as_str());
    let resource_note = match (resource, on_resource) {
        (None, _) => "no resource given".to_string(),
        (Some(r), Some(h)) => format!("{} on {r}", h.role),
        (Some(r), None) => format!("none on {r}"),
    };
    PanelBody {
        meta: Some(format!("{allowed} of {}", catalog.len())),
        heading: Some(player.to_string()),
        note: Some(format!("Global role: {global_note} · Resource role: {resource_note}")),
        banner: e.purged.then(|| Banner {
            tone: Tone::Warn,
            text: PURGE_PENDING.to_string(),
        }),
        ..PanelBody::new(Primitive::DataTable(effective_table(rows)))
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

fn tab(tab: &str, label: &str, params: &[&str]) -> Point {
    Point::EntityTab {
        kind: KIND.to_string(),
        tab: tab.to_string(),
        tab_label: label.to_string(),
        columns: 1,
        params: params.iter().map(|p| p.to_string()).collect(),
    }
}

pub(crate) fn manifest() -> Manifest {
    Manifest {
        module: MODULE.to_string(),
        sections: Vec::new(),
        entries: vec![NavEntry {
            section: "platform".to_string(),
            id: PAGE.to_string(),
            label: "Access control".to_string(),
            icon: "shield".to_string(),
            order: order::platform_nav::AUTHZ,
            page: PAGE.to_string(),
            counter: None,
        }],
        pages: vec![PageDecl {
            id: PAGE.to_string(),
            title: "Access control".to_string(),
            subtitle: "Resource kinds modules declare, their roles and who holds them.".to_string(),
            head_actions: Vec::new(),
            tiles: Vec::new(),
            layout: Layout::Stack(vec![KINDS.to_string()]),
            params: Vec::new(),
        }],
        entity_kinds: vec![EntityKindDecl {
            kind: KIND.to_string(),
            label: "Resource kind".to_string(),
            icon: "shield".to_string(),
        }],
        contributions: vec![
            contribution(KINDS, Point::Page(PAGE.to_string()), 10, "Resource kinds"),
            contribution(HEADER, Point::EntityHeader(KIND.to_string()), 0, "Resource kind"),
            contribution(ROLES, tab("roles", "Roles", &[]), 10, "Roles"),
            contribution(GLOBAL, tab("global", "Global", &[]), 20, "Global roles"),
            contribution(GRANTS, tab("grants", "Grants", &[PARAM_RESOURCE, PARAM_PLAYER]), 30, "Grants"),
            contribution(
                EFFECTIVE,
                tab("effective", "Effective", &[PARAM_PLAYER, PARAM_RESOURCE]),
                40,
                "Effective access",
            ),
        ],
        actions: Vec::new(),
        search: Vec::new(),
        writes: false,
    }
}

#[async_trait]
impl Provider for AuthzAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            KINDS => self.kinds().await,
            HEADER => self.header(req.entity.as_ref()).await,
            ROLES => self.roles(req.entity.as_ref()).await,
            GLOBAL => self.global(&req).await,
            GRANTS => self.grants(&req).await,
            EFFECTIVE => self.effective(&req).await,
            other => Err(Error::not_found(format!("{MODULE} has no contribution {other:?}"))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, Error> {
        Err(Error::not_found(format!("{MODULE} has no action {:?}", req.action)))
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;
