//! The `authz` control-plane provider: the Access control page, whose kinds table lists every
//! declared resource kind (owner, action count, creator role, role count), and the
//! `authzkind` entity's header. It calls [`Service`] and the store in-process.

use std::sync::Arc;

use async_trait::async_trait;
use authzapi::UNKNOWN_KIND;
use controlplane::order;
use controlplane::{
    Align, Cell, CellKind, Column, ContributionDecl, DataTable, EntityHeader, EntityKindDecl, EntityRef, InvokeCall,
    InvokeOutcome, Layout, Manifest, NavEntry, PageDecl, PageInfo, PanelBody, PanelQuery, Point, Primitive, Provider,
    Role, Row, SearchHit, SearchQuery, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::Error;

use crate::service::check_name;
use crate::store::{KindEntry, KindRow};
use crate::Service;

const MODULE: &str = "authz";
pub(crate) const PAGE: &str = "authz";
pub(crate) const KIND: &str = "authzkind";

pub(crate) const KINDS: &str = "kinds";
pub(crate) const HEADER: &str = "authzkind.header";

pub(crate) const NO_KINDS: &str = "No resource kinds";
pub(crate) const NO_KINDS_DETAIL: &str = "A module declares its kinds and their actions when it starts.";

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

    /// The header of the bound kind: Invalid for another entity kind or a malformed name,
    /// NotFound [`UNKNOWN_KIND`] for an undeclared one.
    async fn header(&self, entity: Option<&EntityRef>) -> Result<PanelBody, Error> {
        let kind = entity
            .filter(|e| e.kind == KIND)
            .map(|e| e.id.as_str())
            .ok_or_else(|| Error::invalid("needs a resource kind"))?;
        check_name("kind", kind)?;
        let row = self
            .svc
            .store
            .kind(kind)
            .await
            .map_err(|e| Error::internal(e.to_string()))?
            .ok_or_else(|| Error::not_found(UNKNOWN_KIND))?;
        Ok(PanelBody::new(Primitive::EntityHeader(header(kind, &row))))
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
