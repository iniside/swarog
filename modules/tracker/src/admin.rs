//! The vocabulary page of the operator portal: a `controlplane::Provider` with one platform page
//! "Tracker vocabulary" of three panels (types, flags, priorities), each a table of every value
//! with its description, position, the items holding it and its state, and the writes on it: New
//! value, Edit, Archive, Unarchive, Rename, and on an archived row Remap and Delete. Viewers read,
//! every write is the Operator's. The provider only decodes forms and maps the store's outcomes
//! (`vocabulary_store.rs`); every check of the stored rows is the store's, in SQL.
//!
//! A row's `item` is `<name>@<version>`: the version the operator saw rides to every write,
//! the forms' `revision` included, so a write of a value changed since is a `Conflict`.

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use controlplane::order;
use controlplane::{
    ActionDecl, ActionPoint, Align, Cell, CellKind, Column, ConfirmSpec, ConfirmTone,
    ContributionDecl, DataTable, Emphasis, Field, FieldKind, FieldValue, FormSpec, InvokeCall,
    InvokeOutcome, Layout, Manifest, NavEntry, Noun, PageDecl, PageInfo, PanelBody, PanelQuery,
    Point, PrepareCall, Primitive, Provider, ReasonReq, Role, Row, SearchHit, SearchQuery, Then,
    Tone, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::Error;
use pgpipe::Pipe;

use crate::vocabulary_store::{self, Kind, Outcome, ValueRow};

pub(crate) const MODULE: &str = "tracker";
pub(crate) const PAGE: &str = "tracker-vocabulary";
pub(crate) const TYPES: &str = "vocabulary-types";
pub(crate) const FLAGS: &str = "vocabulary-flags";
pub(crate) const PRIORITIES: &str = "vocabulary-priorities";

pub(crate) const FIELD_NAME: &str = "name";
pub(crate) const FIELD_DESCRIPTION: &str = "description";
pub(crate) const FIELD_POSITION: &str = "position";
pub(crate) const FIELD_NEW_NAME: &str = "new_name";
pub(crate) const FIELD_TARGET: &str = "target";
/// The Remap target that clears a flag or a priority; no value can be named so (`valid_name`).
pub(crate) const NO_TARGET: &str = "(none)";
const NAME_PLACEHOLDER: &str = "test-gap";
const NAME_RULE: &str = "1 to 64 of a-z, 0-9 and -, starting with a letter or digit";

/// One write of the page. Its action id is `vocabulary.<verb>.<kind>`, one per panel, since an
/// action sits on one contribution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verb {
    Add,
    Edit,
    Archive,
    Unarchive,
    Rename,
    Remap,
    Delete,
}

impl Verb {
    pub(crate) const ALL: [Verb; 7] = [
        Verb::Add,
        Verb::Edit,
        Verb::Archive,
        Verb::Unarchive,
        Verb::Rename,
        Verb::Remap,
        Verb::Delete,
    ];

    fn as_str(self) -> &'static str {
        match self {
            Verb::Add => "add",
            Verb::Edit => "edit",
            Verb::Archive => "archive",
            Verb::Unarchive => "unarchive",
            Verb::Rename => "rename",
            Verb::Remap => "remap",
            Verb::Delete => "delete",
        }
    }
}

/// The action id of `verb` on `kind`'s panel.
pub(crate) fn action_id(verb: Verb, kind: Kind) -> String {
    format!("vocabulary.{}.{}", verb.as_str(), kind.as_str())
}

fn parse_action(id: &str) -> Option<(Verb, Kind)> {
    let rest = id.strip_prefix("vocabulary.")?;
    let (verb, kind) = rest.split_once('.')?;
    let verb = Verb::ALL.into_iter().find(|v| v.as_str() == verb)?;
    Some((verb, Kind::parse(kind)?))
}

/// The panel showing `kind`.
pub(crate) fn panel_of(kind: Kind) -> &'static str {
    match kind {
        Kind::Type => TYPES,
        Kind::Flag => FLAGS,
        Kind::Priority => PRIORITIES,
    }
}

/// A row's `item`: the value's name and the version the row shows.
pub(crate) fn row_item(name: &str, version: i32) -> String {
    format!("{name}@{version}")
}

/// The name and version of a row's `item`; the store checks both against the row.
fn parse_item(item: Option<&str>) -> Result<(String, i32), Error> {
    let refused = || Error::invalid(format!("{MODULE}: this needs a vocabulary row"));
    let (name, version) = item
        .and_then(|item| item.rsplit_once('@'))
        .ok_or_else(refused)?;
    let version: i32 = version.parse().map_err(|_| refused())?;
    if !vocabulary_store::valid_name(name) || version < 1 {
        return Err(refused());
    }
    Ok((name.to_string(), version))
}

pub(crate) struct TrackerAdmin {
    pipe: Pipe,
}

impl TrackerAdmin {
    pub(crate) fn new(pipe: Pipe) -> TrackerAdmin {
        TrackerAdmin { pipe }
    }

    async fn vocabulary_panel(&self, kind: Kind) -> Result<PanelBody, Error> {
        let values = vocabulary_store::values(&self.pipe, kind)
            .await
            .map_err(|e| read_failed(kind, e))?;
        let counts = vocabulary_store::holder_counts(&self.pipe, kind)
            .await
            .map_err(|e| read_failed(kind, e))?;
        Ok(vocabulary_body(kind, &values, &counts))
    }

    /// New value: the three fields checked here as the tables' `CHECK`s do, then one insert.
    async fn add(
        &self,
        kind: Kind,
        input: &BTreeMap<String, String>,
    ) -> Result<InvokeOutcome, Error> {
        let name = name_input(input, FIELD_NAME, "Name");
        let rest = edit_input(input);
        let (name, (description, position)) = match (name, rest) {
            (Ok(name), Ok(rest)) => (name, rest),
            (name, rest) => {
                let mut errors = rest.err().unwrap_or_default();
                errors.extend(name.err().unwrap_or_default());
                return Ok(InvokeOutcome::FieldErrors(errors));
            }
        };
        let outcome = vocabulary_store::add(&self.pipe, kind, &name, &description, position).await;
        answer(
            &Target {
                kind,
                verb: Verb::Add,
                name: &name,
                to: "",
            },
            outcome,
        )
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

fn noun(kind: Kind) -> Noun {
    match kind {
        Kind::Type => Noun::new("type", "types"),
        Kind::Flag => Noun::new("flag", "flags"),
        Kind::Priority => Noun::new("priority", "priorities"),
    }
}

/// The state badge: warn-toned when archived, ok-toned when live.
fn state(archived: bool) -> Cell {
    let (text, tone) = if archived {
        ("archived", Tone::Warn)
    } else {
        ("live", Tone::Ok)
    };
    Cell {
        tone: Some(tone),
        ..cell(CellKind::Badge, text)
    }
}

/// One panel's table: the rows in the order given (`position, name`), every count a cell (0 when no
/// item holds the value). The panel's meta is the mockup's "n of cap (archived rows count)".
pub(crate) fn vocabulary_body(
    kind: Kind,
    values: &[ValueRow],
    counts: &HashMap<String, i64>,
) -> PanelBody {
    let rows = values
        .iter()
        .map(|v| Row {
            entity: None,
            cells: vec![
                cell(CellKind::Mono, v.name.clone()),
                cell(CellKind::Text, v.description.clone()),
                cell(CellKind::Number, v.position.to_string()),
                cell(
                    CellKind::Number,
                    counts.get(&v.name).copied().unwrap_or(0).to_string(),
                ),
                state(v.archived),
            ],
            highlight: false,
            item: Some(row_item(&v.name, v.version)),
            actions: row_verbs(v.archived)
                .iter()
                .map(|verb| action_id(*verb, kind))
                .collect(),
        })
        .collect();
    let table = DataTable {
        columns: vec![
            column("name", "Name", CellKind::Mono, Align::Left),
            column("description", "Description", CellKind::Text, Align::Left),
            column("position", "Position", CellKind::Number, Align::Right),
            column("items", "Items", CellKind::Number, Align::Right),
            column("state", "State", CellKind::Badge, Align::Left),
        ],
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
        item_noun: Some(noun(kind)),
    };
    PanelBody {
        meta: Some(format!(
            "{} of {} (archived rows count)",
            values.len(),
            kind.cap()
        )),
        ..PanelBody::new(Primitive::DataTable(table))
    }
}

fn contribution(id: &str, order: i32, title: &str) -> ContributionDecl {
    ContributionDecl {
        id: id.to_string(),
        point: Point::Page(PAGE.to_string()),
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
            label: "Tracker vocabulary".to_string(),
            icon: "list".to_string(),
            order: order::platform_nav::TRACKER,
            page: PAGE.to_string(),
            counter: None,
        }],
        pages: vec![PageDecl {
            id: PAGE.to_string(),
            title: "Tracker vocabulary".to_string(),
            subtitle: "Types, flags and priorities the tracker's items may hold. Viewer reads, Operator writes."
                .to_string(),
            head_actions: Vec::new(),
            tiles: Vec::new(),
            layout: Layout::Stack(vec![TYPES.to_string(), FLAGS.to_string(), PRIORITIES.to_string()]),
            params: Vec::new(),
        }],
        entity_kinds: Vec::new(),
        contributions: vec![
            contribution(TYPES, 10, "Types"),
            contribution(FLAGS, 20, "Flags"),
            contribution(PRIORITIES, 30, "Priorities"),
        ],
        actions: actions(),
        search: Vec::new(),
        writes: true,
    }
}

#[async_trait]
impl Provider for TrackerAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            TYPES => self.vocabulary_panel(Kind::Type).await,
            FLAGS => self.vocabulary_panel(Kind::Flag).await,
            PRIORITIES => self.vocabulary_panel(Kind::Priority).await,
            other => Err(Error::not_found(format!(
                "{MODULE} has no contribution {other:?}"
            ))),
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
        let Some((verb, kind)) = parse_action(&req.action) else {
            return Err(Error::not_found(format!(
                "{MODULE} has no action {:?}",
                req.action
            )));
        };
        if verb == Verb::Add {
            return self.add(kind, &req.input).await;
        }
        let (name, shown) = parse_item(req.item.as_deref())?;
        let version = match verb {
            // A form carries the version it was drawn at as its revision.
            Verb::Edit | Verb::Rename | Verb::Remap => form_version(req.expected_revision)?,
            _ => shown,
        };
        let mut to = String::new();
        let outcome = match verb {
            Verb::Add => unreachable!("handled above"),
            Verb::Edit => {
                let (description, position) = match edit_input(&req.input) {
                    Ok(parsed) => parsed,
                    Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
                };
                vocabulary_store::edit(&self.pipe, kind, &name, version, &description, position)
                    .await
            }
            Verb::Archive | Verb::Unarchive => {
                vocabulary_store::set_archived(
                    &self.pipe,
                    kind,
                    &name,
                    version,
                    verb == Verb::Archive,
                )
                .await
            }
            Verb::Delete => vocabulary_store::delete(&self.pipe, kind, &name, version).await,
            Verb::Rename => {
                to = match name_input(&req.input, FIELD_NEW_NAME, "New name") {
                    Ok(to) => to,
                    Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
                };
                vocabulary_store::rename(&self.pipe, kind, &name, &to, version, &req.operator).await
            }
            Verb::Remap => {
                to = match remap_target(kind, &req.input) {
                    Ok(to) => to,
                    Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
                };
                vocabulary_store::remap(&self.pipe, kind, &name, &to, version, &req.operator).await
            }
        };
        answer(
            &Target {
                kind,
                verb,
                name: &name,
                to: &to,
            },
            outcome,
        )
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        let Some((verb, kind)) = parse_action(&req.action) else {
            return Err(Error::not_found(format!(
                "{MODULE} prepares no action {:?}",
                req.action
            )));
        };
        let (name, version) = parse_item(req.item.as_deref())?;
        match verb {
            Verb::Add => Err(Error::not_found(format!(
                "{MODULE} prepares no action {:?}",
                req.action
            ))),
            Verb::Edit => {
                let values = vocabulary_store::values(&self.pipe, kind)
                    .await
                    .map_err(|e| read_failed(kind, e))?;
                let row = values
                    .into_iter()
                    .find(|v| v.name == name)
                    .ok_or_else(|| gone(kind, &name))?;
                Ok(Then::Form(edit_form(&row, version)))
            }
            Verb::Rename => Ok(Then::Form(rename_form(&name, version))),
            Verb::Remap => {
                let values = vocabulary_store::values(&self.pipe, kind)
                    .await
                    .map_err(|e| read_failed(kind, e))?;
                let mut targets: Vec<String> = values
                    .into_iter()
                    .filter(|v| !v.archived && v.name != name)
                    .map(|v| v.name)
                    .collect();
                if kind != Kind::Type {
                    targets.push(NO_TARGET.to_string());
                }
                if targets.is_empty() {
                    return Err(Error::invalid(format!(
                        "No live {} to move the items onto: add one first",
                        kind.as_str()
                    )));
                }
                Ok(Then::Form(remap_form(&name, version, targets)))
            }
            Verb::Archive => Ok(Then::Confirm(archive_confirm(&name, true))),
            Verb::Unarchive => Ok(Then::Confirm(archive_confirm(&name, false))),
            Verb::Delete => Ok(Then::Confirm(delete_confirm(&name))),
        }
    }
}

/// The write an outcome answers.
pub(crate) struct Target<'a> {
    pub(crate) kind: Kind,
    pub(crate) verb: Verb,
    pub(crate) name: &'a str,
    /// A rename's new name or a remap's target (empty: cleared); empty for the other writes.
    pub(crate) to: &'a str,
}

impl Target<'_> {
    /// The key a refusal is drawn on: the form's input it concerns, or, for a confirm with no
    /// field, the value's name, which the portal shows as "<name>: <refusal>".
    fn refusal_key(&self) -> &str {
        match self.verb {
            Verb::Add => FIELD_NAME,
            Verb::Rename => FIELD_NEW_NAME,
            Verb::Remap => FIELD_TARGET,
            Verb::Edit | Verb::Archive | Verb::Unarchive | Verb::Delete => self.name,
        }
    }
}

fn done(message: String) -> Result<InvokeOutcome, Error> {
    Ok(InvokeOutcome::Ok {
        message,
        reveal: None,
        redirect: None,
    })
}

fn moved(n: i64) -> String {
    format!("{n} {} moved", if n == 1 { "item" } else { "items" })
}

/// A store outcome as the operator sees it: a refusal of the input is the form's field error, a
/// stale version a `Conflict`, a timed-out remap Unavailable, a rename cut off part way an
/// Unavailable naming the steps that finish it. A database error or an unexpected status is
/// logged and answered without its text.
pub(crate) fn answer(
    t: &Target<'_>,
    result: Result<Outcome, pgpipe::Error>,
) -> Result<InvokeOutcome, Error> {
    let (kind, name, verb) = (t.kind.as_str(), t.name, t.verb.as_str());
    let outcome = match result {
        Ok(outcome) => outcome,
        Err(e) => return Err(store_failed(format!("The {verb} of {kind} {name}"), &e)),
    };
    let refuse = |msg: String| {
        Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(
            t.refusal_key().to_string(),
            msg,
        )])))
    };
    match outcome {
        Outcome::Ok => done(match t.verb {
            Verb::Add => format!("Added {kind} {name}"),
            Verb::Edit => format!("Saved {name}"),
            Verb::Archive => format!("Archived {name}"),
            Verb::Unarchive => format!("Unarchived {name}"),
            Verb::Delete => format!("Deleted {name}"),
            Verb::Rename | Verb::Remap => format!("Done: {name}"),
        }),
        Outcome::Remapped(n) | Outcome::Renamed(n) => done(moved(n)),
        Outcome::Taken => refuse("A value with this name already exists.".to_string()),
        Outcome::CapReached => refuse(format!(
            "The table is full ({} {}; archived rows count): delete an archived value first.",
            t.kind.cap(),
            noun(t.kind).many
        )),
        Outcome::Stale(version) => Ok(InvokeOutcome::Conflict {
            current_revision: u64::try_from(version).unwrap_or(0),
        }),
        Outcome::Gone => Err(gone(t.kind, name)),
        Outcome::NoOp => Ok(InvokeOutcome::NoOp {
            message: match t.verb {
                Verb::Archive => format!("{name} is already archived"),
                Verb::Unarchive => format!("{name} is already live"),
                _ => format!("{name} is unchanged"),
            },
        }),
        Outcome::InUse => {
            refuse("Delete refused: items still hold this value. Remap them first.".to_string())
        }
        Outcome::Live => refuse("Archive it first.".to_string()),
        Outcome::NotArchived => refuse(format!("Archive {name} first.")),
        Outcome::BadTarget => refuse(match t.kind {
            Kind::Type => "Pick a live type.".to_string(),
            _ => format!("Pick a live {kind} or {NO_TARGET}."),
        }),
        Outcome::SameValue => refuse(format!("Pick a value other than {name}.")),
        Outcome::Busy => Err(Error::unavailable("Items busy, retry.")),
        Outcome::Archived => refuse("Unarchive it first.".to_string()),
        Outcome::RenameUnfinished { remapped, cause } => {
            // The cause can carry a database error's text: logged, never shown.
            tracing::warn!(
                kind,
                from = name,
                to = t.to,
                ?remapped,
                ?cause,
                "tracker vocabulary rename unfinished"
            );
            let to = t.to;
            Err(Error::unavailable(match remapped {
                None => format!(
                    "The rename stopped part way: {name} is archived and {to} is live. Finish with Remap {name} → {to}, then Delete {name}."
                ),
                Some(n) => format!(
                    "The rename stopped part way: {} to {to}. Finish with Delete {name}.",
                    moved(n)
                ),
            }))
        }
        Outcome::Unexpected(status) => {
            tracing::warn!(
                kind,
                name,
                verb,
                status,
                "tracker vocabulary write answered an unexpected status"
            );
            Err(Error::internal(format!(
                "The {verb} of {kind} {name} answered an unexpected status"
            )))
        }
    }
}

fn gone(kind: Kind, name: &str) -> Error {
    Error::not_found(format!(
        "The {} {name} no longer exists: reload the page.",
        kind.as_str()
    ))
}

fn read_failed(kind: Kind, e: pgpipe::Error) -> Error {
    store_failed(format!("The {} read", kind.as_str()), &e)
}

/// A database error as the operator sees it: logged with its text, answered Unavailable without
/// it (the text can name tables, columns or values). `what` names the failed step.
fn store_failed(what: String, e: &pgpipe::Error) -> Error {
    tracing::warn!(error = %e, "tracker vocabulary: {what} failed");
    Error::unavailable(format!("{what} failed: retry"))
}

/// A form's revision as a row version.
fn form_version(expected: Option<u64>) -> Result<i32, Error> {
    expected
        .and_then(|r| i32::try_from(r).ok())
        .filter(|v| *v > 0)
        .ok_or_else(|| Error::invalid(format!("{MODULE}: this write needs the form's revision")))
}

fn input<'a>(input: &'a BTreeMap<String, String>, key: &str) -> &'a str {
    input.get(key).map_or("", |v| v.trim())
}

fn field_error(key: &str, msg: String) -> BTreeMap<String, String> {
    BTreeMap::from([(key.to_string(), msg)])
}

/// A value name, refused as the tables' name `CHECK` refuses it.
fn name_input(
    raw: &BTreeMap<String, String>,
    key: &str,
    label: &str,
) -> Result<String, BTreeMap<String, String>> {
    match input(raw, key) {
        "" => Err(field_error(key, format!("{label} is required"))),
        name if vocabulary_store::valid_name(name) => Ok(name.to_string()),
        _ => Err(field_error(key, format!("{label} must be {NAME_RULE}"))),
    }
}

/// The description and position of New value and Edit, refused as the tables' `CHECK`s refuse them.
fn edit_input(raw: &BTreeMap<String, String>) -> Result<(String, i16), BTreeMap<String, String>> {
    let mut errors = BTreeMap::new();
    let description = input(raw, FIELD_DESCRIPTION);
    if !vocabulary_store::valid_description(description) {
        errors.insert(
            FIELD_DESCRIPTION.to_string(),
            format!(
                "Description is longer than {} bytes",
                vocabulary_store::MAX_DESCRIPTION_BYTES
            ),
        );
    }
    let position = match controlplane::decode_field(&FieldKind::Int, input(raw, FIELD_POSITION)) {
        Ok(FieldValue::Int(n)) => i16::try_from(n).ok(),
        _ => None,
    };
    match (errors.is_empty(), position) {
        (true, Some(position)) => Ok((description.to_string(), position)),
        (_, position) => {
            if position.is_none() {
                errors.insert(
                    FIELD_POSITION.to_string(),
                    format!(
                        "Position must be a whole number from {} to {}",
                        i16::MIN,
                        i16::MAX
                    ),
                );
            }
            Err(errors)
        }
    }
}

/// The Remap target: a value name, or [`NO_TARGET`] (sent to the store as empty) for a flag or a
/// priority. Whether the value is live is the store's check.
fn remap_target(
    kind: Kind,
    raw: &BTreeMap<String, String>,
) -> Result<String, BTreeMap<String, String>> {
    match input(raw, FIELD_TARGET) {
        "" => Err(field_error(FIELD_TARGET, "Pick a value".to_string())),
        NO_TARGET if kind == Kind::Type => Err(field_error(
            FIELD_TARGET,
            "A type cannot be cleared: pick a live type.".to_string(),
        )),
        NO_TARGET => Ok(String::new()),
        to if vocabulary_store::valid_name(to) => Ok(to.to_string()),
        _ => Err(field_error(FIELD_TARGET, "Pick a live value.".to_string())),
    }
}

fn field(key: &str, label: &str, kind: FieldKind, required: bool) -> Field {
    Field {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        required,
        help: None,
        default: None,
        readonly: false,
        mono: false,
        placeholder: None,
    }
}

fn form(
    title: String,
    fields: Vec<Field>,
    submit: &str,
    revision: Option<i32>,
    note: Option<String>,
) -> FormSpec {
    FormSpec {
        fields,
        hidden: BTreeMap::new(),
        submit_label: submit.to_string(),
        note,
        revision: revision.and_then(|v| u64::try_from(v).ok()),
        title: Some(title),
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

fn name_field(key: &str, label: &str) -> Field {
    Field {
        mono: true,
        placeholder: Some(NAME_PLACEHOLDER.to_string()),
        help: Some(format!("{NAME_RULE}.")),
        ..field(key, label, FieldKind::String, true)
    }
}

fn description_field(default: Option<&str>) -> Field {
    Field {
        help: Some(format!(
            "At most {} bytes.",
            vocabulary_store::MAX_DESCRIPTION_BYTES
        )),
        default: default.map(str::to_string),
        ..field(FIELD_DESCRIPTION, "Description", FieldKind::String, false)
    }
}

fn position_field(default: i16) -> Field {
    Field {
        mono: true,
        default: Some(default.to_string()),
        help: Some("Orders the list; a priority's position also orders ready work.".to_string()),
        ..field(FIELD_POSITION, "Position", FieldKind::Int, true)
    }
}

/// The New value modal of `kind`'s panel.
pub(crate) fn add_form(kind: Kind) -> FormSpec {
    form(
        format!("New {}", kind.as_str()),
        vec![
            name_field(FIELD_NAME, "Name"),
            description_field(None),
            position_field(1),
        ],
        "Create",
        None,
        None,
    )
}

/// Edit of `row` at the version its row showed.
pub(crate) fn edit_form(row: &ValueRow, version: i32) -> FormSpec {
    form(
        format!("Edit {}", row.name),
        vec![
            description_field(Some(&row.description)),
            position_field(row.position),
        ],
        "Save",
        Some(version),
        None,
    )
}

pub(crate) fn rename_form(name: &str, version: i32) -> FormSpec {
    form(
        format!("Rename {name}?"),
        vec![name_field(FIELD_NEW_NAME, "New name")],
        "Rename",
        Some(version),
        Some(format!(
            "Items holding {name} are moved to the new name in three steps, one history entry each; the move briefly blocks writes to those items. If it stops part way: finish with Remap {name} → new name, then Delete {name}."
        )),
    )
}

pub(crate) fn remap_form(name: &str, version: i32, targets: Vec<String>) -> FormSpec {
    form(
        format!("Remap {name}?"),
        vec![field(FIELD_TARGET, "Move its items onto", FieldKind::Enum(targets), true)],
        "Remap",
        Some(version),
        Some(format!(
            "Every item holding {name} is moved in one transaction, one history entry each; it briefly blocks writes to those items."
        )),
    )
}

fn confirm(title: String, body: String, tone: ConfirmTone, label: &str) -> ConfirmSpec {
    ConfirmSpec {
        title,
        body,
        tone,
        impact: Vec::new(),
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: label.to_string(),
    }
}

pub(crate) fn archive_confirm(name: &str, archive: bool) -> ConfirmSpec {
    if archive {
        confirm(
            format!("Archive {name}?"),
            format!("Items holding {name} keep it; no write may set it until it is unarchived."),
            ConfirmTone::Warn,
            "Archive",
        )
    } else {
        confirm(
            format!("Unarchive {name}?"),
            format!("Writes may set {name} again."),
            ConfirmTone::Info,
            "Unarchive",
        )
    }
}

pub(crate) fn delete_confirm(name: &str) -> ConfirmSpec {
    confirm(
        format!("Delete {name}?"),
        "Refused while any item still holds it; remap its items first. The delete frees its slot in the table."
            .to_string(),
        ConfirmTone::Danger,
        "Delete",
    )
}

/// The row actions of a live or an archived value, in menu order: Rename only on a live one,
/// Remap and Delete only on an archived one.
fn row_verbs(archived: bool) -> &'static [Verb] {
    if archived {
        &[Verb::Edit, Verb::Unarchive, Verb::Remap, Verb::Delete]
    } else {
        &[Verb::Edit, Verb::Archive, Verb::Rename]
    }
}

/// Every write of the page, Operator only. Each row action is `prepare: true`: its modal is
/// built from the row's item, so the declared spec only fixes the variant.
fn actions() -> Vec<ActionDecl> {
    let action =
        |verb: Verb, kind: Kind, label: &str, icon: &str, order: i32, then: Then| ActionDecl {
            id: action_id(verb, kind),
            point: ActionPoint::TableRow(panel_of(kind).to_string()),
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
        };
    Kind::ALL
        .into_iter()
        .flat_map(|kind| {
            [
                ActionDecl {
                    point: ActionPoint::PanelTool(panel_of(kind).to_string()),
                    emphasis: Emphasis::Primary,
                    when_empty: true,
                    prepare: false,
                    ..action(
                        Verb::Add,
                        kind,
                        "New value",
                        "plus",
                        10,
                        Then::Form(add_form(kind)),
                    )
                },
                action(
                    Verb::Edit,
                    kind,
                    "Edit…",
                    "edit",
                    10,
                    Then::Form(edit_form(&placeholder_row(), 1)),
                ),
                action(
                    Verb::Archive,
                    kind,
                    "Archive…",
                    "ban",
                    20,
                    Then::Confirm(archive_confirm("", true)),
                ),
                action(
                    Verb::Unarchive,
                    kind,
                    "Unarchive…",
                    "refresh",
                    20,
                    Then::Confirm(archive_confirm("", false)),
                ),
                ActionDecl {
                    danger: true,
                    ..action(
                        Verb::Rename,
                        kind,
                        "Rename…",
                        "edit",
                        30,
                        Then::Form(rename_form("", 1)),
                    )
                },
                ActionDecl {
                    danger: true,
                    ..action(
                        Verb::Remap,
                        kind,
                        "Remap…",
                        "right",
                        40,
                        Then::Form(remap_form("", 1, vec![NO_TARGET.to_string()])),
                    )
                },
                ActionDecl {
                    danger: true,
                    ..action(
                        Verb::Delete,
                        kind,
                        "Delete…",
                        "trash",
                        50,
                        Then::Confirm(delete_confirm("")),
                    )
                },
            ]
        })
        .collect()
}

/// The declared Edit form's stand-in row; `prepare` draws the real one.
fn placeholder_row() -> ValueRow {
    ValueRow {
        name: String::new(),
        description: String::new(),
        position: 0,
        archived: false,
        version: 1,
    }
}
