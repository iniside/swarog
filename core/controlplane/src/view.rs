//! View-model DTOs the operator portal renders: tables, tiles, timelines, queues and
//! banners.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    DeclaredEnum, EntityRef, FormSpec, ReasonReq, Variants, DECLARED_ENUMS, EVENT_LOG_PAGE, EVENT_LOG_PAGE_MODULE,
    PAGE_PARAM_SEARCH,
};

variants! {
    drawn;
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum Link {
        Page { module: String, page: String, params: BTreeMap<String, String> },
        Entity(EntityRef),
        /// The `tab` of `entity`'s page with `params` in its URL; the keys the tab's
        /// `Point::EntityTab::params` declare reach its panels' `PanelQuery::params`. A
        /// `tab` key in `params` is dropped: `tab` names the tab. A `tab` the page does not
        /// have opens its first tab, which receives the params only if it declares them.
        EntityTab { entity: EntityRef, tab: String, params: BTreeMap<String, String> },
    }
}

/// The dashboard's "\<X> purges pending" attention item of a module that tombstones deleted
/// users and drains them with a sweep subscription: no item at 0 pending, so the dashboard
/// draws nothing, otherwise one warn item naming the backlog and the oldest tombstone's day,
/// linking the Events page filtered to `sweep_sub`, whose lag and pause state explain a
/// backlog. `oldest` is the oldest tombstone's UTC day, `YYYY-MM-DD`, drawn as given. Each
/// purging module's admin provider calls this rather than drawing its own.
pub fn purge_backlog_body(title: &str, pending: i64, oldest: &str, sweep_sub: &str) -> PanelBody {
    if pending == 0 {
        return PanelBody::new(Primitive::AttentionItems(Vec::new()));
    }
    let users = if pending == 1 {
        "1 user".to_string()
    } else {
        format!("{pending} users")
    };
    PanelBody::new(Primitive::AttentionItems(vec![AttentionItem {
        severity: Severity::Warn,
        title: title.to_string(),
        text: format!("{users} awaiting sweep · oldest {oldest}"),
        link: Link::Page {
            module: EVENT_LOG_PAGE_MODULE.to_string(),
            page: EVENT_LOG_PAGE.to_string(),
            params: BTreeMap::from([(PAGE_PARAM_SEARCH.to_string(), sweep_sub.to_string())]),
        },
        action_label: "Events".to_string(),
        since: String::new(),
    }]))
}

/// A portal row's relative age from whole seconds, truncated to the largest unit that fits:
/// `"now"` under a minute, then `"N min ago"`, `"N h ago"`, `"N d ago"`. A negative age
/// (a writer's clock ahead of the reader's) reads as `"now"`.
pub fn ago(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => "now".to_string(),
        s if s < 3_600 => format!("{} min ago", s / 60),
        s if s < 86_400 => format!("{} h ago", s / 3_600),
        s => format!("{} d ago", s / 86_400),
    }
}

variants! {
    drawn;
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub enum TimeRange {
        H1,
        H24,
        D7,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmSpec {
    pub title: String,
    pub body: String,
    pub tone: ConfirmTone,
    pub impact: Vec<(String, Cell)>,
    pub reason: ReasonReq,
    /// The reason input's placeholder.
    pub reason_hint: Option<String>,
    pub type_to_confirm: Option<String>,
    pub confirm_label: String,
}

variants! {
    drawn;
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum ConfirmTone {
        Danger,
        Warn,
        Info,
    }
}

// ---------------------------------------------------------------------------
// Primitive
// ---------------------------------------------------------------------------

variants! {
    drawn;
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum Tone {
        Ok,
        Warn,
        Err,
        Info,
        Accent,
    }
}

variants! {
    drawn;
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum Align {
        Left,
        Right,
    }
}

variants! {
    drawn;
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum CellKind {
        Text,
        Mono,
        Badge,
        Ref,
        Number,
        Bytes,
        Time,
        User,
        /// Dimmed plain text.
        Muted,
        /// A plain badge: no status colour unless `tone` sets one.
        Label,
        /// Dimmed monospace text.
        MonoMuted,
        /// A display-only switch, on when `value` is `"true"`; the value is not drawn.
        Toggle,
        /// Bold plain text.
        Strong,
        /// Secondary plain text, drawn `span.dim`; not a time.
        Dim,
    }
}

/// One value; numbers arrive preformatted by the module.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell {
    pub kind: CellKind,
    pub value: String,
    pub tone: Option<Tone>,
    pub link: Option<Link>,
    /// A fill percentage drawn as a bar before the value; the portal clamps it to 100. With
    /// a bar, `tone` colours the fill only.
    pub bar: Option<u8>,
    /// Further values drawn after this one in the same place, space-separated.
    pub more: Vec<Cell>,
    /// This value and its `more` sit on one aligned line.
    pub row: bool,
    /// An entity whose label the cell draws without linking it, when `value` is its id; a
    /// label that does not resolve draws `value`. A cell holds a `link` or a `label`, never
    /// both: the portal refuses a provider answer carrying both.
    pub label: Option<EntityRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    pub key: String,
    pub label: String,
    pub kind: CellKind,
    pub sortable: bool,
    pub align: Align,
    /// Set on the column the rows are ordered by.
    pub sorted: Option<SortDir>,
    /// Long values wrap instead of staying on one line.
    pub wrap: bool,
}

variants! {
    drawn;
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum SortDir {
        Asc,
        Desc,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub entity: Option<EntityRef>,
    pub cells: Vec<Cell>,
    pub highlight: bool,
    /// The element the row's `ActionPoint::TableRow` actions act on.
    pub item: Option<String>,
    /// `ActionDecl` ids of `ActionPoint::TableRow` actions.
    pub actions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageInfo {
    pub next_cursor: Option<String>,
    pub size: u32,
    pub total: Option<u64>,
}

variants! {
    drawn;
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum FilterKind {
        Enum(Vec<String>),
        Text,
        Range,
        Bool,
        Ref(String),
        /// A toolbar select over these options; its empty first option narrows nothing.
        Select(Vec<String>),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterDef {
    pub key: String,
    pub label: String,
    pub kind: FilterKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataTable {
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    pub page: PageInfo,
    pub filters: Vec<FilterDef>,
    pub search_placeholder: Option<String>,
    /// Draws a row checkbox only when the panel also has a `multi` action.
    pub selectable: bool,
    /// The entity kind whose `EntityListColumn` contributions apply to this table.
    pub list_columns_for: Option<String>,
    /// The index in `columns` the `EntityListColumn` columns are inserted at; past the
    /// end appends them.
    pub list_columns_at: usize,
    /// The noun the foot counts rows in; `None` counts "rows".
    pub item_noun: Option<Noun>,
}

/// A counted noun: `one` names a count of exactly 1, `many` every other count.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Noun {
    pub one: String,
    pub many: String,
}

impl Noun {
    pub fn new(one: &str, many: &str) -> Noun {
        Noun {
            one: one.to_string(),
            many: many.to_string(),
        }
    }

    /// The form that agrees with `count`.
    pub fn of(&self, count: u64) -> &str {
        if count == 1 {
            &self.one
        } else {
            &self.many
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyList {
    pub items: Vec<(String, Cell)>,
    pub columns: u8,
    /// The element the panel's `PanelTool` actions act on.
    pub item: Option<String>,
    /// Plain text shown below the items as a code block; the provider bounds its size.
    pub code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delta {
    pub value: String,
    pub period: String,
    /// The colour of `value`: `Ok` a good change, `Err` a bad one, `Warn` a worrying rise;
    /// `Info` and `None` neutral.
    pub tone: Option<Tone>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KpiTile {
    pub label: String,
    pub value: String,
    pub unit: Option<String>,
    pub delta: Option<Delta>,
    pub series: Vec<f64>,
    /// The sparkline's colour.
    pub spark: Palette,
    pub capacity: Option<(f64, f64)>,
    pub link: Option<Link>,
}

variants! {
    drawn;
    /// The chart colours a module may pick: the design-system `--chart-1`, `--chart-2` and
    /// `--warn` tokens.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum Palette {
        Chart1,
        Chart2,
        Warn,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineEntry {
    /// RFC 3339, UTC.
    pub at: String,
    pub actor: Option<Cell>,
    /// Bold, before `verb`.
    pub title: Option<String>,
    pub verb: String,
    pub target: Option<EntityRef>,
    /// Plain text.
    pub summary: String,
    /// Drawn after `summary`.
    pub badges: Vec<Cell>,
    pub detail: Option<String>,
    pub icon: String,
    pub tone: Option<Tone>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timeline {
    pub entries: Vec<TimelineEntry>,
    pub cursor_before: Option<String>,
    pub live: bool,
    /// Draws a label above each day's entries.
    pub days: bool,
    /// Each entry's time shows its date ("Oct 14") instead of its time of day.
    pub date_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueState {
    pub key: String,
    pub label: String,
    pub count: u64,
    pub tone: Option<Tone>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueItem {
    pub id: String,
    pub entity: Option<EntityRef>,
    pub state: String,
    pub attempts: u32,
    pub max_attempts: u32,
    pub next_attempt_at: Option<String>,
    pub last_error: Option<String>,
    pub payload_preview: Option<String>,
    /// `ActionDecl` ids of `ActionPoint::QueueRow` actions.
    pub actions: Vec<String>,
    /// One per `WorkQueue::columns`, in order.
    pub cells: Vec<Cell>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkQueue {
    pub states: Vec<QueueState>,
    pub selected: String,
    pub items: Vec<QueueItem>,
    /// The header of the `QueueItem::id` column.
    pub item_label: String,
    /// The noun the foot counts items in.
    pub item_noun: Noun,
    /// Drawn between the id and the state columns.
    pub columns: Vec<Column>,
    /// `total` is the selected state's count, `None` when search or a filter narrows it.
    pub page: PageInfo,
    pub filters: Vec<FilterDef>,
    pub search_placeholder: Option<String>,
    /// Declared intent only: the portal draws no checkboxes on a queue, because `multi` is
    /// honoured on `TableRow` actions only.
    pub selectable: bool,
}

variants! {
    drawn;
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum ServiceState {
        Running,
        Degraded,
        Restarting,
        Crashed,
        Down,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceItem {
    pub name: String,
    pub state: ServiceState,
    pub version: Option<String>,
    /// The right-hand value, formatted by the provider ("33 ms", "lag 4 s").
    pub value: Option<String>,
    pub uptime: Option<String>,
    pub note: Option<String>,
    pub history: Vec<(String, ServiceState)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceStatus {
    pub items: Vec<ServiceItem>,
    /// 2 splits the list into two columns; any other value renders one.
    pub columns: u8,
    /// The header of the items' `value` column.
    pub value_label: Option<String>,
}

variants! {
    drawn;
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum Axis {
        Left,
        Right,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Series {
    pub label: String,
    pub unit: String,
    pub values: Vec<f64>,
    pub axis: Axis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimeSeriesChart {
    pub buckets: Vec<String>,
    pub series: Vec<Series>,
}

variants! {
    drawn;
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum Severity {
        Err,
        Warn,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttentionItem {
    pub severity: Severity,
    pub title: String,
    pub text: String,
    pub link: Link,
    pub action_label: String,
    pub since: String,
}

/// A show-once secret; `Debug` redacts `value`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretReveal {
    pub label: String,
    pub value: String,
    pub hint: Option<String>,
    pub expires_at: Option<String>,
    /// A plain-text line below the secret.
    pub extra: Option<String>,
}

impl std::fmt::Debug for SecretReveal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretReveal")
            .field("label", &self.label)
            .field("value", &"<redacted>")
            .field("hint", &self.hint)
            .field("expires_at", &self.expires_at)
            .field("extra", &self.extra)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityHeader {
    pub title: String,
    /// Replaces the entity id in the page's last breadcrumb; `title` when absent.
    pub crumb: Option<String>,
    pub subtitle: String,
    pub status: Option<Cell>,
    /// Drawn after `status`.
    pub badges: Vec<Cell>,
    pub avatar_seed: String,
}

/// A panel's answer: its primitive plus the plain-text chrome around it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PanelBody {
    pub primitive: Primitive,
    /// Muted text right of the title.
    pub meta: Option<String>,
    /// Joined to the declared `ContributionDecl::title` with ": " by the portal; omitted with its separator when absent.
    pub heading: Option<String>,
    /// Muted text in the tools row.
    pub note: Option<String>,
    /// Shown only while the panel is `ok` or `readonly`.
    pub banner: Option<Banner>,
    /// Text in the panel's foot.
    pub foot: Option<String>,
    /// A plain badge in the tools row.
    pub tag: Option<String>,
}

impl PanelBody {
    pub fn new(primitive: Primitive) -> PanelBody {
        PanelBody {
            primitive,
            meta: None,
            heading: None,
            note: None,
            banner: None,
            foot: None,
            tag: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Banner {
    pub tone: Tone,
    pub text: String,
}

variants! {
    drawn;
    /// The closed set of things a panel can return.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    pub enum Primitive {
        DataTable(DataTable),
        PropertyList(PropertyList),
        KpiTile(KpiTile),
        /// One KPI tile per entry, for a number of tiles the data decides.
        KpiTiles(Vec<KpiTile>),
        Timeline(Timeline),
        Form(FormSpec),
        WorkQueue(WorkQueue),
        ServiceStatus(ServiceStatus),
        TimeSeriesChart(TimeSeriesChart),
        AttentionItems(Vec<AttentionItem>),
        ColumnCells(BTreeMap<String, Cell>),
        Cell(Cell),
        EntityHeader(EntityHeader),
        Empty { title: String, detail: String },
    }
}
