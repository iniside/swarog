//! The `accounts` control-plane provider: the Users page, the `user` entity
//! (header, facts, the Profile & identities tab), the user search, the active-users
//! tile, the nav counter, the operator session revocations, the operator's Create
//! account and Reset password, which reveal a generated password once, and the OIDC clients
//! page with its Create client, Device code lifetime and Delete client.

use std::collections::BTreeMap;
use std::sync::Arc;

use accountsapi::{grant_types, scopes, SWAROG_AUDIENCE};
use async_trait::async_trait;
use controlplane::{decode_field, duration_secs, encode_field, order, FieldValue};
use controlplane::{
    fake_hash, ActionDecl, ActionPoint, Align, Cell, CellKind, Column, ConfirmSpec, ConfirmTone, ContributionDecl,
    DataTable, Emphasis, EntityHeader, EntityKindDecl, EntityRef, Field, FieldKind, FilterDef, FilterKind, FormSpec,
    InvokeCall, InvokeOutcome, KpiTile, Layout, Link, Manifest, NavEntry, Noun, PageDecl, PageInfo, Palette, PanelBody,
    PanelQuery, Point, PrepareCall, Primitive, PropertyList, Provider, ReasonReq, Role, Row, SearchDecl, SearchHit,
    SearchQuery, SecretReveal, SortDir, Then, Tone, DEFAULT_PANEL_DEADLINE_MS, DEFAULT_SEARCH_DEADLINE_MS,
};
use opsapi::Error;

use crate::admin_client_label::client_labels;
use crate::clients::{
    device_code_ttl_bounds, device_code_ttl_within, lifetime, ClientField, ClientRefusal, ClientRow, NewClientSpec,
    DEFAULT_DEVICE_CODE_TTL_SECS, DEFAULT_GRANTS, MAX_DEVICE_CODE_TTL_SECS, MIN_DEVICE_CODE_TTL_SECS,
};
use crate::service_customer::is_email;
use crate::signing_keys::{KeyRow, RotateRefusal, KEYS_SHOWN, PUBLISH_WINDOW, RETIRE_AFTER};

use crate::providers::{EPIC, GOOGLE, GUEST, PASSWORD};
use crate::store::{
    render_handle, AccountState, FamilyRow, IdentityRow, Suspender, UserListRow, UserListing, SUSPENDED_BY_OPERATOR,
};
use crate::web::session::BrowserSessionRow;
use crate::{
    display_name_within_cap, email_within_cap, normalize_email, PasswordRefusal, PasswordReset, Service,
    MAX_EMAIL_BYTES,
};

const MODULE: &str = "accounts";
const PAGE: &str = "users";
const KIND: &str = "user";
const TAB: &str = "profile";

const NAV_USERS: &str = "nav.users";
const TILE_ACTIVE: &str = "tile.active";
const USERS: &str = "users";
const HEADER: &str = "header";
const FACT_ID: &str = "fact.id";
const FACT_JOINED: &str = "fact.joined";
const FACT_PARENT: &str = "fact.parent";
const FACT_SUSPENDED: &str = "fact.suspended";
const AGENTS: &str = "agents";
const AGENTS_COUNT: &str = "tab.agents-count";
const PROFILE: &str = "profile";
const IDENTITIES: &str = "identities";
const SESSIONS: &str = "sessions";
const LABEL: &str = "label";
const LABEL_CLIENT: &str = "label.client";

const SUSPEND: &str = "suspend";
const CREATE_AGENT: &str = "create-agent";
const DELETE_ACCOUNT: &str = "delete-account";
const SUSPEND_HEADER: &str = "suspend-header";
const ENABLE: &str = "enable";
const ENABLE_HEADER: &str = "enable-header";
pub(crate) const REVOKE_ALL: &str = "revoke-all";
pub(crate) const REVOKE_SESSION: &str = "revoke-session";
pub(crate) const CREATE_ACCOUNT: &str = "create-account";
pub(crate) const RESET_PASSWORD: &str = "reset-password";
pub(crate) const CREATE_CLIENT: &str = "create-client";
pub(crate) const DELETE_CLIENT: &str = "delete-client";
pub(crate) const ROTATE_SIGNING_KEY: &str = "rotate-signing-key";
pub(crate) const SET_DEVICE_CODE_TTL: &str = "device-code-ttl";

/// The OIDC clients page, its table and the client entity its rows bind.
pub(crate) const CLIENTS_PAGE: &str = "clients";
pub(crate) const CLIENTS: &str = "clients";
/// The signing keys panel under the clients table.
pub(crate) const SIGNING_KEYS: &str = "signing-keys";
const CLIENT_KIND: &str = "oidc_client";

/// Create client's fields; its display name is [`FIELD_DISPLAY_NAME`].
pub(crate) const FIELD_GRANTS: &str = "grant_types";
pub(crate) const FIELD_CONFIDENTIAL: &str = "confidential";
pub(crate) const FIELD_AUDIENCE: &str = "audience";
pub(crate) const FIELD_DEFAULT_AUDIENCE: &str = "default_audience";
pub(crate) const FIELD_REDIRECT_URIS: &str = "redirect_uris";
pub(crate) const FIELD_ROOT_DOMAINS: &str = "root_domains";
pub(crate) const FIELD_SCOPES: &str = "scopes";
pub(crate) const FIELD_DEVICE_CODE_TTL: &str = "device_code_ttl";

/// Create account's form fields.
pub(crate) const FIELD_EMAIL: &str = "email";
pub(crate) const FIELD_DISPLAY_NAME: &str = "display_name";

/// Where an operator-created account signs in, named in the reveal.
const SIGN_IN_PATH: &str = "/accounts/oidc/login";

/// The users table's filter keys in `PanelQuery::params`.
const FILTER_KIND: &str = "kind";
const FILTER_STATUS: &str = "status";
const FILTER_PROVIDER: &str = "provider";

/// An account is a user or an agent; operators live in `admin.users`, not here.
const ACCOUNT_KIND: &str = "user";
const AGENT_KIND: &str = "agent";
/// An account is active or suspended (its own suspension, or its parent's).
const STATUS_ACTIVE: &str = "active";
const STATUS_SUSPENDED: &str = "suspended";

fn kind_of(state: &AccountState) -> &'static str {
    if state.is_agent() {
        AGENT_KIND
    } else {
        ACCOUNT_KIND
    }
}

/// The Agents table's Status cell: the badge, and while suspended who holds it, as the mockup
/// draws it ("operator", "parent", with " (parent suspended)" when its parent's row is the cause).
fn agent_status_cell(state: &AccountState) -> Cell {
    let badge = text(CellKind::Badge, status_of(state));
    if !state.suspended() {
        return badge;
    }
    let who = match holder(state) {
        Some(Holder::Operator(_)) => "operator",
        _ => "parent",
    };
    let note = if state.parent_suspension.is_some() {
        format!("{who} (parent suspended)")
    } else {
        who.to_string()
    };
    Cell {
        row: true,
        more: vec![text(CellKind::Muted, note)],
        ..badge
    }
}

fn status_of(state: &AccountState) -> &'static str {
    if state.suspended() {
        STATUS_SUSPENDED
    } else {
        STATUS_ACTIVE
    }
}

/// Who holds an account's suspension, its own row decoded by [`Suspender::of`].
enum Holder {
    /// The operator's login, `None` when the stored value names none.
    Operator(Option<String>),
    /// The parent disabled the agent (`own`), or the parent's own suspension covers it.
    Parent { own: bool },
}

fn holder(state: &AccountState) -> Option<Holder> {
    match (&state.own_suspension, &state.parent_suspension) {
        (Some(own), _) => Some(match Suspender::of(own) {
            Suspender::Operator(login) => Holder::Operator(login),
            Suspender::Parent => Holder::Parent { own: true },
        }),
        (None, Some(_)) => Some(Holder::Parent { own: false }),
        (None, None) => None,
    }
}

/// Who suspended the account, `None` while it is active: an operator by login, or its parent.
fn suspended_by(state: &AccountState) -> Option<String> {
    holder(state).map(|h| match h {
        Holder::Operator(Some(login)) => format!("operator {login}"),
        Holder::Operator(None) => "operator".to_string(),
        Holder::Parent { own: true } => "parent".to_string(),
        Holder::Parent { own: false } => "parent (its parent is suspended)".to_string(),
    })
}

const PAGE_SIZE: usize = 25;
/// The most live sessions, refresh families and browser sessions together, the Active
/// sessions panel lists; its meta counts them all.
const SESSIONS_SHOWN: i64 = 50;
/// The longest table search the provider runs; a longer one is refused before any statement.
const MAX_NEEDLE_BYTES: usize = 256;

/// The provider filter's options: every provider an identity can carry.
const PROVIDERS: [&str; 4] = [GUEST, PASSWORD, EPIC, GOOGLE];

/// The length of the canonical uuid spelling, hyphens included.
pub(crate) const UUID_BYTES: usize = 36;

/// The largest cursor µs `store::users_page` compares exactly: its
/// `$7 * interval '1 microsecond'` multiplies through float8, exact up to 2^53, which is
/// mid-2255 after the epoch.
const MAX_CURSOR_MICROS: i64 = 1 << 53;

pub(crate) struct AccountsAdmin {
    svc: Arc<Service>,
}

impl AccountsAdmin {
    pub(crate) fn new(svc: Arc<Service>) -> AccountsAdmin {
        AccountsAdmin { svc }
    }
}

fn internal(e: sqlx::Error) -> Error {
    Error::internal(e.to_string())
}

fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == UUID_BYTES
        && bytes.iter().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// The user an action is bound to: its entity, a uuid-shaped `user` ref, checked
/// before any statement.
fn bound_user(entity: Option<&EntityRef>) -> Result<&str, Error> {
    match entity {
        Some(e) if e.kind == KIND && is_uuid(&e.id) => Ok(&e.id),
        Some(e) if e.kind == KIND => Err(Error::invalid("accounts: malformed user id")),
        _ => Err(Error::invalid("accounts: this action needs a user")),
    }
}

fn done(message: &str) -> InvokeOutcome {
    InvokeOutcome::Ok {
        message: message.to_string(),
        reveal: None,
        redirect: None,
    }
}

fn field_error(key: &str, msg: impl Into<String>) -> InvokeOutcome {
    InvokeOutcome::FieldErrors(BTreeMap::from([(key.to_string(), msg.into())]))
}

/// The values picked in the Multi field `key`, none when absent or empty; a malformed pick is
/// the reason to answer on that field.
fn picked(req: &InvokeCall, key: &str, kind: &FieldKind) -> Result<Vec<String>, String> {
    match req.input.get(key).map(String::as_str) {
        None | Some("") => Ok(Vec::new()),
        Some(raw) => match decode_field(kind, raw) {
            Ok(FieldValue::Multi(picked)) => Ok(picked),
            Ok(_) => Ok(Vec::new()),
            Err(e) => Err(e.reason),
        },
    }
}

/// A password shown once in the portal's reveal modal.
fn password_reveal(label: String, password: String, extra: String) -> InvokeOutcome {
    InvokeOutcome::Ok {
        message: String::new(),
        reveal: Some(Box::new(SecretReveal {
            label,
            value: password,
            hint: None,
            expires_at: None,
            extra: Some(extra),
        })),
        redirect: None,
    }
}

fn form_field(key: &str, label: &str, help: &str, placeholder: &str, mono: bool) -> Field {
    Field {
        key: key.to_string(),
        label: label.to_string(),
        kind: FieldKind::String,
        required: true,
        help: Some(help.to_string()),
        default: None,
        readonly: false,
        mono,
        placeholder: Some(placeholder.to_string()),
    }
}

/// Create account's form: the sign-in email and the display name; the password is generated.
pub(crate) fn create_form() -> FormSpec {
    FormSpec {
        fields: vec![
            form_field(
                FIELD_EMAIL,
                "Email",
                "The sign-in name; letter case is ignored.",
                "name@studio.example",
                true,
            ),
            form_field(
                FIELD_DISPLAY_NAME,
                "Display name",
                "Shown with a #1234 discriminator.",
                "Ada",
                false,
            ),
        ],
        hidden: BTreeMap::new(),
        submit_label: "Create account".to_string(),
        note: Some("A random password is generated and shown once after creation.".to_string()),
        revision: None,
        title: Some("Create account".to_string()),
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

/// `"<created_at µs>.<id>"` of the last row shown.
fn cursor_of(row: &UserListRow) -> String {
    format!("{}.{}", row.created_at_micros, row.id)
}

/// A hand-edited cursor is `Invalid` here, never a database error from the page query.
fn parse_cursor(raw: &str) -> Result<(i64, &str), Error> {
    let invalid = || Error::invalid("accounts: the page cursor is malformed");
    let (micros, id) = raw.split_once('.').ok_or_else(invalid)?;
    if micros.is_empty() || !micros.bytes().all(|b| b.is_ascii_digit()) || !is_uuid(id) {
        return Err(invalid());
    }
    let micros: i64 = micros.parse().map_err(|_| invalid())?;
    if micros > MAX_CURSOR_MICROS {
        return Err(invalid());
    }
    Ok((micros, id))
}

/// `"in 40 min"`, `"in 6 h"` or `"in 29 d"`.
fn expires_in(secs: i64) -> String {
    match secs.max(0) {
        s if s < 3_600 => format!("in {} min", s / 60),
        s if s < 86_400 => format!("in {} h", s / 3_600),
        s => format!("in {} d", s / 86_400),
    }
}

/// A provider subject shown only as its first and last four characters: a `dev` subject
/// is the user's email.
fn mask(subject: &str) -> String {
    let chars: Vec<char> = subject.chars().collect();
    if chars.len() <= 8 {
        return "…".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

fn thousands(n: i64) -> String {
    let digits = n.max(0).to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// FAKE: a Sessions panel row carries no address; it hashes the family id, never the token,
// into the documentation ranges (RFC 5737).
fn fake_ip(family_id: &str) -> String {
    let hash = fake_hash("ip", family_id);
    let net = if hash & 1 == 0 { "198.51.100" } else { "203.0.113" };
    format!("{net}.{}", (hash >> 8) % 254 + 1)
}

pub(crate) fn text(kind: CellKind, value: impl Into<String>) -> Cell {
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

/// The client an action is bound to: its entity, a `oidc_client` ref within the id cap,
/// checked before any statement.
fn bound_client(entity: Option<&EntityRef>) -> Result<&str, Error> {
    match entity {
        Some(e) if e.kind == CLIENT_KIND && !e.id.is_empty() && e.id.len() <= accountsapi::MAX_CLIENT_ID_BYTES => {
            Ok(&e.id)
        }
        Some(e) if e.kind == CLIENT_KIND => Err(Error::invalid("accounts: malformed client id")),
        _ => Err(Error::invalid("accounts: this action needs a client")),
    }
}

fn no_client(id: &str) -> Error {
    Error::not_found(format!("accounts: no client {id}"))
}

fn grants_kind() -> FieldKind {
    FieldKind::Multi(grant_types::ALL.map(String::from).to_vec())
}

fn scopes_kind() -> FieldKind {
    FieldKind::Multi(scopes::ALL.map(String::from).to_vec())
}

fn optional_field(key: &str, label: &str, kind: FieldKind, help: &str, placeholder: Option<&str>) -> Field {
    Field {
        kind,
        required: false,
        placeholder: placeholder.map(String::from),
        ..form_field(key, label, help, "", true)
    }
}

/// The seconds of a Duration field value when they are within the device code lifetime bounds.
fn parse_device_code_ttl(raw: &str) -> Result<i32, String> {
    decode_field(&FieldKind::Duration, raw).map_err(|e| e.reason)?;
    match duration_secs(raw).ok().and_then(|s| i32::try_from(s).ok()) {
        Some(s) if device_code_ttl_within(s) => Ok(s),
        _ => Err(device_code_ttl_bounds()),
    }
}

fn client_field_key(field: ClientField) -> &'static str {
    match field {
        ClientField::DisplayName => FIELD_DISPLAY_NAME,
        ClientField::Grants => FIELD_GRANTS,
        ClientField::Audience => FIELD_AUDIENCE,
        ClientField::DefaultAudience => FIELD_DEFAULT_AUDIENCE,
        ClientField::RedirectUris => FIELD_REDIRECT_URIS,
        ClientField::RootDomains => FIELD_ROOT_DOMAINS,
        ClientField::Scopes => FIELD_SCOPES,
        ClientField::DeviceCodeTtl => FIELD_DEVICE_CODE_TTL,
    }
}

fn device_code_ttl_help() -> String {
    format!(
        "How long a device code lives, from {} to {}.",
        lifetime(MIN_DEVICE_CODE_TTL_SECS),
        lifetime(MAX_DEVICE_CODE_TTL_SECS)
    )
}

/// The Device code lifetime form; `prepare` titles it with the client and fills its lifetime.
pub(crate) fn device_code_ttl_form(title: String, current: Option<i32>) -> FormSpec {
    let help = device_code_ttl_help();
    let placeholder = lifetime(DEFAULT_DEVICE_CODE_TTL_SECS);
    let field = Field {
        kind: FieldKind::Duration,
        default: current.map(lifetime),
        ..form_field(FIELD_DEVICE_CODE_TTL, "Device code lifetime", &help, &placeholder, true)
    };
    FormSpec {
        fields: vec![field],
        hidden: BTreeMap::new(),
        submit_label: "Save".to_string(),
        note: None,
        revision: None,
        title: Some(title),
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

/// Create client's form: the display name, public or confidential, the grant types with
/// [`DEFAULT_GRANTS`] picked, the audience, the default audience, redirect URIs, root domains,
/// scopes and the device code lifetime; the id is generated.
pub(crate) fn create_client_form() -> FormSpec {
    let kind = grants_kind();
    let defaults = FieldValue::Multi(DEFAULT_GRANTS.map(String::from).to_vec());
    let grants = Field {
        kind: kind.clone(),
        default: Some(encode_field(&kind, &defaults)),
        placeholder: None,
        ..form_field(
            FIELD_GRANTS,
            "Grant types",
            "The ways a token may be minted for this client.",
            "",
            true,
        )
    };
    let confidential = Field {
        default: Some(encode_field(&FieldKind::Bool, &FieldValue::Bool(false))),
        mono: false,
        ..optional_field(
            FIELD_CONFIDENTIAL,
            "Confidential",
            FieldKind::Bool,
            "A confidential client gets a secret, shown once, and may hold only authorization_code, \
             refresh_token, token-exchange and client_credentials.",
            None,
        )
    };
    FormSpec {
        fields: vec![
            form_field(
                FIELD_DISPLAY_NAME,
                "Display name",
                "Shown to operators.",
                "Game client",
                false,
            ),
            confidential,
            grants,
            optional_field(
                FIELD_AUDIENCE,
                "Audience",
                FieldKind::String,
                "The aud of its tokens; empty means swarog.",
                Some(SWAROG_AUDIENCE),
            ),
            optional_field(
                FIELD_DEFAULT_AUDIENCE,
                "Default audience",
                FieldKind::String,
                "client_credentials only: the resource server audience a request naming no resource or \
                 audience gets.",
                None,
            ),
            optional_field(
                FIELD_REDIRECT_URIS,
                "Redirect URIs",
                FieldKind::Text,
                "One per line: absolute https, or http on a loopback host, with no fragment. \
                 authorization_code needs one.",
                None,
            ),
            optional_field(
                FIELD_ROOT_DOMAINS,
                "Root domains",
                FieldKind::Text,
                "One per line: lowercase DNS names, sent in the token's root_domains claim.",
                None,
            ),
            optional_field(
                FIELD_SCOPES,
                "Scopes",
                scopes_kind(),
                "The scopes it may ask for.",
                None,
            ),
            optional_field(
                FIELD_DEVICE_CODE_TTL,
                "Device code lifetime",
                FieldKind::Duration,
                &format!(
                    "{} Empty means {}.",
                    device_code_ttl_help(),
                    lifetime(DEFAULT_DEVICE_CODE_TTL_SECS)
                ),
                Some(lifetime(DEFAULT_DEVICE_CODE_TTL_SECS).as_str()),
            ),
        ],
        hidden: BTreeMap::new(),
        submit_label: "Create client".to_string(),
        note: Some("The client id is generated.".to_string()),
        revision: None,
        title: Some("Create OIDC client".to_string()),
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

/// `delete-client`'s modal; `prepare` names the client and asks for its id.
fn delete_client_spec(title: String, impact: Vec<(String, Cell)>, type_to_confirm: Option<String>) -> ConfirmSpec {
    ConfirmSpec {
        title,
        body: "The client is deleted. This cannot be undone.".to_string(),
        tone: ConfirmTone::Danger,
        impact,
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm,
        confirm_label: "Delete client".to_string(),
    }
}

/// One cell per value, the first carrying the rest; `—` for none.
fn list_cell(kind: CellKind, values: &[String]) -> Cell {
    let mut cells = values.iter().map(|v| text(kind, v.clone()));
    let first = cells.next().unwrap_or_else(|| text(CellKind::Muted, "—"));
    Cell {
        more: cells.collect(),
        ..first
    }
}

fn oidc_client_row(row: &ClientRow) -> Row {
    let kind = if row.confidential { "Confidential" } else { "Public" };
    Row {
        entity: Some(EntityRef {
            kind: CLIENT_KIND.to_string(),
            id: row.client_id.clone(),
        }),
        cells: vec![
            text(CellKind::Strong, row.display_name.clone()),
            text(CellKind::Mono, row.client_id.clone()),
            text(CellKind::Text, kind),
            list_cell(CellKind::Ref, &row.grant_types),
            list_cell(CellKind::Ref, &row.scopes),
            text(CellKind::MonoMuted, row.audience.clone()),
            list_cell(CellKind::MonoMuted, row.default_audience.as_slice()),
            list_cell(CellKind::Mono, &row.redirect_uris),
            list_cell(CellKind::Mono, &row.root_domains),
            text(CellKind::Dim, row.created.clone()),
        ],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

/// The clients table: every client, newest first, with no pager.
pub(crate) fn clients_body(rows: &[ClientRow]) -> PanelBody {
    let table = DataTable {
        columns: vec![
            column("name", "Name", CellKind::Strong),
            column("client_id", "Client id", CellKind::Mono),
            column("type", "Type", CellKind::Text),
            Column {
                wrap: true,
                ..column("grants", "Grant types", CellKind::Ref)
            },
            Column {
                wrap: true,
                ..column("scopes", "Scopes", CellKind::Ref)
            },
            column("audience", "Audience", CellKind::MonoMuted),
            column("default_audience", "Default audience", CellKind::MonoMuted),
            Column {
                wrap: true,
                ..column("redirect_uris", "Redirect URIs", CellKind::Mono)
            },
            Column {
                wrap: true,
                ..column("root_domains", "Root domains", CellKind::Mono)
            },
            column("created", "Created", CellKind::Dim),
        ],
        rows: rows.iter().map(oidc_client_row).collect(),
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
        item_noun: Some(Noun::new("client", "clients")),
    };
    PanelBody {
        meta: Some(rows.len().to_string()),
        ..PanelBody::new(Primitive::DataTable(table))
    }
}

/// The signing keys, newest first, each status a tag: active ok, retiring warn, retired plain.
pub(crate) fn signing_keys_body(rows: &[KeyRow]) -> PanelBody {
    if rows.is_empty() {
        return PanelBody::new(Primitive::Empty {
            title: NO_SIGNING_KEYS.to_string(),
            detail: String::new(),
        });
    }
    let row = |key: &KeyRow| {
        let tone = match key.status.as_str() {
            "active" => Some(Tone::Ok),
            "retiring" => Some(Tone::Warn),
            _ => None,
        };
        Row {
            entity: None,
            cells: vec![
                text(CellKind::Mono, key.kid.clone()),
                Cell {
                    tone,
                    ..text(CellKind::Label, key.status.clone())
                },
                text(CellKind::Dim, key.created.clone()),
            ],
            highlight: false,
            item: None,
            actions: Vec::new(),
        }
    };
    let table = DataTable {
        columns: vec![
            column("kid", "Kid", CellKind::Mono),
            column("status", "Status", CellKind::Label),
            column("created", "Created", CellKind::Dim),
        ],
        rows: rows.iter().map(row).collect(),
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
        item_noun: Some(Noun::new("key", "keys")),
    };
    let meta = if rows.len() as i64 >= KEYS_SHOWN {
        format!("newest {KEYS_SHOWN}")
    } else {
        rows.len().to_string()
    };
    PanelBody {
        meta: Some(meta),
        ..PanelBody::new(Primitive::DataTable(table))
    }
}

/// The signing keys panel's title when the table holds none.
pub(crate) const NO_SIGNING_KEYS: &str = "No signing keys";

fn user_ref(id: &str) -> EntityRef {
    EntityRef {
        kind: KIND.to_string(),
        id: id.to_string(),
    }
}

fn users_page() -> Link {
    Link::Page {
        module: MODULE.to_string(),
        page: PAGE.to_string(),
        params: BTreeMap::new(),
    }
}

/// The identities as one cell: a tag per provider.
fn providers_cell(providers: &[String]) -> Cell {
    let mut tags = providers.iter().map(|p| text(CellKind::Ref, p.clone()));
    match tags.next() {
        Some(first) => Cell {
            more: tags.collect(),
            ..first
        },
        None => text(CellKind::Muted, "—"),
    }
}

fn last_seen(row: &UserListRow) -> String {
    row.last_seen_secs.map_or_else(|| "—".to_string(), controlplane::ago)
}

fn column(key: &str, label: &str, kind: CellKind) -> Column {
    Column {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        sortable: false,
        align: Align::Left,
        sorted: None,
        wrap: false,
    }
}

fn enum_filter(key: &str, label: &str, options: &[&str]) -> FilterDef {
    FilterDef {
        key: key.to_string(),
        label: label.to_string(),
        kind: FilterKind::Enum(options.iter().map(|o| o.to_string()).collect()),
    }
}

/// A small table with no toolbar and no foot.
fn detail_table(columns: Vec<Column>, rows: Vec<Row>) -> DataTable {
    DataTable {
        columns,
        rows,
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
    }
}

fn contribution(
    id: &str,
    point: Point,
    order: i32,
    title: &str,
    icon: &str,
    cache_ttl_s: Option<u32>,
) -> ContributionDecl {
    ContributionDecl {
        id: id.to_string(),
        point,
        order,
        title: title.to_string(),
        icon: icon.to_string(),
        min_role: Role::Viewer,
        cache_ttl_s,
        deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
        readonly: None,
    }
}

fn tab(id: &str, order: i32, title: &str) -> ContributionDecl {
    let point = Point::EntityTab {
        kind: KIND.to_string(),
        tab: TAB.to_string(),
        tab_label: "Profile & identities".to_string(),
        columns: 2,
        params: Vec::new(),
    };
    contribution(id, point, order, title, "", None)
}

/// The Agents tab of a user's page: its own tab, beside Profile & identities.
fn agents_tab() -> ContributionDecl {
    let point = Point::EntityTab {
        kind: KIND.to_string(),
        tab: AGENTS.to_string(),
        tab_label: "Agents".to_string(),
        columns: 1,
        params: Vec::new(),
    };
    contribution(AGENTS, point, order::user_tab::ACCOUNTS_AGENTS, "Agents", "", None)
}

/// `suspend`'s modal; `prepare` names the account and the agents suspended with it.
fn suspend_spec(title: String, impact: Vec<(String, Cell)>) -> ConfirmSpec {
    ConfirmSpec {
        title,
        body: "The account is signed out everywhere and cannot sign in until enabled; its agents \
               are refused with it. Game data is kept."
            .to_string(),
        tone: ConfirmTone::Warn,
        impact,
        reason: ReasonReq::Optional,
        reason_hint: Some("e.g. offboarding, chargeback, CS ticket #".to_string()),
        type_to_confirm: None,
        confirm_label: "Suspend".to_string(),
    }
}

/// `enable`'s modal; `prepare` names the account, who suspended it and the agents it frees.
fn enable_spec(title: String, impact: Vec<(String, Cell)>) -> ConfirmSpec {
    ConfirmSpec {
        title,
        body: "The account can sign in again. An agent whose parent is suspended stays refused until \
               the parent is enabled."
            .to_string(),
        tone: ConfirmTone::Info,
        impact,
        reason: ReasonReq::Optional,
        reason_hint: Some("e.g. appeal accepted, CS ticket #".to_string()),
        type_to_confirm: None,
        confirm_label: "Enable".to_string(),
    }
}

/// An action no module function backs yet: rendered disabled, never invoked.
fn not_implemented(
    id: &str,
    point: ActionPoint,
    label: &str,
    icon: &str,
    order: i32,
    danger: bool,
    emphasis: Emphasis,
) -> ActionDecl {
    ActionDecl {
        id: id.to_string(),
        point,
        label: label.to_string(),
        icon: icon.to_string(),
        order,
        danger,
        multi: false,
        min_role: Role::Operator,
        then: Then::Invoke,
        implemented: false,
        emphasis,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: false,
    }
}

/// `revoke-all`'s modal; `prepare` names the user and counts the live sessions.
fn revoke_all_spec(title: String, impact: Vec<(String, Cell)>) -> ConfirmSpec {
    ConfirmSpec {
        title,
        body: "The user is signed out on every device and must log in again.".to_string(),
        tone: ConfirmTone::Danger,
        impact,
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: "Revoke all".to_string(),
    }
}

/// `rotate-signing-key`'s modal; both spans come from the rotation's own constants.
fn rotate_signing_key_spec() -> ConfirmSpec {
    ConfirmSpec {
        title: "Rotate the signing key?".to_string(),
        body: format!(
            "A new key is published now and signs tokens once it is {} old; the current key signs \
             until then. The current key is retired on the first prune at least {} after the \
             rotation, once every token it signed has expired.",
            span(PUBLISH_WINDOW),
            span(RETIRE_AFTER)
        ),
        tone: ConfirmTone::Danger,
        impact: Vec::new(),
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: "Rotate".to_string(),
    }
}

/// `d` in whole minutes and the seconds left over: `2 min 30 s`, `20 min`, `45 s`.
fn span(d: std::time::Duration) -> String {
    match (d.as_secs() / 60, d.as_secs() % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

/// `reset-password`'s modal; `prepare` names the user and the emails it signs in with.
fn reset_password_spec(title: String, impact: Vec<(String, Cell)>) -> ConfirmSpec {
    ConfirmSpec {
        title,
        body: "A new random password is generated and shown once. The user is signed out on \
               every device and in the browser."
            .to_string(),
        tone: ConfirmTone::Danger,
        impact,
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: "Reset password".to_string(),
    }
}

/// An action `invoke` runs; a Confirm asks `prepare` for its modal.
fn implemented(id: &str, point: ActionPoint, label: &str, danger: bool, emphasis: Emphasis, then: Then) -> ActionDecl {
    ActionDecl {
        prepare: matches!(then, Then::Confirm(_)),
        then,
        implemented: true,
        ..not_implemented(id, point, label, "", 10, danger, emphasis)
    }
}

fn manifest() -> Manifest {
    let row = || ActionPoint::RowAction(KIND.to_string());
    let tool = |c: &str| ActionPoint::PanelTool(c.to_string());
    let table_row = |c: &str| ActionPoint::TableRow(c.to_string());
    let (plain, ghost) = (Emphasis::Default, Emphasis::Ghost);
    Manifest {
        module: MODULE.to_string(),
        sections: Vec::new(),
        entries: vec![
            NavEntry {
                section: "users".to_string(),
                id: PAGE.to_string(),
                label: "Users".to_string(),
                icon: "users".to_string(),
                order: 10,
                page: PAGE.to_string(),
                counter: Some(NAV_USERS.to_string()),
            },
            NavEntry {
                section: "platform".to_string(),
                id: CLIENTS_PAGE.to_string(),
                label: "OIDC clients".to_string(),
                icon: "lock".to_string(),
                order: order::platform_nav::ACCOUNTS_CLIENTS,
                page: CLIENTS_PAGE.to_string(),
                counter: None,
            },
        ],
        pages: vec![
            PageDecl {
                id: PAGE.to_string(),
                title: "Users".to_string(),
                subtitle: "Staff and users share one account space; Lore access is a role on the \
                           account."
                    .to_string(),
                head_actions: vec![CREATE_ACCOUNT.to_string()],
                tiles: Vec::new(),
                layout: Layout::Stack(vec![USERS.to_string()]),
                params: [FILTER_KIND, FILTER_STATUS, FILTER_PROVIDER]
                    .map(str::to_string)
                    .to_vec(),
            },
            PageDecl {
                id: CLIENTS_PAGE.to_string(),
                title: "OIDC clients".to_string(),
                subtitle: "The programs users sign in through, each with the grant types it may use.".to_string(),
                head_actions: vec![ROTATE_SIGNING_KEY.to_string(), CREATE_CLIENT.to_string()],
                tiles: Vec::new(),
                layout: Layout::Stack(vec![CLIENTS.to_string(), SIGNING_KEYS.to_string()]),
                params: Vec::new(),
            },
        ],
        entity_kinds: vec![
            EntityKindDecl {
                kind: KIND.to_string(),
                label: "User".to_string(),
                icon: "user".to_string(),
            },
            EntityKindDecl {
                kind: CLIENT_KIND.to_string(),
                label: "OIDC client".to_string(),
                icon: "lock".to_string(),
            },
        ],
        contributions: vec![
            contribution(NAV_USERS, Point::NavCounter, 0, "Users", "users", Some(60)),
            contribution(
                TILE_ACTIVE,
                Point::DashboardTile,
                order::dashboard_tile::ACCOUNTS,
                "Active users (24 h)",
                "",
                Some(60),
            ),
            // Untitled: the mockup's users table has no panel head.
            contribution(USERS, Point::Page(PAGE.to_string()), 10, "", "", None),
            contribution(HEADER, Point::EntityHeader(KIND.to_string()), 0, "User", "user", None),
            contribution(
                FACT_ID,
                Point::EntitySummary(KIND.to_string()),
                order::user_fact::ACCOUNTS_ID,
                "User id",
                "hash",
                None,
            ),
            contribution(
                FACT_JOINED,
                Point::EntitySummary(KIND.to_string()),
                order::user_fact::ACCOUNTS_JOINED,
                "Joined",
                "clock",
                None,
            ),
            contribution(
                FACT_PARENT,
                Point::EntitySummary(KIND.to_string()),
                order::user_fact::ACCOUNTS_PARENT,
                "Agent of",
                "user",
                None,
            ),
            contribution(
                FACT_SUSPENDED,
                Point::EntitySummary(KIND.to_string()),
                order::user_fact::ACCOUNTS_SUSPENDED,
                "Suspended",
                "ban",
                None,
            ),
            agents_tab(),
            contribution(
                AGENTS_COUNT,
                Point::EntityTabCount {
                    kind: KIND.to_string(),
                    tab: AGENTS.to_string(),
                },
                0,
                "Agents",
                "",
                None,
            ),
            tab(PROFILE, order::user_tab::ACCOUNTS_PROFILE, "Profile"),
            tab(IDENTITIES, order::user_tab::ACCOUNTS_IDENTITIES, "Linked identities"),
            tab(SESSIONS, order::user_tab::ACCOUNTS_SESSIONS, "Active sessions"),
            contribution(
                LABEL,
                Point::EntityLabel { kind: KIND.to_string() },
                0,
                "User",
                "",
                None,
            ),
            contribution(
                LABEL_CLIENT,
                Point::EntityLabel {
                    kind: CLIENT_KIND.to_string(),
                },
                0,
                "OIDC client",
                "",
                None,
            ),
            contribution(CLIENTS, Point::Page(CLIENTS_PAGE.to_string()), 10, "Clients", "", None),
            contribution(
                SIGNING_KEYS,
                Point::Page(CLIENTS_PAGE.to_string()),
                20,
                "Signing keys",
                "",
                None,
            ),
        ],
        actions: vec![
            ActionDecl {
                icon: "plus".to_string(),
                prepare: true,
                ..implemented(
                    CREATE_ACCOUNT,
                    ActionPoint::PageHead(PAGE.to_string()),
                    "Create account",
                    false,
                    Emphasis::Primary,
                    Then::Form(create_form()),
                )
            },
            ActionDecl {
                icon: "key".to_string(),
                order: order::user_row_action::ACCOUNTS_RESET_PASSWORD,
                ..implemented(
                    RESET_PASSWORD,
                    row(),
                    "Reset password…",
                    true,
                    plain,
                    Then::Confirm(reset_password_spec("Reset password?".to_string(), Vec::new())),
                )
            },
            // The portal cannot show an action by state: both Suspend and Enable are declared,
            // and the one that does not apply answers NoOp.
            ActionDecl {
                icon: "ban".to_string(),
                order: order::user_row_action::ACCOUNTS_SUSPEND,
                ..implemented(
                    SUSPEND,
                    row(),
                    "Suspend account…",
                    false,
                    plain,
                    Then::Confirm(suspend_spec("Suspend the account?".to_string(), Vec::new())),
                )
            },
            ActionDecl {
                icon: "check".to_string(),
                order: order::user_row_action::ACCOUNTS_ENABLE,
                ..implemented(
                    ENABLE,
                    row(),
                    "Enable account…",
                    false,
                    plain,
                    Then::Confirm(enable_spec("Enable the account?".to_string(), Vec::new())),
                )
            },
            // The mockup draws the button but no operator path creates an agent yet.
            ActionDecl {
                when_empty: true,
                ..not_implemented(
                    CREATE_AGENT,
                    ActionPoint::PanelTool(AGENTS.to_string()),
                    "Create agent…",
                    "plus",
                    10,
                    false,
                    plain,
                )
            },
            // NEW: deletion is the user's own two-step flow, with no operator path.
            not_implemented(
                DELETE_ACCOUNT,
                row(),
                "Delete account…",
                "trash",
                order::user_row_action::ACCOUNTS_DELETE,
                true,
                plain,
            ),
            ActionDecl {
                icon: "ban".to_string(),
                order: order::user_header_action::ACCOUNTS_SUSPEND,
                ..implemented(
                    SUSPEND_HEADER,
                    ActionPoint::HeaderAction(KIND.to_string()),
                    "Suspend",
                    true,
                    plain,
                    Then::Confirm(suspend_spec("Suspend the account?".to_string(), Vec::new())),
                )
            },
            ActionDecl {
                icon: "check".to_string(),
                order: order::user_header_action::ACCOUNTS_ENABLE,
                ..implemented(
                    ENABLE_HEADER,
                    ActionPoint::HeaderAction(KIND.to_string()),
                    "Enable",
                    false,
                    plain,
                    Then::Confirm(enable_spec("Enable the account?".to_string(), Vec::new())),
                )
            },
            implemented(
                REVOKE_ALL,
                tool(SESSIONS),
                "Revoke all",
                true,
                plain,
                Then::Confirm(revoke_all_spec("Revoke all sessions?".to_string(), Vec::new())),
            ),
            implemented(
                REVOKE_SESSION,
                table_row(SESSIONS),
                "Revoke",
                false,
                ghost,
                Then::Invoke,
            ),
            ActionDecl {
                icon: "plus".to_string(),
                ..implemented(
                    CREATE_CLIENT,
                    ActionPoint::PageHead(CLIENTS_PAGE.to_string()),
                    "Create client",
                    false,
                    Emphasis::Primary,
                    Then::Form(create_client_form()),
                )
            },
            // The modal is static, so nothing to prepare.
            ActionDecl {
                prepare: false,
                ..implemented(
                    ROTATE_SIGNING_KEY,
                    ActionPoint::PageHead(CLIENTS_PAGE.to_string()),
                    "Rotate signing key",
                    true,
                    plain,
                    Then::Confirm(rotate_signing_key_spec()),
                )
            },
            ActionDecl {
                icon: "clock".to_string(),
                order: 5,
                prepare: true,
                ..implemented(
                    SET_DEVICE_CODE_TTL,
                    ActionPoint::RowAction(CLIENT_KIND.to_string()),
                    "Device code lifetime…",
                    false,
                    plain,
                    Then::Form(device_code_ttl_form("Device code lifetime".to_string(), None)),
                )
            },
            ActionDecl {
                icon: "trash".to_string(),
                ..implemented(
                    DELETE_CLIENT,
                    ActionPoint::RowAction(CLIENT_KIND.to_string()),
                    "Delete client…",
                    true,
                    plain,
                    Then::Confirm(delete_client_spec("Delete client?".to_string(), Vec::new(), None)),
                )
            },
        ],
        search: vec![SearchDecl {
            kind: KIND.to_string(),
            label: "Users".to_string(),
            icon: "user".to_string(),
            deadline_ms: DEFAULT_SEARCH_DEADLINE_MS,
        }],
        writes: true,
    }
}

/// The entity id of a user panel's request.
fn user_id(req: &PanelQuery) -> Result<&str, Error> {
    match &req.entity {
        Some(entity) if entity.kind == KIND => Ok(&entity.id),
        _ => Err(Error::invalid("accounts: this panel needs a user")),
    }
}

impl AccountsAdmin {
    async fn user(&self, req: &PanelQuery) -> Result<UserListRow, Error> {
        let id = user_id(req)?;
        self.svc
            .store
            .user_row(id)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::not_found(format!("accounts: no user {id}")))
    }

    async fn user_by_id(&self, id: &str) -> Result<UserListRow, Error> {
        self.svc
            .store
            .user_row(id)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::not_found(format!("accounts: no user {id}")))
    }

    /// The [`AccountState`] of one existing user.
    async fn state(&self, id: &str) -> Result<AccountState, Error> {
        let states = self
            .svc
            .store
            .account_states(&[id.to_string()])
            .await
            .map_err(internal)?;
        states
            .get(id)
            .cloned()
            .ok_or_else(|| Error::not_found(format!("accounts: no user {id}")))
    }

    /// The "Agent of <parent>" fact; empty for a user.
    async fn fact_parent(&self, req: &PanelQuery) -> Result<Primitive, Error> {
        let state = self.state(user_id(req)?).await?;
        Ok(match state.parent {
            Some((id, handle)) => Primitive::Cell(Cell {
                link: Some(Link::Entity(user_ref(&id))),
                ..text(CellKind::User, handle)
            }),
            None => Primitive::Empty {
                title: String::new(),
                detail: String::new(),
            },
        })
    }

    /// "Suspended by <who>"; empty while the account is active.
    async fn fact_suspended(&self, req: &PanelQuery) -> Result<Primitive, Error> {
        let state = self.state(user_id(req)?).await?;
        Ok(match suspended_by(&state) {
            Some(by) => Primitive::Cell(text(CellKind::Text, format!("suspended by {by}"))),
            None => Primitive::Empty {
                title: String::new(),
                detail: String::new(),
            },
        })
    }

    /// The Agents tab's count: the user's agents, 0 for an agent (it owns none), so the count
    /// always draws.
    async fn agents_count(&self, req: &PanelQuery) -> Result<Primitive, Error> {
        let id = user_id(req)?;
        let store = &self.svc.store;
        let mut conn = store.pool.acquire().await.map_err(internal)?;
        let agents = store.agents_of_tx(&mut conn, id).await.map_err(internal)?;
        Ok(Primitive::Cell(text(CellKind::Number, agents.len().to_string())))
    }

    /// The agents of the page's user, with "n of 32" as the meta; a user that is itself an agent
    /// owns none.
    async fn agents_tab(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let id = user_id(req)?;
        let store = &self.svc.store;
        let mut conn = store.pool.acquire().await.map_err(internal)?;
        let agents = store.agents_of_tx(&mut conn, id).await.map_err(internal)?;
        drop(conn);
        let ids: Vec<String> = agents.iter().map(|a| a.id.clone()).collect();
        let states = store.account_states(&ids).await.map_err(internal)?;
        if agents.is_empty() {
            let empty = Primitive::Empty {
                title: "No agents".to_string(),
                detail: "This user has not created an agent account.".to_string(),
            };
            let meta = format!("0 of {}", accountsapi::MAX_AGENTS_PER_PARENT);
            return Ok(PanelBody {
                meta: Some(meta),
                ..PanelBody::new(empty)
            });
        }
        let rows: Vec<Row> = agents
            .iter()
            .map(|a| {
                let state = states.get(&a.id).cloned().unwrap_or_default();
                let agent = Cell {
                    link: Some(Link::Entity(user_ref(&a.id))),
                    ..text(CellKind::User, a.display_name.clone())
                };
                Row {
                    entity: Some(user_ref(&a.id)),
                    cells: vec![
                        agent,
                        text(CellKind::Mono, a.handle.clone()),
                        text(CellKind::Muted, a.created_at.clone()),
                        agent_status_cell(&state),
                        Cell {
                            link: Some(Link::Entity(user_ref(&a.id))),
                            ..text(CellKind::Text, "Open user")
                        },
                    ],
                    highlight: false,
                    item: None,
                    actions: Vec::new(),
                }
            })
            .collect();
        let meta = format!("{} of {}", rows.len(), accountsapi::MAX_AGENTS_PER_PARENT);
        let table = DataTable {
            columns: vec![
                column("agent", "Agent", CellKind::User),
                column("handle", "Handle", CellKind::Mono),
                column("created", "Created", CellKind::Muted),
                column("status", "Status", CellKind::Badge),
                column("open", "", CellKind::Text),
            ],
            page: PageInfo {
                next_cursor: None,
                size: rows.len() as u32,
                total: Some(rows.len() as u64),
            },
            rows,
            filters: Vec::new(),
            search_placeholder: None,
            selectable: false,
            list_columns_for: None,
            list_columns_at: 0,
            item_noun: Some(Noun::new("agent", "agents")),
        };
        Ok(PanelBody {
            meta: Some(meta),
            ..PanelBody::new(Primitive::DataTable(table))
        })
    }

    /// Suspends the bound account as `operator:<login>` ([`Service::suspend_user`]); one already
    /// suspended by an operator's row is NoOp.
    async fn suspend(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let user = bound_user(req.entity.as_ref())?;
        let own = self.state(user).await?.own_suspension;
        if own.is_some_and(|by| matches!(Suspender::of(&by), Suspender::Operator(_))) {
            return Ok(InvokeOutcome::NoOp {
                message: "The account is already suspended".to_string(),
            });
        }
        self.svc
            .suspend_user(user, &format!("{SUSPENDED_BY_OPERATOR}{}", req.operator))
            .await?;
        Ok(done("Account suspended"))
    }

    /// Lifts the bound account's own suspension ([`Service::enable_user`]). An active account is
    /// NoOp, and so is an agent held only by its parent's suspension.
    async fn enable(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let user = bound_user(req.entity.as_ref())?;
        let state = self.state(user).await?;
        if state.own_suspension.is_none() {
            let message = if state.parent_suspension.is_some() {
                "The account is suspended through its parent; enable the parent"
            } else {
                "The account is not suspended"
            };
            return Ok(InvokeOutcome::NoOp {
                message: message.to_string(),
            });
        }
        self.svc.enable_user(user).await?;
        Ok(done("Account enabled"))
    }

    /// The state of each agent of `user`.
    async fn agent_states(&self, user: &str) -> Result<Vec<AccountState>, Error> {
        let store = &self.svc.store;
        let mut conn = store.pool.acquire().await.map_err(internal)?;
        let agents = store.agents_of_tx(&mut conn, user).await.map_err(internal)?;
        drop(conn);
        let ids: Vec<String> = agents.into_iter().map(|a| a.id).collect();
        let mut states = store.account_states(&ids).await.map_err(internal)?;
        Ok(ids.iter().filter_map(|id| states.remove(id)).collect())
    }

    async fn prepare_suspend(&self, req: &PrepareCall) -> Result<Then, Error> {
        let user = bound_user(req.entity.as_ref())?;
        let row = self.user_by_id(user).await?;
        let agents = self.agent_states(user).await?;
        let handle = render_handle(&row.display_name, &row.discriminator);
        let impact = vec![(
            "Agents covered".to_string(),
            text(CellKind::Text, agents.len().to_string()),
        )];
        Ok(Then::Confirm(suspend_spec(format!("Suspend {handle}?"), impact)))
    }

    async fn prepare_enable(&self, req: &PrepareCall) -> Result<Then, Error> {
        let user = bound_user(req.entity.as_ref())?;
        let row = self.user_by_id(user).await?;
        let state = self.state(user).await?;
        let freed = self
            .agent_states(user)
            .await?
            .iter()
            .filter(|a| a.own_suspension.is_none())
            .count();
        let handle = render_handle(&row.display_name, &row.discriminator);
        let by = suspended_by(&state).unwrap_or_else(|| "nobody".to_string());
        let impact = vec![
            (
                "Status".to_string(),
                text(CellKind::Text, format!("{STATUS_SUSPENDED} → {STATUS_ACTIVE}")),
            ),
            ("Suspended by".to_string(), text(CellKind::Text, by)),
            ("Agents covered".to_string(), text(CellKind::Text, freed.to_string())),
        ];
        Ok(Then::Confirm(enable_spec(format!("Enable {handle}?"), impact)))
    }

    async fn nav_counter(&self) -> Result<Primitive, Error> {
        let users = self.svc.store.user_count().await.map_err(internal)?;
        if users == 0 {
            return Ok(Primitive::Empty {
                title: "No users yet".to_string(),
                detail: String::new(),
            });
        }
        Ok(Primitive::Cell(text(CellKind::Badge, thousands(users))))
    }

    async fn tile(&self) -> Result<Primitive, Error> {
        let active = self.svc.store.active_users_24h().await.map_err(internal)?;
        Ok(Primitive::KpiTile(KpiTile {
            label: "Active users (24 h)".to_string(),
            value: thousands(active),
            unit: None,
            delta: None,
            series: Vec::new(),
            spark: Palette::Chart1,
            capacity: None,
            link: Some(users_page()),
        }))
    }

    async fn users(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let needle = req.search.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if needle.is_some_and(|n| n.len() > MAX_NEEDLE_BYTES) {
            return Err(Error::invalid(format!(
                "accounts: the search is longer than {MAX_NEEDLE_BYTES} bytes"
            )));
        }
        let kind = req.params.get(FILTER_KIND).map(String::as_str);
        if let Some(k) = kind.filter(|k| ![ACCOUNT_KIND, AGENT_KIND].contains(k)) {
            return Err(Error::invalid(format!("accounts: unknown kind {k:?}")));
        }
        let status = req.params.get(FILTER_STATUS).map(String::as_str);
        if let Some(s) = status.filter(|s| ![STATUS_ACTIVE, STATUS_SUSPENDED].contains(s)) {
            return Err(Error::invalid(format!("accounts: unknown status {s:?}")));
        }
        let provider = req.params.get(FILTER_PROVIDER).map(String::as_str);
        if let Some(p) = provider.filter(|p| !PROVIDERS.contains(p)) {
            return Err(Error::invalid(format!("accounts: unknown provider {p:?}")));
        }
        let after = req.cursor.as_deref().map(parse_cursor).transpose()?;
        let listing = UserListing {
            needle,
            provider,
            after,
            limit: PAGE_SIZE as i64 + 1,
            kind,
            status,
        };
        let mut rows = self.svc.store.users_page(&listing).await.map_err(internal)?;
        let next_cursor = if rows.len() > PAGE_SIZE {
            rows.truncate(PAGE_SIZE);
            rows.last().map(cursor_of)
        } else {
            None
        };
        let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
        let states = self.svc.store.account_states(&ids).await.map_err(internal)?;
        let total = if needle.is_some() || provider.is_some() || kind.is_some() || status.is_some() {
            None
        } else {
            Some(self.svc.store.user_count().await.map_err(internal)?.max(0) as u64)
        };
        let created = Column {
            sorted: Some(SortDir::Desc),
            ..column("created", "Created", CellKind::Muted)
        };
        let table = DataTable {
            columns: vec![
                column("user", "User", CellKind::User),
                column("kind", "Kind", CellKind::Label),
                column("status", "Status", CellKind::Badge),
                column("identities", "Identities", CellKind::Ref),
                column("last_seen", "Last seen", CellKind::Time),
                created,
            ],
            rows: rows
                .iter()
                .map(|r| user_row(r, &states.get(&r.id).cloned().unwrap_or_default()))
                .collect(),
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total,
            },
            filters: vec![
                enum_filter(FILTER_KIND, "Kind", &[ACCOUNT_KIND, AGENT_KIND]),
                enum_filter(FILTER_STATUS, "Status", &[STATUS_ACTIVE, STATUS_SUSPENDED]),
                enum_filter(FILTER_PROVIDER, "Provider", &PROVIDERS),
            ],
            search_placeholder: Some("Handle, name, email or user id".to_string()),
            selectable: true,
            list_columns_for: Some(KIND.to_string()),
            // Between Identities and Last seen.
            list_columns_at: 4,
            item_noun: Some(Noun::new("account", "accounts")),
        };
        Ok(PanelBody::new(Primitive::DataTable(table)))
    }

    async fn header(&self, req: &PanelQuery) -> Result<Primitive, Error> {
        let row = self.user(req).await?;
        let state = self.state(&row.id).await?;
        let handle = render_handle(&row.display_name, &row.discriminator);
        Ok(Primitive::EntityHeader(EntityHeader {
            title: row.display_name.clone(),
            crumb: Some(handle.clone()),
            subtitle: format!("@{handle}"),
            status: Some(text(CellKind::Badge, status_of(&state))),
            badges: vec![text(CellKind::Label, kind_of(&state))],
            avatar_seed: handle,
        }))
    }

    async fn profile(&self, req: &PanelQuery) -> Result<Primitive, Error> {
        let row = self.user(req).await?;
        let state = self.state(&row.id).await?;
        let prop = |label: &str, cell: Cell| (label.to_string(), cell);
        let mut extra = Vec::new();
        if let Some(by) = suspended_by(&state) {
            extra.push(prop("Suspended by", text(CellKind::Text, by)));
        }
        if let Some((parent_id, parent_handle)) = &state.parent {
            let link = Cell {
                link: Some(Link::Entity(user_ref(parent_id))),
                ..text(CellKind::User, parent_handle.clone())
            };
            extra.push(prop("Agent of", link));
        }
        let id = Cell {
            more: vec![text(CellKind::Ref, format!("{KIND}:{}", row.id))],
            ..text(CellKind::Mono, row.id.clone())
        };
        Ok(Primitive::PropertyList(PropertyList {
            items: vec![
                prop("User id", id),
                prop(
                    "Handle",
                    text(CellKind::Text, render_handle(&row.display_name, &row.discriminator)),
                ),
                prop("Display name", text(CellKind::Text, row.display_name.clone())),
                prop("Kind", text(CellKind::Label, kind_of(&state))),
                prop("Status", text(CellKind::Badge, status_of(&state))),
            ]
            .into_iter()
            .chain(extra)
            .chain([
                prop("Created", text(CellKind::Text, row.created.clone())),
                prop("Last seen", text(CellKind::Text, last_seen(&row))),
            ])
            .collect(),
            columns: 1,
            item: None,
            code: None,
        }))
    }

    async fn identities(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let id = user_id(req)?;
        let identities = self.svc.store.identity_rows(id).await.map_err(internal)?;
        let rows = identities.iter().map(identity_row).collect();
        let columns = vec![
            column("provider", "Provider", CellKind::Ref),
            column("subject", "Subject", CellKind::Mono),
            column("linked", "Linked", CellKind::Text),
            column("last_used", "Last used", CellKind::Text),
        ];
        Ok(PanelBody {
            meta: Some(identities.len().to_string()),
            ..PanelBody::new(Primitive::DataTable(detail_table(columns, rows)))
        })
    }

    async fn sessions(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let id = user_id(req)?;
        let (families, live) = self
            .svc
            .store
            .live_families(id, SESSIONS_SHOWN)
            .await
            .map_err(internal)?;
        let columns = vec![
            column("client", "Client", CellKind::Text),
            column("ip", "IP", CellKind::Text),
            column("started", "Started", CellKind::Text),
            column("expires", "Expires", CellKind::Text),
        ];
        let (browsers, live_browsers) = self
            .svc
            .store
            .live_browser_session_rows(id, SESSIONS_SHOWN)
            .await
            .map_err(internal)?;
        let rows = session_rows(&families, &browsers);
        Ok(PanelBody {
            meta: Some((live + live_browsers).to_string()),
            ..PanelBody::new(Primitive::DataTable(detail_table(columns, rows)))
        })
    }

    /// Revokes one login of the bound user: the family in `req.item`, its refresh
    /// tokens and access tokens, under the user row lock taken first
    /// (`Store::lock_user_row_tx`). A refresh takes that row before its token too, so
    /// one rotating inside the family either committed before and goes with it, or waits
    /// and then finds its token gone. A family holding nothing, or not this user's, is
    /// NoOp.
    async fn revoke_session(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let user = bound_user(req.entity.as_ref())?;
        let family = match req.item.as_deref() {
            Some(item) if is_uuid(item) => item,
            _ => return Err(Error::invalid("accounts: revoke-session needs a session family id")),
        };
        let store = &self.svc.store;
        let mut tx = store.pool.begin().await.map_err(internal)?;
        if !store.lock_user_row_tx(&mut tx, user).await.map_err(internal)? {
            return Err(Error::not_found(format!("accounts: no user {user}")));
        }
        if !store.family_of_user_tx(&mut tx, user, family).await.map_err(internal)? {
            tx.rollback().await.map_err(internal)?;
            return Ok(InvokeOutcome::NoOp {
                message: "That session is no longer active".to_string(),
            });
        }
        store.kill_family_tx(&mut tx, family).await.map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(done("Session revoked"))
    }

    /// Rotates the signing key; the answer names the retiring and the new kid. A KEK not yet
    /// resolved is Unavailable, a table without exactly one active key a Conflict.
    async fn rotate_signing_key(&self) -> Result<InvokeOutcome, Error> {
        let refusal = |e: anyhow::Error| match e.downcast_ref() {
            Some(RotateRefusal::KekUnresolved) => Error::unavailable(e.to_string()),
            Some(RotateRefusal::NotOneActive { .. }) => Error::conflict(e.to_string()),
            None => Error::internal(format!("{e:#}")),
        };
        let rotated = self.svc.tokens.rotate_signing_key().await.map_err(refusal)?;
        Ok(done(&format!(
            "Signing key rotated: {} is retiring, {} signs once it is {} old",
            rotated.retiring_kid,
            rotated.active_kid,
            span(PUBLISH_WINDOW)
        )))
    }

    /// Revokes every login of the bound user that still grants access, in one
    /// transaction (`Store::revoke_user_families_tx`). A user with no such family and
    /// no live browser session is NoOp, the same set the modal counts.
    async fn revoke_all(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let user = bound_user(req.entity.as_ref())?;
        let store = &self.svc.store;
        let mut tx = store.pool.begin().await.map_err(internal)?;
        match store.revoke_user_families_tx(&mut tx, user).await.map_err(internal)? {
            None => Err(Error::not_found(format!("accounts: no user {user}"))),
            Some(0) => {
                tx.rollback().await.map_err(internal)?;
                Ok(InvokeOutcome::NoOp {
                    message: "The user has no sessions".to_string(),
                })
            }
            Some(_) => {
                tx.commit().await.map_err(internal)?;
                Ok(done("All sessions revoked"))
            }
        }
    }

    /// The Revoke all modal, naming the user and counting the families and live browser
    /// sessions Revoke all would end, the set the action deletes.
    async fn prepare_revoke_all(&self, req: &PrepareCall) -> Result<Then, Error> {
        let user = bound_user(req.entity.as_ref())?;
        let store = &self.svc.store;
        let row = store
            .user_row(user)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::not_found(format!("accounts: no user {user}")))?;
        let mut conn = store.pool.acquire().await.map_err(internal)?;
        let families = store.revocable_families_tx(&mut conn, user).await.map_err(internal)?;
        let browsers = store
            .live_browser_sessions_tx(&mut conn, user)
            .await
            .map_err(internal)?;
        let handle = render_handle(&row.display_name, &row.discriminator);
        let impact = vec![
            (
                "Active sessions".to_string(),
                text(CellKind::Text, families.len().to_string()),
            ),
            (
                "Browser sessions".to_string(),
                text(CellKind::Text, browsers.to_string()),
            ),
        ];
        Ok(Then::Confirm(revoke_all_spec(
            format!("Revoke all sessions of {handle}?"),
            impact,
        )))
    }

    /// Create account: a user with a `password` identity and a generated password, shown
    /// once ([`Service::create_password_account`]). An email taken in any letter case is a
    /// field error on the email.
    async fn create_account(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let email = normalize_email(req.input.get(FIELD_EMAIL).map(String::as_str).unwrap_or_default());
        if email.is_empty() {
            return Ok(field_error(FIELD_EMAIL, "required"));
        }
        if !email_within_cap(&email) {
            return Ok(field_error(FIELD_EMAIL, format!("at most {MAX_EMAIL_BYTES} bytes")));
        }
        if !is_email(&email) {
            return Ok(field_error(FIELD_EMAIL, "not an email address"));
        }
        let display = req.input.get(FIELD_DISPLAY_NAME).map(|d| d.trim()).unwrap_or_default();
        if display.is_empty() {
            return Ok(field_error(FIELD_DISPLAY_NAME, "required"));
        }
        if !display_name_within_cap(display) {
            let cap = accountsapi::MAX_DISPLAY_NAME_BYTES;
            return Ok(field_error(FIELD_DISPLAY_NAME, format!("at most {cap} bytes")));
        }
        match self.svc.create_password_account(&email, display).await? {
            Ok((_, password)) => Ok(password_reveal(
                format!("Account created — {email}"),
                password,
                format!("The user signs in with this email and password at {SIGN_IN_PATH}."),
            )),
            Err(PasswordRefusal::EmailTaken) => Ok(field_error(FIELD_EMAIL, "an account with this email exists")),
            Err(PasswordRefusal::NoFreeHandle) => {
                Ok(field_error(FIELD_DISPLAY_NAME, "this name has no free handle left"))
            }
        }
    }

    /// Reset password: a new generated password on the bound user's `password`
    /// identity, shown once, and every login of the user ended in the same tx
    /// ([`Service::reset_password`]). A user with no password sign-in is a Conflict.
    async fn reset_password(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let user = bound_user(req.entity.as_ref())?;
        match self.svc.reset_password(user).await? {
            PasswordReset::NoUser => Err(Error::not_found(format!("accounts: no user {user}"))),
            PasswordReset::NoPassword => Err(Error::conflict("accounts: the user has no password sign-in")),
            PasswordReset::Reset { emails, password } => Ok(password_reveal(
                format!("Password reset — {}", emails.join(", ")),
                password,
                "The old password no longer works and every session of the user has ended.".to_string(),
            )),
        }
    }

    /// The Reset password modal, naming the user and the emails the new password signs
    /// in with; a user with no password sign-in is refused before the modal opens.
    async fn prepare_reset_password(&self, req: &PrepareCall) -> Result<Then, Error> {
        let user = bound_user(req.entity.as_ref())?;
        let store = &self.svc.store;
        let row = store
            .user_row(user)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::not_found(format!("accounts: no user {user}")))?;
        let emails = store.password_emails(user).await.map_err(internal)?;
        if emails.is_empty() {
            return Err(Error::conflict("accounts: the user has no password sign-in"));
        }
        let handle = render_handle(&row.display_name, &row.discriminator);
        let impact = vec![("Email".to_string(), text(CellKind::Mono, emails.join(", ")))];
        Ok(Then::Confirm(reset_password_spec(
            format!("Reset the password of {handle}?"),
            impact,
        )))
    }

    async fn clients(&self) -> Result<PanelBody, Error> {
        let rows = self.svc.store.clients().await.map_err(internal)?;
        Ok(clients_body(&rows))
    }

    async fn signing_keys(&self) -> Result<PanelBody, Error> {
        let rows = self.svc.tokens.keys().listing().await.map_err(internal)?;
        Ok(signing_keys_body(&rows))
    }

    /// Create client: [`crate::clients::create`] on the form, the generated id named in the message.
    /// A confidential client's secret is revealed once.
    async fn create_client(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let confidential = match req.input.get(FIELD_CONFIDENTIAL).map(String::as_str) {
            None | Some("") => false,
            Some(raw) => match decode_field(&FieldKind::Bool, raw) {
                Ok(FieldValue::Bool(on)) => on,
                Ok(_) => false,
                Err(e) => return Ok(field_error(FIELD_CONFIDENTIAL, e.reason)),
            },
        };
        let grants = match picked(req, FIELD_GRANTS, &grants_kind()) {
            Ok(picked) => picked,
            Err(reason) => return Ok(field_error(FIELD_GRANTS, reason)),
        };
        let scopes = match picked(req, FIELD_SCOPES, &scopes_kind()) {
            Ok(picked) => picked,
            Err(reason) => return Ok(field_error(FIELD_SCOPES, reason)),
        };
        let device_code_ttl_secs = match req.input.get(FIELD_DEVICE_CODE_TTL).map(|t| t.trim()) {
            None | Some("") => None,
            Some(raw) => match parse_device_code_ttl(raw) {
                Ok(secs) => Some(secs),
                Err(reason) => return Ok(field_error(FIELD_DEVICE_CODE_TTL, reason)),
            },
        };
        let text = |key: &str| req.input.get(key).cloned().unwrap_or_default();
        let spec = NewClientSpec {
            display_name: text(FIELD_DISPLAY_NAME),
            confidential,
            grants,
            audience: text(FIELD_AUDIENCE),
            default_audience: req.input.get(FIELD_DEFAULT_AUDIENCE).cloned(),
            redirect_uris: vec![text(FIELD_REDIRECT_URIS)],
            root_domains: vec![text(FIELD_ROOT_DOMAINS)],
            scopes,
            device_code_ttl_secs,
        };
        let created = match crate::clients::create(&self.svc.store, &self.svc.tokens, &spec).await {
            Ok(created) => created,
            Err(ClientRefusal::Invalid { field, reason }) => return Ok(field_error(client_field_key(field), reason)),
            Err(ClientRefusal::Failed(e)) => return Err(Error::internal(e.to_string())),
        };
        let message = format!("Client created — {}", created.client_id);
        let Some(secret) = created.client_secret else {
            return Ok(done(&message));
        };
        Ok(InvokeOutcome::Ok {
            message: String::new(),
            reveal: Some(Box::new(SecretReveal {
                label: message,
                value: secret,
                hint: None,
                expires_at: None,
                extra: Some("The client secret. Only its digest is stored, so it is shown once.".to_string()),
            })),
            redirect: None,
        })
    }

    /// Device code lifetime: sets the bound client's lifetime when it is within the bounds.
    async fn set_device_code_ttl(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let id = bound_client(req.entity.as_ref())?;
        let raw = req
            .input
            .get(FIELD_DEVICE_CODE_TTL)
            .map(|t| t.trim())
            .unwrap_or_default();
        if raw.is_empty() {
            return Ok(field_error(FIELD_DEVICE_CODE_TTL, "required"));
        }
        let secs = match parse_device_code_ttl(raw) {
            Ok(secs) => secs,
            Err(reason) => return Ok(field_error(FIELD_DEVICE_CODE_TTL, reason)),
        };
        if self.svc.store.set_device_code_ttl(id, secs).await.map_err(internal)? {
            Ok(done(&format!("Device code lifetime set to {}", lifetime(secs))))
        } else {
            Err(no_client(id))
        }
    }

    /// The Device code lifetime form, naming the client and filled with its lifetime.
    async fn prepare_device_code_ttl(&self, req: &PrepareCall) -> Result<Then, Error> {
        let id = bound_client(req.entity.as_ref())?;
        let row = self
            .svc
            .store
            .client(id)
            .await
            .map_err(internal)?
            .ok_or_else(|| no_client(id))?;
        let title = format!("Device code lifetime of {}", row.display_name);
        Ok(Then::Form(device_code_ttl_form(title, Some(row.device_code_ttl_secs))))
    }

    async fn delete_client(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let id = bound_client(req.entity.as_ref())?;
        if self.svc.delete_client(id).await? {
            Ok(done("Client deleted"))
        } else {
            Err(no_client(id))
        }
    }

    /// The Delete client modal, naming the client; its id is the type-to-confirm token.
    async fn prepare_delete_client(&self, req: &PrepareCall) -> Result<Then, Error> {
        let id = bound_client(req.entity.as_ref())?;
        let row = self
            .svc
            .store
            .client(id)
            .await
            .map_err(internal)?
            .ok_or_else(|| no_client(id))?;
        let impact = vec![("Client id".to_string(), text(CellKind::Mono, row.client_id.clone()))];
        let title = format!("Delete client {}?", row.display_name);
        Ok(Then::Confirm(delete_client_spec(title, impact, Some(row.client_id))))
    }

    /// Each requested user's handle, keyed by id; an id naming no user is left out.
    async fn labels(&self, req: &PanelQuery) -> Result<Primitive, Error> {
        let users = self.svc.store.users_by_id(&req.refs).await.map_err(internal)?;
        let cells = users.into_iter().map(|p| (p.user_id, text(CellKind::Text, p.handle)));
        Ok(Primitive::ColumnCells(cells.collect()))
    }
}

fn user_row(row: &UserListRow, state: &AccountState) -> Row {
    let user = Cell {
        link: Some(Link::Entity(user_ref(&row.id))),
        ..text(CellKind::User, render_handle(&row.display_name, &row.discriminator))
    };
    Row {
        entity: Some(user_ref(&row.id)),
        cells: vec![
            user,
            text(CellKind::Label, kind_of(state)),
            text(CellKind::Badge, status_of(state)),
            providers_cell(&row.providers),
            text(CellKind::Time, last_seen(row)),
            text(CellKind::Muted, row.created.clone()),
        ],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

fn last_used(identity: &IdentityRow) -> String {
    identity
        .last_used_secs
        .map_or_else(|| "—".to_string(), controlplane::ago)
}

fn identity_row(identity: &IdentityRow) -> Row {
    Row {
        entity: None,
        cells: vec![
            text(CellKind::Ref, identity.provider.clone()),
            text(CellKind::Mono, mask(&identity.subject)),
            text(CellKind::Text, identity.linked.clone()),
            text(CellKind::Text, last_used(identity)),
        ],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

fn session_row(family: &FamilyRow) -> Row {
    Row {
        entity: None,
        cells: vec![
            text(CellKind::Text, family.client.clone()),
            text(CellKind::Text, fake_ip(&family.family_id)),
            text(CellKind::Text, family.started.clone()),
            text(CellKind::Text, expires_in(family.expires_in_secs)),
        ],
        highlight: false,
        item: Some(family.family_id.clone()),
        actions: vec![REVOKE_SESSION.to_string()],
    }
}

/// The Sessions panel's rows: refresh families and browser sessions merged newest start
/// first, at most [`SESSIONS_SHOWN`] in all. Each input is already the newest
/// [`SESSIONS_SHOWN`] of its kind, so the merge's head is the newest of both.
fn session_rows(families: &[FamilyRow], browsers: &[BrowserSessionRow]) -> Vec<Row> {
    let mut rows: Vec<(i64, Row)> = families
        .iter()
        .map(|family| (family.started_us, session_row(family)))
        .chain(
            browsers
                .iter()
                .map(|session| (session.started_us, browser_row(session))),
        )
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.0));
    rows.truncate(SESSIONS_SHOWN as usize);
    rows.into_iter().map(|(_, row)| row).collect()
}

/// A browser session of the hosted sign-in pages: no token or digest, nothing to act on
/// (Revoke all ends it).
fn browser_row(session: &BrowserSessionRow) -> Row {
    Row {
        entity: None,
        cells: vec![
            text(CellKind::Text, "Browser sign-in"),
            text(CellKind::Text, "—"),
            text(CellKind::Text, session.started.clone()),
            text(CellKind::Text, expires_in(session.expires_in_secs)),
        ],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

#[async_trait]
impl Provider for AccountsAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            NAV_USERS => self.nav_counter().await.map(PanelBody::new),
            TILE_ACTIVE => self.tile().await.map(PanelBody::new),
            USERS => self.users(&req).await,
            HEADER => self.header(&req).await.map(PanelBody::new),
            FACT_ID => {
                let row = self.user(&req).await?;
                Ok(PanelBody::new(Primitive::Cell(text(CellKind::Mono, row.id))))
            }
            FACT_JOINED => {
                let row = self.user(&req).await?;
                let joined = format!("joined {}", row.created);
                Ok(PanelBody::new(Primitive::Cell(text(CellKind::Text, joined))))
            }
            FACT_PARENT => self.fact_parent(&req).await.map(PanelBody::new),
            FACT_SUSPENDED => self.fact_suspended(&req).await.map(PanelBody::new),
            AGENTS => self.agents_tab(&req).await,
            AGENTS_COUNT => self.agents_count(&req).await.map(PanelBody::new),
            PROFILE => self.profile(&req).await.map(PanelBody::new),
            IDENTITIES => self.identities(&req).await,
            SESSIONS => self.sessions(&req).await,
            LABEL => self.labels(&req).await.map(PanelBody::new),
            LABEL_CLIENT => client_labels(&self.svc.store, &req.refs)
                .await
                .map(PanelBody::new)
                .map_err(internal),
            CLIENTS => self.clients().await,
            SIGNING_KEYS => self.signing_keys().await,
            other => Err(Error::not_found(format!("{MODULE} has no contribution {other:?}"))),
        }
    }

    async fn search(&self, req: SearchQuery) -> Result<Vec<SearchHit>, Error> {
        let q = req.q.trim();
        if req.kind != KIND || q.is_empty() || q.len() > MAX_NEEDLE_BYTES {
            return Ok(Vec::new());
        }
        let listing = UserListing {
            needle: Some(q),
            provider: None,
            after: None,
            limit: i64::from(req.limit.min(PAGE_SIZE as u32)),
            kind: None,
            status: None,
        };
        let rows = self.svc.store.users_page(&listing).await.map_err(internal)?;
        let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
        let states = self.svc.store.account_states(&ids).await.map_err(internal)?;
        Ok(rows
            .iter()
            .map(|row| {
                let state = states.get(&row.id).cloned().unwrap_or_default();
                SearchHit {
                    link: Link::Entity(user_ref(&row.id)),
                    title: render_handle(&row.display_name, &row.discriminator),
                    subtitle: format!("{} · {}", kind_of(&state), row.id),
                    badge: Some(status_of(&state).to_string()),
                }
            })
            .collect())
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, Error> {
        if !controlplane::input_within_cap(&req.input) {
            return Err(Error::invalid(format!(
                "an input value is longer than {} bytes",
                controlplane::MAX_INPUT_VALUE_BYTES
            )));
        }
        match req.action.as_str() {
            REVOKE_SESSION => self.revoke_session(&req).await,
            REVOKE_ALL => self.revoke_all(&req).await,
            CREATE_ACCOUNT => self.create_account(&req).await,
            RESET_PASSWORD => self.reset_password(&req).await,
            CREATE_CLIENT => self.create_client(&req).await,
            DELETE_CLIENT => self.delete_client(&req).await,
            SET_DEVICE_CODE_TTL => self.set_device_code_ttl(&req).await,
            ROTATE_SIGNING_KEY => self.rotate_signing_key().await,
            SUSPEND | SUSPEND_HEADER => self.suspend(&req).await,
            ENABLE | ENABLE_HEADER => self.enable(&req).await,
            DELETE_ACCOUNT => Err(Error::forbidden("not implemented yet")),
            other => Err(Error::not_found(format!("{MODULE} has no action {other:?}"))),
        }
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        match req.action.as_str() {
            REVOKE_ALL => self.prepare_revoke_all(&req).await,
            SUSPEND | SUSPEND_HEADER => self.prepare_suspend(&req).await,
            ENABLE | ENABLE_HEADER => self.prepare_enable(&req).await,
            CREATE_ACCOUNT => Ok(Then::Form(create_form())),
            RESET_PASSWORD => self.prepare_reset_password(&req).await,
            DELETE_CLIENT => self.prepare_delete_client(&req).await,
            SET_DEVICE_CODE_TTL => self.prepare_device_code_ttl(&req).await,
            other => Err(Error::not_found(format!("{MODULE} prepares no action {other:?}"))),
        }
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;
