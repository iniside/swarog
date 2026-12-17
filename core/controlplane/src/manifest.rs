//! What a module writes: the static manifest of its portal contributions.

use serde::{Deserialize, Serialize};

use crate::{Align, ConfirmSpec, DeclaredEnum, FormSpec, Link, Role, Variants, DECLARED_ENUMS};

// ---------------------------------------------------------------------------
// Manifest
// ---------------------------------------------------------------------------

/// A module's static declaration of everything it contributes to the portal.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub module: String,
    pub sections: Vec<NavSection>,
    pub entries: Vec<NavEntry>,
    pub pages: Vec<PageDecl>,
    pub entity_kinds: Vec<EntityKindDecl>,
    pub contributions: Vec<ContributionDecl>,
    pub actions: Vec<ActionDecl>,
    pub search: Vec<SearchDecl>,
    pub writes: bool,
}

impl Manifest {
    /// The one write rule, applied by `LocalFace::invoke`, the portal's admission and
    /// admincheck: `None` when `action` may write. An action that is not invoked
    /// ([`Then::invokes`]) writes nothing and is never refused. Any other action is refused
    /// when the module declares no `writes`, or when the contribution its point names declares
    /// `readonly`. An action this manifest does not declare is judged by `writes` alone.
    pub fn write_refusal(&self, action: &str) -> Option<WriteRefusal> {
        let Some(decl) = self.actions.iter().find(|a| a.id == action) else {
            return (!self.writes).then_some(WriteRefusal { readonly: None });
        };
        if !decl.then.invokes() {
            return None;
        }
        if !self.writes {
            return Some(WriteRefusal { readonly: None });
        }
        let on = decl.point.contribution()?;
        let text = self.contributions.iter().find(|c| c.id == on)?.readonly.as_ref()?;
        Some(WriteRefusal {
            readonly: Some((on.to_string(), text.clone())),
        })
    }

    /// Whether a `Then::Form` this manifest declares names `action` as one of its
    /// [`FormSpec::modes`]: the portal then draws the action in no menu and runs it only from
    /// that form.
    pub fn is_mode_action(&self, action: &str) -> bool {
        self.actions
            .iter()
            .any(|a| matches!(&a.then, Then::Form(spec) if spec.modes.iter().any(|m| m.action == action)))
    }
}

/// Why [`Manifest::write_refusal`] refuses an action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteRefusal {
    /// The read-only contribution the action sits on and its [`ContributionDecl::readonly`]
    /// text; `None` when the module declares no writes.
    pub readonly: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavSection {
    pub id: String,
    pub label: String,
    pub order: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavEntry {
    pub section: String,
    pub id: String,
    pub label: String,
    pub icon: String,
    pub order: i32,
    pub page: String,
    pub counter: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageDecl {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub head_actions: Vec<String>,
    /// Contribution ids rendered as one KPI tile row above `layout`.
    pub tiles: Vec<String>,
    pub layout: Layout,
    /// The page URL keys the portal forwards to the page's panels as `PanelQuery::params`;
    /// a key neither a page laying out the contribution nor its `Point::EntityTab::params`
    /// names never reaches its provider.
    pub params: Vec<String>,
}

variants! {
    drawn;
    /// Page layout; every string is a contribution id.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum Layout {
        Stack(Vec<String>),
        Grid21(Vec<String>, Vec<String>),
        Grid2(Vec<String>, Vec<String>),
        /// Each layout below the one before it.
        Rows(Vec<Layout>),
    }
}

impl Layout {
    /// Every contribution id the layout places, in declaration order.
    pub fn ids(&self) -> Vec<&String> {
        match self {
            Layout::Stack(ids) => ids.iter().collect(),
            Layout::Grid21(a, b) | Layout::Grid2(a, b) => a.iter().chain(b).collect(),
            Layout::Rows(rows) => rows.iter().flat_map(Layout::ids).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityKindDecl {
    pub kind: String,
    pub label: String,
    pub icon: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContributionDecl {
    pub id: String,
    pub point: Point,
    pub order: i32,
    pub title: String,
    pub icon: String,
    pub min_role: Role,
    pub cache_ttl_s: Option<u32>,
    pub deadline_ms: u32,
    /// Forces the panel's read-only state with this banner text, and an entity tab holding
    /// the contribution shows a lock.
    pub readonly: Option<String>,
}

variants! {
    drawn;
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum Point {
        Page(String),
        DashboardTile,
        DashboardAttention,
        DashboardPanel,
        /// Full width, below the attention and activity grid.
        DashboardWide,
        EntityHeader(String),
        /// `columns` 2 lays the tab's panels out in two columns; the portal reads it from the
        /// tab's first contribution by `order`. `params` are the URL keys the portal forwards
        /// to this contribution as `PanelQuery::params`, as a page's `PageDecl::params` do
        /// for the panels it lays out; any other key is dropped.
        EntityTab { kind: String, tab: String, tab_label: String, columns: u8, params: Vec<String> },
        EntityTabCount { kind: String, tab: String },
        /// A KPI tile in one row above the tab's panels.
        EntityTabTile { kind: String, tab: String },
        EntitySummary(String),
        /// A column the portal adds to every `DataTable` whose `list_columns_for` is `kind`,
        /// fetched once per table page with `PanelQuery::refs`; answers `Primitive::ColumnCells`.
        EntityListColumn { kind: String, label: String, align: Align },
        /// The text the portal draws for each `PanelQuery::refs` id of `kind` a slot's body
        /// names, asked only of the module whose manifest declares `kind`; answers
        /// `Primitive::ColumnCells` with one text cell per id it knows.
        EntityLabel { kind: String },
        NavCounter,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionDecl {
    pub id: String,
    pub point: ActionPoint,
    pub label: String,
    pub icon: String,
    pub order: i32,
    pub danger: bool,
    /// Runs on a set of selected rows through `InvokeCall::items`: valid only on an
    /// `ActionPoint::TableRow` with `prepare`, so its modal shows the set, and `Then::Confirm` or a
    /// `Then::Form` without modes ([`crate::multi_decl_error`]); the portal draws it only over a
    /// `selectable` `DataTable`.
    pub multi: bool,
    pub min_role: Role,
    pub then: Then,
    pub implemented: bool,
    /// At most one `Emphasis::Primary` per `PageDecl::head_actions`.
    pub emphasis: Emphasis,
    /// Draws the icon after the label; valid only on a `Then::Link` action.
    pub trailing_icon: bool,
    /// Draws the icon alone, the label kept as its accessible name; valid only on a
    /// `TableRow` action with an icon.
    pub icon_only: bool,
    /// Renders on an empty panel; valid only on a `PanelTool` action.
    pub when_empty: bool,
    /// The modal's spec comes from `Provider::prepare` for the bound item; the declared
    /// `Then::Confirm` or `Then::Form` fixes only its variant.
    pub prepare: bool,
}

variants! {
    drawn;
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum Emphasis {
        Primary,
        Default,
        Ghost,
    }
}

variants! {
    drawn;
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum ActionPoint {
        RowAction(String),
        HeaderAction(String),
        PageHead(String),
        /// A contribution id of the same module: the action renders in that panel's tools,
        /// bound to its `PropertyList::item` when it has one.
        PanelTool(String),
        /// A contribution id of the same module whose body is a `Primitive::WorkQueue`: the
        /// action renders on each `QueueItem` listing it, bound to that item's id.
        QueueRow(String),
        /// A contribution id of the same module: the action is the Save of that
        /// contribution's `Primitive::Form` and renders nowhere else. It is `Then::Invoke`.
        PanelForm(String),
        /// A contribution id of the same module whose body is a `Primitive::DataTable`: the
        /// action renders on each `Row` listing it, bound to the row's entity, else the
        /// panel's entity, and the row's `item`.
        TableRow(String),
    }
}

impl ActionPoint {
    /// The contribution id the point places its action on; `None` for a point placed by
    /// entity kind or page.
    pub fn contribution(&self) -> Option<&str> {
        match self {
            ActionPoint::PanelTool(c)
            | ActionPoint::QueueRow(c)
            | ActionPoint::PanelForm(c)
            | ActionPoint::TableRow(c) => Some(c),
            ActionPoint::RowAction(_) | ActionPoint::HeaderAction(_) | ActionPoint::PageHead(_) => None,
        }
    }
}

variants! {
    drawn;
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum Then {
        Invoke,
        Form(FormSpec),
        Confirm(ConfirmSpec),
        Link(Link),
        /// Copies the code block (`PropertyList::code`) of the panel its `ActionPoint::PanelTool`
        /// names to the clipboard, in the browser: no backend call, so it is never invoked,
        /// refused a write or audited.
        Copy,
    }
}

impl Then {
    /// Whether the action is invoked through `cp.invoke`; a link only navigates and a copy
    /// runs in the browser.
    pub fn invokes(&self) -> bool {
        match self {
            Then::Invoke | Then::Form(_) | Then::Confirm(_) => true,
            Then::Link(_) | Then::Copy => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchDecl {
    pub kind: String,
    pub label: String,
    pub icon: String,
    pub deadline_ms: u32,
}
