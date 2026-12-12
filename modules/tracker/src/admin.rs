//! The vocabulary page of the operator portal: a `controlplane::Provider` with one platform page
//! "Tracker vocabulary" of three panels (types, flags, priorities), each a table of every value
//! with its description, position, the items holding it and its state. The panels only read;
//! the actions land with step 8 of the plan. Viewers read, the writes are the Operator's.

use std::collections::HashMap;

use async_trait::async_trait;
use controlplane::order;
use controlplane::{
    Align, Cell, CellKind, Column, ContributionDecl, DataTable, InvokeCall, InvokeOutcome, Layout,
    Manifest, NavEntry, Noun, PageDecl, PageInfo, PanelBody, PanelQuery, Point, Primitive,
    Provider, Role, Row, SearchHit, SearchQuery, Tone, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::Error;
use pgpipe::Pipe;

use crate::vocabulary_store::{self, Kind, ValueRow};

pub(crate) const MODULE: &str = "tracker";
pub(crate) const PAGE: &str = "tracker-vocabulary";
pub(crate) const TYPES: &str = "vocabulary-types";
pub(crate) const FLAGS: &str = "vocabulary-flags";
pub(crate) const PRIORITIES: &str = "vocabulary-priorities";

pub(crate) struct TrackerAdmin {
    pipe: Pipe,
}

impl TrackerAdmin {
    pub(crate) fn new(pipe: Pipe) -> TrackerAdmin {
        TrackerAdmin { pipe }
    }

    async fn vocabulary_panel(&self, kind: Kind) -> Result<PanelBody, Error> {
        let internal =
            |e: pgpipe::Error| Error::unavailable(format!("tracker vocabulary read failed: {e}"));
        let values = vocabulary_store::values(&self.pipe, kind)
            .await
            .map_err(internal)?;
        let counts = vocabulary_store::holder_counts(&self.pipe, kind)
            .await
            .map_err(internal)?;
        Ok(vocabulary_body(kind, &values, &counts))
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
            item: Some(v.name.clone()),
            actions: Vec::new(),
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
            icon: "tag".to_string(),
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
        actions: Vec::new(),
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

    /// No action is declared yet (the vocabulary writes land with the next step).
    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, Error> {
        Err(Error::not_found(format!(
            "{MODULE} has no action {:?}",
            req.action
        )))
    }
}
