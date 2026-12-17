//! The `authz` control-plane provider: the Access control page, whose kinds table lists every
//! declared resource kind (owner, action count, creator role, role count), and the
//! `authzkind` entity's header and its Roles, Global, Grants and Effective tabs, with the role,
//! creator role, global role and grant writes on them. It calls [`Service`] and the store
//! in-process.

use std::collections::BTreeMap;
use std::sync::Arc;

use accountsapi::ClientSummary;
use async_trait::async_trait;
use authzapi::{
    check_name, AuthzWrite, HoldersPage, Principal, PrincipalKind, CLIENT_DELETED, FULL_CATALOG_ROLE,
    MALFORMED_USER_ID, MAX_PRINCIPAL_ID_BYTES, RESOURCE_DROPPED, UNKNOWN_ACTION, UNKNOWN_CLIENT, UNKNOWN_ROLE,
    UNKNOWN_USER, USER_DELETED,
};
use controlplane::order;
use controlplane::{
    encode_field, ActionDecl, ActionPoint, Align, Banner, Cell, CellKind, Column, ConfirmSpec, ConfirmTone,
    ContributionDecl, DataTable, Emphasis, EntityHeader, EntityKindDecl, EntityRef, Field, FieldKind, FieldValue,
    FilterDef, FilterKind, FormSpec, InvokeCall, InvokeOutcome, Layout, Link, Manifest, NavEntry, Noun, PageDecl,
    PageInfo, PanelBody, PanelQuery, Point, PrepareCall, Primitive, Provider, ReasonReq, Role, Row, SearchHit,
    SearchQuery, Then, Tone, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::{Error, Status};

use crate::service::{canonical_user_id, Explanation, GrantsPage, ROLE_EXISTS, STALE_REVISION};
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

/// The Grants and Effective tabs' filters: an exact resource, and a user's handle or id.
pub(crate) const PARAM_RESOURCE: &str = "resource";
pub(crate) const PARAM_USER: &str = "user";

pub(crate) const ROLE_CREATE: &str = "role.create";
pub(crate) const ROLE_EDIT: &str = "role.edit";
pub(crate) const ROLE_DELETE: &str = "role.delete";
pub(crate) const CREATOR_SET: &str = "creator.set";
pub(crate) const GLOBAL_SET: &str = "global.set";
pub(crate) const GLOBAL_CHANGE: &str = "global.change";
pub(crate) const GLOBAL_CLEAR: &str = "global.clear";
pub(crate) const GRANT_SET: &str = "grant.set";
pub(crate) const GRANT_REVOKE: &str = "grant.revoke";

pub(crate) const FIELD_NAME: &str = "name";
pub(crate) const FIELD_ACTIONS: &str = "actions";
pub(crate) const FIELD_ROLE: &str = "role";
pub(crate) const FIELD_USER: &str = "user";
pub(crate) const FIELD_CLIENT: &str = "client";
pub(crate) const FIELD_RESOURCE: &str = "resource";

pub(crate) const USER_HELP: &str = "A handle (Name#1234) or a user id.";
pub(crate) const CLIENT_HELP: &str = "A client id (dev-game, c_...).";
/// The user and client fields' error when a set form names neither or both.
pub(crate) const ONE_PRINCIPAL: &str = "Set a user or a client, not both.";

/// A client row's item marks its id with this prefix, which no user id has.
const CLIENT_ITEM: &str = "client:";

/// Which form field a write's refusal belongs to: its message, or a `<field>:` prefix of the
/// service's input checks, and the field. A form takes the first entry whose field it has.
const FIELD_MESSAGES: [(&str, &str); 14] = [
    (ROLE_EXISTS, FIELD_NAME),
    ("role:", FIELD_NAME),
    (UNKNOWN_ACTION, FIELD_ACTIONS),
    ("actions:", FIELD_ACTIONS),
    ("action:", FIELD_ACTIONS),
    (UNKNOWN_ROLE, FIELD_ROLE),
    ("role:", FIELD_ROLE),
    (UNKNOWN_USER, FIELD_USER),
    (USER_DELETED, FIELD_USER),
    (MALFORMED_USER_ID, FIELD_USER),
    (UNKNOWN_CLIENT, FIELD_CLIENT),
    (CLIENT_DELETED, FIELD_CLIENT),
    (RESOURCE_DROPPED, FIELD_RESOURCE),
    ("resource:", FIELD_RESOURCE),
];

/// Rows per Global and Grants page.
pub(crate) const PAGE_SIZE: u32 = 25;

/// The entity kind a user principal links to.
const USER_KIND: &str = "user";

pub(crate) const NO_KINDS: &str = "No resource kinds";
pub(crate) const NO_KINDS_DETAIL: &str = "A module declares its kinds and their actions when it starts.";
pub(crate) const NO_ROLES: &str = "No roles";
pub(crate) const NO_ROLES_DETAIL: &str = "The kind has no roles.";
pub(crate) const NO_GLOBAL: &str = "No global roles";
pub(crate) const NO_GLOBAL_DETAIL: &str = "No user or client holds a role on every resource of this kind.";
pub(crate) const NO_GRANTS: &str = "No grants";
pub(crate) const NO_GRANTS_DETAIL: &str = "No user or client holds a role on a resource of this kind.";
pub(crate) const NO_MATCHING_GRANTS: &str = "No grant matches the resource and user filters.";
pub(crate) const NO_USER: &str =
    "Set the user filter to a handle or a user id; the resource filter adds that resource's role.";
pub(crate) const PURGE_PENDING: &str =
    "Deleted, purge pending: no role answers; the purge sweep removes the stored ones.";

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
        Ok(global_body(
            &self
                .svc
                .global_holders_page(kind, req.cursor.as_deref(), PAGE_SIZE)
                .await?,
        ))
    }

    /// The user a filter value names: a user id as given, a handle through the directory;
    /// `None` for a handle no user has. An id is not looked up, so a deleted user's rows stay
    /// reachable until the sweep after accounts forgets the handle.
    async fn user(&self, value: &str) -> Result<Option<Principal>, Error> {
        let id = match canonical_user_id(value) {
            Some(id) => Some(id),
            None => self.svc.find_user_by_handle(value).await?,
        };
        Ok(id.map(|id| Principal {
            kind: PrincipalKind::User,
            id,
        }))
    }

    async fn grants(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let kind = bound_kind(req.entity.as_ref())?;
        let resource = param(req, PARAM_RESOURCE);
        let principal = match param(req, PARAM_USER) {
            None => None,
            Some(value) => match self.user(value).await? {
                Some(p) => Some(p),
                None => return Ok(narrowed(grants_table(Vec::new(), None), unknown_user(value))),
            },
        };
        let page = self
            .svc
            .grants_page(kind, resource, principal.as_ref(), req.cursor.as_deref(), PAGE_SIZE)
            .await?;
        Ok(grants_body(&page, resource.is_some() || principal.is_some()))
    }

    async fn effective(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let (kind, row) = self.kind_row(req.entity.as_ref()).await?;
        let Some(value) = param(req, PARAM_USER) else {
            return Ok(narrowed(effective_table(Vec::new()), NO_USER.to_string()));
        };
        let Some(principal) = self.user(value).await? else {
            return Ok(narrowed(effective_table(Vec::new()), unknown_user(value)));
        };
        let resource = param(req, PARAM_RESOURCE);
        let explanation = self.svc.explain(&principal, kind, resource).await?;
        Ok(effective_body(value, resource, &row.actions, &explanation))
    }

    /// The kind's role `name`, or NotFound [`UNKNOWN_ROLE`].
    async fn role(&self, kind: &str, name: &str) -> Result<RoleEntry, Error> {
        let roles = self.svc.roles_of_kind(kind).await?;
        roles
            .into_iter()
            .find(|r| r.name == name)
            .ok_or_else(|| Error::not_found(UNKNOWN_ROLE))
    }

    async fn role_names(&self, kind: &str) -> Result<Vec<String>, Error> {
        Ok(self
            .svc
            .roles_of_kind(kind)
            .await?
            .into_iter()
            .map(|r| r.name)
            .collect())
    }

    /// The client `id` names, through the module's `ClientDirectory`; `None` for an id no client
    /// has, a deleted client's included.
    async fn client(&self, id: &str) -> Result<Option<ClientSummary>, Error> {
        self.svc.find_client(id).await
    }

    /// Whom a set form names: its user or its client, exactly one of the two, or the form's
    /// error.
    async fn form_principal(&self, req: &InvokeCall) -> Result<Result<Chosen, InvokeOutcome>, Error> {
        match (input(req, FIELD_USER), input(req, FIELD_CLIENT)) {
            (user, "") if !user.is_empty() => Ok(self.form_user(user).await?.map(|principal| Chosen {
                principal,
                field: FIELD_USER,
                name: None,
            })),
            ("", client) if !client.is_empty() => self.form_client(client).await,
            _ => Ok(Err(InvokeOutcome::FieldErrors(BTreeMap::from([
                (FIELD_USER.to_string(), ONE_PRINCIPAL.to_string()),
                (FIELD_CLIENT.to_string(), ONE_PRINCIPAL.to_string()),
            ])))),
        }
    }

    /// The client `value` names, or the client field's error: an id over the cap or one no client
    /// has.
    async fn form_client(&self, value: &str) -> Result<Result<Chosen, InvokeOutcome>, Error> {
        if value.len() > MAX_PRINCIPAL_ID_BYTES {
            let msg = format!("A client id is at most {MAX_PRINCIPAL_ID_BYTES} bytes.");
            return Ok(Err(field_error(FIELD_CLIENT, msg)));
        }
        Ok(match self.client(value).await? {
            Some(c) => Ok(Chosen {
                principal: Principal {
                    kind: PrincipalKind::Client,
                    id: c.client_id,
                },
                field: FIELD_CLIENT,
                name: Some(c.display_name),
            }),
            None => Err(field_error(FIELD_CLIENT, unknown_client(value))),
        })
    }

    /// The user `value` names, or the user field's error: a handle no user has, or one
    /// the directory refuses as Invalid.
    async fn form_user(&self, value: &str) -> Result<Result<Principal, InvokeOutcome>, Error> {
        match self.user(value).await {
            Ok(Some(p)) => Ok(Ok(p)),
            Ok(None) => Ok(Err(field_error(FIELD_USER, unknown_user(value)))),
            Err(e) if e.status == Status::Invalid => Ok(Err(field_error(FIELD_USER, e.msg))),
            Err(e) => Err(e),
        }
    }

    async fn create_role(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let kind = bound_kind(req.entity.as_ref())?;
        let actions = match picked_actions(req) {
            Ok(actions) => actions,
            Err(outcome) => return Ok(outcome),
        };
        match self.svc.create_role(kind, input(req, FIELD_NAME), actions).await {
            Ok(_) => Ok(done("Role created")),
            Err(e) => on_field(e, &[FIELD_NAME, FIELD_ACTIONS]),
        }
    }

    /// A CAS on the revision the form was prepared with.
    async fn edit_role(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let kind = bound_kind(req.entity.as_ref())?;
        let name = role_item(req.item.as_deref())?;
        let expected = form_revision(req)?;
        let actions = match picked_actions(req) {
            Ok(actions) => actions,
            Err(outcome) => return Ok(outcome),
        };
        match self.svc.update_role(kind, name, actions, expected).await {
            Ok(_) => Ok(done("Role saved")),
            Err(e) if e.msg == STALE_REVISION => stale(e, expected, self.role(kind, name).await?.revision),
            Err(e) => on_field(e, &[FIELD_ACTIONS]),
        }
    }

    async fn delete_role(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let kind = bound_kind(req.entity.as_ref())?;
        self.svc.delete_role(kind, role_item(req.item.as_deref())?).await?;
        Ok(done("Role deleted"))
    }

    /// A CAS on the kind's revision the form was prepared with.
    async fn set_creator(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let kind = bound_kind(req.entity.as_ref())?;
        let expected = form_revision(req)?;
        match self.svc.set_creator_role(kind, input(req, FIELD_ROLE), expected).await {
            Ok(_) => Ok(done("Creator role set")),
            Err(e) if e.msg == STALE_REVISION => stale(e, expected, self.svc.kind_now(kind).await?.revision),
            Err(e) => on_field(e, &[FIELD_ROLE]),
        }
    }

    async fn set_global(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let kind = bound_kind(req.entity.as_ref())?;
        let chosen = match self.form_principal(req).await? {
            Ok(chosen) => chosen,
            Err(outcome) => return Ok(outcome),
        };
        match self
            .svc
            .set_global_role(kind, &chosen.principal, input(req, FIELD_ROLE))
            .await
        {
            Ok(()) => Ok(done(&chosen.toast("Global role set", "for"))),
            Err(e) => on_field(e, &[chosen.field, FIELD_ROLE]),
        }
    }

    async fn change_global(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let kind = bound_kind(req.entity.as_ref())?;
        let shown = shown(req.item.as_deref(), false)?;
        let role = input(req, FIELD_ROLE);
        if role == shown.role {
            let who = match shown.principal.kind {
                PrincipalKind::User => "user",
                PrincipalKind::Client => "client",
            };
            return Ok(InvokeOutcome::NoOp {
                message: format!("The {who} already holds {role}"),
            });
        }
        match self
            .svc
            .change_global_role(kind, &shown.principal, shown.role, role)
            .await
        {
            Ok(()) => Ok(done("Global role changed")),
            Err(e) => on_field(e, &[FIELD_ROLE]),
        }
    }

    async fn clear_global(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let kind = bound_kind(req.entity.as_ref())?;
        let shown = shown(req.item.as_deref(), false)?;
        self.svc
            .clear_global_role_shown(kind, &shown.principal, shown.role)
            .await?;
        Ok(done("Global role cleared"))
    }

    async fn set_grant(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let kind = bound_kind(req.entity.as_ref())?;
        let chosen = match self.form_principal(req).await? {
            Ok(chosen) => chosen,
            Err(outcome) => return Ok(outcome),
        };
        let (resource, role) = (
            input(req, FIELD_RESOURCE).to_string(),
            input(req, FIELD_ROLE).to_string(),
        );
        match self
            .svc
            .grant(kind.to_string(), resource, chosen.principal.clone(), role)
            .await
        {
            Ok(()) => Ok(done(&chosen.toast("Role granted", "to"))),
            Err(e) => on_field(e, &[FIELD_RESOURCE, chosen.field, FIELD_ROLE]),
        }
    }

    async fn revoke_grant(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let kind = bound_kind(req.entity.as_ref())?;
        let shown = shown(req.item.as_deref(), true)?;
        let resource = shown.resource.unwrap_or_default();
        self.svc
            .revoke_shown(kind, resource, &shown.principal, shown.role)
            .await?;
        Ok(done("Grant revoked"))
    }
}

/// The principal a set form names, the field that named it and, for a client, its display name.
struct Chosen {
    principal: Principal,
    field: &'static str,
    name: Option<String>,
}

impl Chosen {
    /// `done`'s message, naming a client by its display name after `joiner`.
    fn toast(&self, done: &str, joiner: &str) -> String {
        match &self.name {
            Some(name) => format!("{done} {joiner} {name}"),
            None => done.to_string(),
        }
    }
}

/// What a Global or Grants row showed: its role, its principal and, on a grant, its resource.
struct Shown<'a> {
    role: &'a str,
    principal: Principal,
    resource: Option<&'a str>,
}

/// A Global row's item is `<role> <principal>`, a grant's `<role> <principal> <resource>`, where
/// `<principal>` is a user id or [`CLIENT_ITEM`] and a client id: a role, a user id and an
/// accounts-assigned client id hold no space, so the resource is the rest. The longest one is
/// within `controlplane::MAX_ITEM_BYTES`, so the portal forwards every row's action.
pub(crate) fn row_item(role: &str, principal: &Principal, resource: Option<&str>) -> String {
    let who = match principal.kind {
        PrincipalKind::User => principal.id.clone(),
        PrincipalKind::Client => format!("{CLIENT_ITEM}{}", principal.id),
    };
    match resource {
        Some(resource) => format!("{role} {who} {resource}"),
        None => format!("{role} {who}"),
    }
}

/// The row an item names, Invalid unless it is a [`row_item`] with a resource exactly when
/// `on_resource`.
fn shown(item: Option<&str>, on_resource: bool) -> Result<Shown<'_>, Error> {
    let mut parts = item.unwrap_or_default().splitn(3, ' ');
    let (role, who, resource) = (parts.next(), parts.next(), parts.next());
    let principal = who.and_then(|who| match who.strip_prefix(CLIENT_ITEM) {
        Some(id) => (!id.is_empty()).then(|| Principal {
            kind: PrincipalKind::Client,
            id: id.to_string(),
        }),
        None => canonical_user_id(who).map(|id| Principal {
            kind: PrincipalKind::User,
            id,
        }),
    });
    match (role, principal) {
        (Some(role), Some(principal)) if !role.is_empty() && resource.is_some() == on_resource => Ok(Shown {
            role,
            principal,
            resource,
        }),
        _ => Err(Error::invalid("needs the row it acts on")),
    }
}

/// The role a Roles row action is bound to.
fn role_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|i| !i.is_empty())
        .ok_or_else(|| Error::invalid("needs the role it acts on"))
}

fn input<'a>(req: &'a InvokeCall, key: &str) -> &'a str {
    req.input.get(key).map(String::as_str).unwrap_or_default()
}

/// The picked actions; none picked is an empty list, which the service accepts.
#[allow(clippy::result_large_err)] // the Err is the finished form-error outcome the callers return as is
fn picked_actions(req: &InvokeCall) -> Result<Vec<String>, InvokeOutcome> {
    match input(req, FIELD_ACTIONS) {
        "" => Ok(Vec::new()),
        raw => serde_json::from_str(raw)
            .map_err(|_| field_error(FIELD_ACTIONS, "must be a JSON array of action names".to_string())),
    }
}

fn form_revision(req: &InvokeCall) -> Result<i64, Error> {
    req.expected_revision
        .and_then(|r| i64::try_from(r).ok())
        .ok_or_else(|| Error::invalid("needs the form's revision"))
}

fn revision(r: i64) -> u64 {
    r.max(0) as u64
}

/// A refused CAS: Conflict with the current revision when it moved, else `e` itself.
pub(crate) fn stale(e: Error, expected: i64, current: i64) -> Result<InvokeOutcome, Error> {
    if current == expected {
        Err(e)
    } else {
        Ok(InvokeOutcome::Conflict {
            current_revision: revision(current),
        })
    }
}

fn done(message: &str) -> InvokeOutcome {
    InvokeOutcome::Ok {
        message: message.to_string(),
        reveal: None,
        redirect: None,
    }
}

fn field_error(key: &str, msg: String) -> InvokeOutcome {
    InvokeOutcome::FieldErrors(BTreeMap::from([(key.to_string(), msg)]))
}

/// `e` as the error of the field among `fields` that [`FIELD_MESSAGES`] gives it, else `e`.
fn on_field(e: Error, fields: &[&str]) -> Result<InvokeOutcome, Error> {
    let named = FIELD_MESSAGES
        .iter()
        .find(|(m, f)| fields.contains(f) && (e.msg == *m || (m.ends_with(':') && e.msg.starts_with(m))));
    match named {
        Some((_, field)) => Ok(field_error(field, e.msg)),
        None => Err(e),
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
    PanelBody::new(Primitive::Empty {
        title: title.to_string(),
        detail: detail.to_string(),
    })
}

fn unknown_user(handle: &str) -> String {
    format!("No user has the handle {handle}.")
}

fn unknown_client(id: &str) -> String {
    format!("No client has the id {id}.")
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

/// `r` with `actions` acting on `item`.
fn acted(r: Row, item: String, actions: &[&str]) -> Row {
    Row {
        item: Some(item),
        actions: actions.iter().map(|a| a.to_string()).collect(),
        ..r
    }
}

fn text_filter(key: &str, label: &str) -> FilterDef {
    FilterDef {
        key: key.to_string(),
        label: label.to_string(),
        kind: FilterKind::Text,
    }
}

/// A user links to its `user` entity; a client shows its raw id.
pub(crate) fn principal_cell(p: &Principal) -> Cell {
    match p.kind {
        PrincipalKind::User => Cell {
            link: Some(Link::Entity(EntityRef {
                kind: USER_KIND.to_string(),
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
/// order, and how many grants and global roles hold the role. A `full_catalog` role has no edit
/// or delete.
pub(crate) fn roles_body(catalog: &[String], roles: &[RoleEntry]) -> PanelBody {
    if roles.is_empty() {
        return empty(NO_ROLES, NO_ROLES_DETAIL);
    }
    let mut columns = vec![column("role", "Role", CellKind::Strong, Align::Left)];
    columns.extend(
        catalog
            .iter()
            .map(|a| column(&format!("action:{a}"), a, CellKind::Toggle, Align::Left)),
    );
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
            if r.full_catalog {
                row(cells)
            } else {
                acted(row(cells), r.name.clone(), &[ROLE_EDIT, ROLE_DELETE])
            }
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
        .map(|h| {
            let r = row(vec![principal_cell(&h.principal), cell(CellKind::Mono, h.role.clone())]);
            acted(r, row_item(&h.role, &h.principal, None), &[GLOBAL_CHANGE, GLOBAL_CLEAR])
        })
        .collect();
    let columns = vec![
        column("principal", "Holder", CellKind::User, Align::Left),
        column("role", "Role", CellKind::Mono, Align::Left),
    ];
    PanelBody::new(Primitive::DataTable(table(
        columns,
        rows,
        page.next.clone(),
        Noun::new("holder", "holders"),
    )))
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
            let r = row(vec![
                cell(CellKind::Mono, g.resource.clone()),
                principal_cell(&g.principal),
                cell(CellKind::Mono, g.role.clone()),
            ]);
            acted(r, row_item(&g.role, &g.principal, Some(&g.resource)), &[GRANT_REVOKE])
        })
        .collect();
    PanelBody::new(Primitive::DataTable(grants_table(rows, page.next.clone())))
}

fn grants_table(rows: Vec<Row>, next_cursor: Option<String>) -> DataTable {
    let columns = vec![
        column("resource", "Resource", CellKind::Mono, Align::Left),
        column("principal", "Holder", CellKind::User, Align::Left),
        column("role", "Role", CellKind::Mono, Align::Left),
    ];
    DataTable {
        filters: vec![text_filter(PARAM_RESOURCE, "Resource"), text_filter(PARAM_USER, "User")],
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
        filters: vec![text_filter(PARAM_USER, "User"), text_filter(PARAM_RESOURCE, "Resource")],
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

/// What `user` is answered on the kind, and on `resource` when given: one row per catalog
/// action with the global and the resource role that answer it, the roles held in the note, and
/// a warning while the user is deleted but not yet swept.
pub(crate) fn effective_body(user: &str, resource: Option<&str>, catalog: &[String], e: &Explanation) -> PanelBody {
    let (global, on_resource) = (e.global.as_ref(), e.resource.as_ref());
    let allows = |a: &String| {
        [global, on_resource]
            .into_iter()
            .flatten()
            .any(|h| h.actions.contains(a))
    };
    let rows = catalog
        .iter()
        .map(|a| {
            row(vec![
                cell(CellKind::Mono, a.clone()),
                toggle(allows(a)),
                via(global, a),
                via(on_resource, a),
            ])
        })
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
        heading: Some(user.to_string()),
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

fn field(key: &str, label: &str, kind: FieldKind) -> Field {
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

fn role_field(roles: &[String], default: Option<&str>) -> Field {
    Field {
        mono: true,
        default: default.map(str::to_string),
        ..field(FIELD_ROLE, "Role", FieldKind::Enum(roles.to_vec()))
    }
}

/// The set forms' user and client fields; exactly one of them is filled.
fn principal_fields() -> [Field; 2] {
    let user = Field {
        required: false,
        help: Some(USER_HELP.to_string()),
        ..field(FIELD_USER, "User", FieldKind::String)
    };
    let client = Field {
        required: false,
        mono: true,
        help: Some(CLIENT_HELP.to_string()),
        ..field(FIELD_CLIENT, "Client", FieldKind::String)
    };
    [user, client]
}

/// A row's principal as a confirm names it.
fn holder(p: &Principal) -> String {
    match p.kind {
        PrincipalKind::User => format!("User {}", p.id),
        PrincipalKind::Client => format!("Client {}", p.id),
    }
}

fn form(fields: Vec<Field>, title: String, submit: &str, note: Option<String>, revision: Option<u64>) -> FormSpec {
    FormSpec {
        fields,
        hidden: BTreeMap::new(),
        submit_label: submit.to_string(),
        note,
        revision,
        title: Some(title),
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

fn confirm(title: String, body: String, label: &str) -> ConfirmSpec {
    ConfirmSpec {
        title,
        body,
        tone: ConfirmTone::Danger,
        impact: Vec::new(),
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: label.to_string(),
    }
}

/// The role form over the kind's catalog. Bound to `role` it edits that role: the name is
/// read-only, its actions are picked and the CAS revision is its revision.
pub(crate) fn role_form(catalog: &[String], role: Option<&RoleEntry>) -> FormSpec {
    let kind = FieldKind::Multi(catalog.to_vec());
    let name = Field {
        mono: true,
        readonly: role.is_some(),
        default: role.map(|r| r.name.clone()),
        ..field(FIELD_NAME, "Name", FieldKind::String)
    };
    let actions = Field {
        required: false,
        default: role.map(|r| encode_field(&kind, &FieldValue::Multi(r.actions.clone()))),
        ..field(FIELD_ACTIONS, "Actions", kind)
    };
    match role {
        Some(r) => form(
            vec![name, actions],
            format!("Edit role {}", r.name),
            "Save role",
            None,
            Some(revision(r.revision)),
        ),
        None => form(
            vec![name, actions],
            "Create role".to_string(),
            "Create role",
            None,
            None,
        ),
    }
}

pub(crate) fn role_delete_confirm(role: &str) -> ConfirmSpec {
    confirm(
        format!("Delete role {role}?"),
        "A role a grant or a global role holds, or the creator role, cannot be deleted.".to_string(),
        "Delete role",
    )
}

/// The creator role form: the kind's roles, the current creator role picked, the CAS revision
/// the kind's.
pub(crate) fn creator_form(roles: &[String], kind: Option<&KindRow>) -> FormSpec {
    form(
        vec![role_field(roles, kind.map(|k| k.creator_role.as_str()))],
        "Creator role".to_string(),
        "Set creator role",
        Some("The role a module's creator grant gives on a new resource.".to_string()),
        kind.map(|k| revision(k.revision)),
    )
}

pub(crate) fn global_form(roles: &[String]) -> FormSpec {
    let [user, client] = principal_fields();
    form(
        vec![user, client, role_field(roles, None)],
        "Set a global role".to_string(),
        "Set role",
        Some("Replaces the user's or client's global role on this kind.".to_string()),
        None,
    )
}

/// `holder` is the row's principal as [`holder`] names it.
pub(crate) fn change_form(roles: &[String], role: Option<&str>, holder: &str) -> FormSpec {
    form(
        vec![role_field(roles, role)],
        format!("Change the global role of {holder}"),
        "Change role",
        None,
        None,
    )
}

/// `holder` is the row's principal as [`holder`] names it.
pub(crate) fn clear_confirm(role: &str, holder: &str) -> ConfirmSpec {
    confirm(
        format!("Clear global role {role}?"),
        format!("{holder} loses {role} on every resource of this kind; their grants stay."),
        "Clear role",
    )
}

pub(crate) fn grant_form(roles: &[String]) -> FormSpec {
    let resource = Field {
        mono: true,
        ..field(FIELD_RESOURCE, "Resource", FieldKind::String)
    };
    let [user, client] = principal_fields();
    form(
        vec![resource, user, client, role_field(roles, None)],
        "Grant a role".to_string(),
        "Grant",
        Some("Replaces the user's or client's role on this resource.".to_string()),
        None,
    )
}

/// `holder` is the row's principal as [`holder`] names it.
pub(crate) fn revoke_confirm(role: &str, holder: &str, resource: &str) -> ConfirmSpec {
    confirm(
        format!("Revoke {role} on {resource}?"),
        format!("{holder} loses {role} on {resource}; a global role still answers."),
        "Revoke",
    )
}

fn action(id: &str, point: ActionPoint, label: &str, icon: &str, order: i32, then: Then) -> ActionDecl {
    ActionDecl {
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
        emphasis: Emphasis::Default,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: true,
    }
}

fn tool(contribution: &str) -> ActionPoint {
    ActionPoint::PanelTool(contribution.to_string())
}

fn on_row(contribution: &str) -> ActionPoint {
    ActionPoint::TableRow(contribution.to_string())
}

/// Every form and confirm is `prepare: true`: its options are the kind's roles and catalog, its
/// text the bound row; the declared spec fixes only the variant.
fn actions() -> Vec<ActionDecl> {
    vec![
        ActionDecl {
            when_empty: true,
            ..action(
                ROLE_CREATE,
                tool(ROLES),
                "Role",
                "plus",
                10,
                Then::Form(role_form(&[], None)),
            )
        },
        action(
            CREATOR_SET,
            tool(ROLES),
            "Creator role…",
            "shield",
            20,
            Then::Form(creator_form(&[], None)),
        ),
        action(
            ROLE_EDIT,
            on_row(ROLES),
            "Edit…",
            "edit",
            10,
            Then::Form(role_form(&[], None)),
        ),
        ActionDecl {
            danger: true,
            ..action(
                ROLE_DELETE,
                on_row(ROLES),
                "Delete…",
                "trash",
                20,
                Then::Confirm(role_delete_confirm("")),
            )
        },
        ActionDecl {
            when_empty: true,
            ..action(
                GLOBAL_SET,
                tool(GLOBAL),
                "Global role",
                "plus",
                10,
                Then::Form(global_form(&[])),
            )
        },
        action(
            GLOBAL_CHANGE,
            on_row(GLOBAL),
            "Change…",
            "edit",
            10,
            Then::Form(change_form(&[], None, "")),
        ),
        ActionDecl {
            danger: true,
            ..action(
                GLOBAL_CLEAR,
                on_row(GLOBAL),
                "Clear…",
                "ban",
                20,
                Then::Confirm(clear_confirm("", "")),
            )
        },
        ActionDecl {
            when_empty: true,
            ..action(
                GRANT_SET,
                tool(GRANTS),
                "Grant",
                "plus",
                10,
                Then::Form(grant_form(&[])),
            )
        },
        ActionDecl {
            danger: true,
            ..action(
                GRANT_REVOKE,
                on_row(GRANTS),
                "Revoke…",
                "ban",
                10,
                Then::Confirm(revoke_confirm("", "", "")),
            )
        },
    ]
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
            contribution(
                GRANTS,
                tab("grants", "Grants", &[PARAM_RESOURCE, PARAM_USER]),
                30,
                "Grants",
            ),
            contribution(
                EFFECTIVE,
                tab("effective", "Effective", &[PARAM_USER, PARAM_RESOURCE]),
                40,
                "Effective access",
            ),
        ],
        actions: actions(),
        search: Vec::new(),
        writes: true,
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
        if !controlplane::input_within_cap(&req.input) {
            return Err(Error::invalid(format!(
                "an input value is longer than {} bytes",
                controlplane::MAX_INPUT_VALUE_BYTES
            )));
        }
        match req.action.as_str() {
            ROLE_CREATE => self.create_role(&req).await,
            ROLE_EDIT => self.edit_role(&req).await,
            ROLE_DELETE => self.delete_role(&req).await,
            CREATOR_SET => self.set_creator(&req).await,
            GLOBAL_SET => self.set_global(&req).await,
            GLOBAL_CHANGE => self.change_global(&req).await,
            GLOBAL_CLEAR => self.clear_global(&req).await,
            GRANT_SET => self.set_grant(&req).await,
            GRANT_REVOKE => self.revoke_grant(&req).await,
            other => Err(Error::not_found(format!("{MODULE} has no action {other:?}"))),
        }
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        let kind = bound_kind(req.entity.as_ref())?;
        let item = req.item.as_deref();
        match req.action.as_str() {
            ROLE_CREATE => Ok(Then::Form(role_form(&self.svc.kind_now(kind).await?.actions, None))),
            ROLE_EDIT => {
                let catalog = self.svc.kind_now(kind).await?.actions;
                let role = self.role(kind, role_item(item)?).await?;
                if role.full_catalog {
                    return Err(Error::invalid(FULL_CATALOG_ROLE));
                }
                Ok(Then::Form(role_form(&catalog, Some(&role))))
            }
            ROLE_DELETE => Ok(Then::Confirm(role_delete_confirm(role_item(item)?))),
            CREATOR_SET => {
                let row = self.svc.kind_now(kind).await?;
                Ok(Then::Form(creator_form(&self.role_names(kind).await?, Some(&row))))
            }
            GLOBAL_SET => Ok(Then::Form(global_form(&self.role_names(kind).await?))),
            GLOBAL_CHANGE => {
                let shown = shown(item, false)?;
                Ok(Then::Form(change_form(
                    &self.role_names(kind).await?,
                    Some(shown.role),
                    &holder(&shown.principal),
                )))
            }
            GLOBAL_CLEAR => {
                let shown = shown(item, false)?;
                Ok(Then::Confirm(clear_confirm(shown.role, &holder(&shown.principal))))
            }
            GRANT_SET => Ok(Then::Form(grant_form(&self.role_names(kind).await?))),
            GRANT_REVOKE => {
                let shown = shown(item, true)?;
                let resource = shown.resource.unwrap_or_default();
                Ok(Then::Confirm(revoke_confirm(
                    shown.role,
                    &holder(&shown.principal),
                    resource,
                )))
            }
            other => Err(Error::not_found(format!("{MODULE} prepares no action {other:?}"))),
        }
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;
