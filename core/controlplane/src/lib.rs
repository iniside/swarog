//! `controlplane` — the admin control-plane contract. A module implements [`Provider`]
//! and contributes it to [`PROVIDER_SLOT`]; [`ControlPlane`] is one process's face over
//! its providers. No HTML crosses this contract.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// An enum's variant names, generated from the enum's own definition.
pub trait Variants {
    /// The enum's name.
    const NAME: &'static str;
    /// Every variant, in declaration order.
    const VARIANTS: &'static [&'static str];
    /// This value's variant.
    fn variant(&self) -> &'static str;
}

/// An enum declared through `variants!`: its name, its variants, and whether the portal draws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeclaredEnum {
    pub name: &'static str,
    pub variants: &'static [&'static str],
    /// `true` for `variants! { drawn; .. }`, `false` for `variants! { undrawn; .. }`.
    pub drawn: bool,
}

#[linkme::distributed_slice]
static DECLARED_ENUMS: [DeclaredEnum];

/// Every enum declared through `variants!`, in no fixed order.
pub fn declared_enums() -> &'static [DeclaredEnum] {
    &DECLARED_ENUMS
}

/// Emits the enum as written plus its [`Variants`] impl, and registers it in
/// [`declared_enums`] as drawn or undrawn by the portal.
macro_rules! variants {
    (drawn; $($item:tt)*) => {
        variants!(@emit true; $($item)*);
    };
    (undrawn; $($item:tt)*) => {
        variants!(@emit false; $($item)*);
    };
    (
        @emit $drawn:literal;
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $(
                $(#[$vmeta:meta])*
                $variant:ident
                $( ( $($tuple:ty),* $(,)? ) )?
                $( { $( $(#[$fmeta:meta])* $field:ident : $fty:ty ),* $(,)? } )?
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis enum $name {
            $(
                $(#[$vmeta])*
                $variant
                $( ( $($tuple),* ) )?
                $( { $( $(#[$fmeta])* $field : $fty ),* } )?
            ),*
        }

        impl Variants for $name {
            const NAME: &'static str = stringify!($name);
            const VARIANTS: &'static [&'static str] = &[$(stringify!($variant)),*];

            fn variant(&self) -> &'static str {
                match self {
                    $(Self::$variant { .. } => stringify!($variant),)*
                }
            }
        }

        const _: () = {
            #[linkme::distributed_slice(DECLARED_ENUMS)]
            static ENTRY: DeclaredEnum = DeclaredEnum {
                name: <$name as Variants>::NAME,
                variants: <$name as Variants>::VARIANTS,
                drawn: $drawn,
            };
        };
    };
}

mod view;

pub use view::{
    ago, purge_backlog_body, Align, AttentionItem, Axis, Banner, Cell, CellKind, Column,
    ConfirmSpec, ConfirmTone, DataTable, Delta, EntityHeader, FilterDef, FilterKind, KpiTile, Link,
    Noun, PageInfo, Palette, PanelBody, Primitive, PropertyList, QueueItem, QueueState, Row,
    SecretReveal, Series, ServiceItem, ServiceState, ServiceStatus, Severity, SortDir, TimeRange,
    TimeSeriesChart, Timeline, TimelineEntry, Tone, WorkQueue,
};

mod manifest;

pub use manifest::{
    ActionDecl, ActionPoint, ContributionDecl, Emphasis, EntityKindDecl, Layout, Manifest,
    NavEntry, NavSection, PageDecl, Point, SearchDecl, Then, WriteRefusal,
};

mod form;

pub use form::{
    decode_field, decode_money, duration_secs, encode_field, form_mode_error, form_mode_errors,
    form_spec_errors, multi_decl_error, Field, FieldError, FieldKind, FieldValue, FormMode,
    FormSpec, MoneyShapeError, ReasonReq, MAX_ITEM_BYTES, MAX_PANEL_REFS, MAX_SELECTED,
};

use form::items_refusal;
#[cfg(test)]
use form::DURATION_UNITS;

pub mod events;
pub mod order;

/// What a module writes: one static manifest plus the panel, search, invoke and prepare
/// handlers.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Static; does no I/O.
    fn manifest(&self) -> Manifest;
    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error>;
    async fn search(&self, req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error>;
    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error>;
    /// The spec a `prepare: true` action's modal shows for `req.item`, of the declared
    /// `Then` variant. Only actions declaring `prepare` are asked. It must write nothing:
    /// `ControlPlane::prepare` is `#[retry_safe]`, so a call may run more than once.
    async fn prepare(&self, req: PrepareCall) -> Result<Then, opsapi::Error> {
        Err(opsapi::Error::not_found(format!("{} prepares no action {:?}", req.module, req.action)))
    }
}

pub const PROVIDER_SLOT: contrib::Slot<Arc<dyn Provider>> =
    contrib::Slot::new("controlplane.provider");

/// One process's providers behind one face; implemented by core, never by a module.
#[rpc(prefix = "cp")]
#[async_trait]
pub trait ControlPlane: Send + Sync {
    #[retry_safe]
    async fn manifests(&self) -> Result<Vec<Manifest>, opsapi::Error>;
    #[retry_safe]
    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error>;
    #[retry_safe]
    async fn search(&self, req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error>;
    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error>;
    #[retry_safe]
    async fn prepare(&self, req: PrepareCall) -> Result<Then, opsapi::Error>;
}

/// A peer process's [`ControlPlane`] face.
#[derive(Clone)]
pub struct Source {
    pub peer: String,
    pub face: Arc<dyn ControlPlane>,
}

pub const SOURCE_SLOT: contrib::Slot<Source> = contrib::Slot::new("controlplane.source");

/// The fixed sidebar sections as `(id, label, order)`.
pub const SECTIONS: &[(&str, &str, i32)] = &[
    ("overview", "Overview", 0),
    ("players", "Players", 10),
    ("economy", "Economy", 30),
    ("platform", "Platform", 40),
];

/// One sidebar section after [`merge_sections`]; `owner` is the module whose declaration
/// won, `None` for a fixed [`SECTIONS`] entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergedSection<'a> {
    pub section: NavSection,
    pub owner: Option<&'a str>,
}

/// A module's section declaration that did not win its id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LostSection<'a> {
    pub module: &'a str,
    pub declared: &'a NavSection,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionMerge<'a> {
    /// Sorted by `(order, id)`.
    pub sections: Vec<MergedSection<'a>>,
    /// In merge order: by module name, then declaration order within a module.
    pub lost: Vec<LostSection<'a>>,
}

/// Merges [`SECTIONS`] with every manifest's `sections`. A fixed section wins its id;
/// otherwise the lexicographically smallest module wins, with its first declaration on a
/// repeat within that module.
pub fn merge_sections<'a>(manifests: impl IntoIterator<Item = &'a Manifest>) -> SectionMerge<'a> {
    let mut by_id: BTreeMap<String, MergedSection<'a>> = SECTIONS
        .iter()
        .map(|(id, label, order)| {
            let section = NavSection { id: id.to_string(), label: label.to_string(), order: *order };
            (id.to_string(), MergedSection { section, owner: None })
        })
        .collect();
    let mut declared: Vec<(&'a str, &'a NavSection)> = manifests
        .into_iter()
        .flat_map(|m| m.sections.iter().map(move |s| (m.module.as_str(), s)))
        .collect();
    declared.sort_by(|a, b| a.0.cmp(b.0));
    let mut lost = Vec::new();
    for (module, section) in declared {
        if by_id.contains_key(&section.id) {
            lost.push(LostSection { module, declared: section });
        } else {
            by_id.insert(section.id.clone(), MergedSection { section: section.clone(), owner: Some(module) });
        }
    }
    let mut sections: Vec<MergedSection<'a>> = by_id.into_values().collect();
    sections.sort_by(|a, b| (a.section.order, &a.section.id).cmp(&(b.section.order, &b.section.id)));
    SectionMerge { sections, lost }
}

/// The default [`ContributionDecl::deadline_ms`].
pub const DEFAULT_PANEL_DEADLINE_MS: u32 = 2000;
/// The default [`SearchDecl::deadline_ms`].
pub const DEFAULT_SEARCH_DEADLINE_MS: u32 = 800;
/// The byte cap every writing provider applies to each `InvokeCall::input` value before
/// it reads one.
pub const MAX_INPUT_VALUE_BYTES: usize = 4096;

/// Every value of a writing provider's `InvokeCall::input` is at most
/// [`MAX_INPUT_VALUE_BYTES`]; a writer calls this before it reads one.
pub fn input_within_cap(input: &BTreeMap<String, String>) -> bool {
    input.values().all(|v| v.len() <= MAX_INPUT_VALUE_BYTES)
}

/// The portal's bound on one `prepare` or `invoke` round trip; past it the portal gives up:
/// a `prepare` is answered as retryable, an `invoke` as outcome unknown. A provider keeps its
/// own work for one call under it, with room for the round trip.
pub const INVOKE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

/// The hash every FAKE stand-in for data the backend does not store is drawn from: a pure
/// function of `salt` and an entity id, reading no clock and no random source.
pub fn fake_hash(salt: &str, id: &str) -> u64 {
    // FNV-1a over u64 with wrapping arithmetic, not std's seeded hashers, so an id draws the
    // same fake on every platform, build and process.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in salt.bytes().chain([0]).chain(id.bytes()) {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Serves one process's local providers, dispatching each request by `req.module`.
pub struct LocalFace {
    manifests: Vec<Manifest>,
    by_module: BTreeMap<String, LocalProvider>,
}

struct LocalProvider {
    provider: Arc<dyn Provider>,
    manifest: Manifest,
}

impl LocalFace {
    /// Reads every provider's manifest once. Panics when two providers declare the same
    /// `Manifest.module`.
    pub fn new(providers: Vec<Arc<dyn Provider>>) -> Self {
        let mut manifests = Vec::with_capacity(providers.len());
        let mut by_module = BTreeMap::new();
        for provider in providers {
            let manifest = provider.manifest();
            let local = LocalProvider { provider, manifest: manifest.clone() };
            // Startup-only: a duplicate makes routing ambiguous, so the process refuses to boot.
            if by_module.insert(manifest.module.clone(), local).is_some() {
                panic!("controlplane: two providers declare module {:?}", manifest.module);
            }
            manifests.push(manifest);
        }
        LocalFace { manifests, by_module }
    }

    fn local(&self, module: &str) -> Result<&LocalProvider, opsapi::Error> {
        self.by_module.get(module).ok_or_else(|| {
            opsapi::Error::not_found(format!("no control-plane provider for module {module:?}"))
        })
    }
}

#[async_trait]
impl ControlPlane for LocalFace {
    async fn manifests(&self) -> Result<Vec<Manifest>, opsapi::Error> {
        Ok(self.manifests.clone())
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        if req.refs.len() > MAX_PANEL_REFS {
            return Err(opsapi::Error::invalid(format!(
                "control-plane panel request carries {} refs, over the cap of {MAX_PANEL_REFS}",
                req.refs.len()
            )));
        }
        let mut body = self.local(&req.module)?.provider.panel(req).await?;
        make_finite(&mut body.primitive);
        Ok(body)
    }

    async fn search(&self, req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        self.local(&req.module)?.provider.search(req).await
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        let local = self.local(&req.module)?;
        if local.manifest.actions.iter().any(|a| a.id == req.action && !a.then.invokes()) {
            return Err(opsapi::Error::invalid(format!(
                "control-plane action {:?} of module {:?} is a link or a copy and has no invoke",
                req.action, req.module
            )));
        }
        if let Some(msg) = items_refusal(&local.manifest, &req.action, req.item.as_ref(), &req.items) {
            return Err(opsapi::Error::invalid(msg));
        }
        // `Manifest::write_refusal` is the one write authority: an invoke it refuses never
        // reaches the provider.
        if let Some(refusal) = local.manifest.write_refusal(&req.action) {
            return Err(opsapi::Error::forbidden(match refusal.readonly {
                None => format!("control-plane module {:?} does not declare writes", req.module),
                Some((contribution, _)) => {
                    format!("control-plane contribution {contribution:?} of module {:?} is read-only", req.module)
                }
            }));
        }
        local.provider.invoke(req).await
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, opsapi::Error> {
        let local = self.local(&req.module)?;
        if let Some(msg) = items_refusal(&local.manifest, &req.action, req.item.as_ref(), &req.items) {
            return Err(opsapi::Error::invalid(msg));
        }
        local.provider.prepare(req).await
    }
}

// serde_json writes a non-finite f64 as `null`, which then fails to decode as f64.
fn make_finite(primitive: &mut Primitive) {
    fn fix(value: &mut f64) {
        if !value.is_finite() {
            *value = 0.0;
        }
    }
    fn fix_tile(tile: &mut KpiTile) {
        tile.series.iter_mut().for_each(fix);
        if let Some((used, total)) = &mut tile.capacity {
            fix(used);
            fix(total);
        }
    }
    match primitive {
        Primitive::KpiTile(tile) => fix_tile(tile),
        Primitive::KpiTiles(tiles) => tiles.iter_mut().for_each(fix_tile),
        Primitive::TimeSeriesChart(chart) => {
            for series in &mut chart.series {
                series.values.iter_mut().for_each(fix);
            }
        }
        Primitive::DataTable(_)
        | Primitive::PropertyList(_)
        | Primitive::Timeline(_)
        | Primitive::Form(_)
        | Primitive::WorkQueue(_)
        | Primitive::ServiceStatus(_)
        | Primitive::AttentionItems(_)
        | Primitive::ColumnCells(_)
        | Primitive::Cell(_)
        | Primitive::EntityHeader(_)
        | Primitive::Empty { .. } => {}
    }
}

// ---------------------------------------------------------------------------
// Roles
// ---------------------------------------------------------------------------

variants! {
    drawn;
    /// Operator role, ordered `Viewer < Operator < Admin`. Only the portal compares roles.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    pub enum Role {
        Viewer,
        Operator,
        Admin,
    }
}

// ---------------------------------------------------------------------------
// Requests and outcomes
// ---------------------------------------------------------------------------

/// An entity reference, rendered as `kind:id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityRef {
    pub kind: String,
    pub id: String,
}

/// The `Link::Page` param the portal passes to each of the page's panels as
/// `PanelQuery::search`.
pub const PAGE_PARAM_SEARCH: &str = "q";
/// The `Link::Page` param the portal passes to each of the page's panels as
/// `PanelQuery::queue_state`.
pub const PAGE_PARAM_QUEUE_STATE: &str = "state";
/// The module of core admin's Events page, the `Link::Page` target for event-plane state.
pub const EVENT_LOG_PAGE_MODULE: &str = "core.events";
/// The page id of core admin's Events page within `EVENT_LOG_PAGE_MODULE`.
pub const EVENT_LOG_PAGE: &str = "events";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelQuery {
    pub module: String,
    pub contribution: String,
    pub entity: Option<EntityRef>,
    /// A data table's search text.
    pub search: Option<String>,
    /// A data table's next-page cursor, from `PageInfo::next_cursor`.
    pub cursor: Option<String>,
    /// The timeline position older entries are read from, from `Timeline::cursor_before`.
    pub before: Option<String>,
    /// The selected work-queue state, a `QueueState::key`.
    pub queue_state: Option<String>,
    /// The dashboard's time range: `Some` on every dashboard-point request, `None`
    /// elsewhere. A contribution may ignore it.
    pub range: Option<TimeRange>,
    /// Module-specific keys only.
    pub params: BTreeMap<String, String>,
    /// The distinct entity ids an `EntityListColumn` answers for one table page, or an
    /// `EntityLabel` for one slot's body, in first-drawn order, at most [`MAX_PANEL_REFS`];
    /// empty on every other request.
    pub refs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchQuery {
    pub module: String,
    pub kind: String,
    pub q: String,
    pub limit: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    /// The hit's one destination: an entity's page or a module page.
    pub link: Link,
    pub title: String,
    pub subtitle: String,
    pub badge: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvokeCall {
    pub module: String,
    pub action: String,
    pub entity: Option<EntityRef>,
    pub input: BTreeMap<String, String>,
    pub expected_revision: Option<u64>,
    pub reason: Option<String>,
    /// The calling operator's login, set by the portal from the session, at most
    /// [`MAX_OPERATOR_BYTES`]. A provider may store it as the author of what the call writes.
    pub operator: String,
    /// The bound element: a `PropertyList::item` or a `QueueItem::id`. Unverified: the
    /// module checks it against its own data.
    pub item: Option<String>,
    /// The elements a `multi` action was confirmed on, at most [`MAX_SELECTED`], each within
    /// [`MAX_ITEM_BYTES`]; empty otherwise. `item` is `None` when this is non-empty:
    /// [`LocalFace`] refuses a call that breaks any of these.
    pub items: Vec<String>,
    /// The module's de-duplication key: equal for a repeat of one logical submit, new for
    /// a deliberate repeat.
    pub request_id: Option<String>,
}

/// The upper bound, in bytes, of an operator login: enforced at login creation by
/// `core/admin`, so every `InvokeCall::operator` / `PrepareCall::operator` fits. A provider
/// that stores the operator sizes its column check by this constant.
pub const MAX_OPERATOR_BYTES: usize = 128;

/// Asks for the spec of a `prepare: true` action's modal, bound to the element the
/// operator opened it on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrepareCall {
    pub module: String,
    pub action: String,
    pub entity: Option<EntityRef>,
    /// As `InvokeCall::item`; the provider builds the text from it, never from a fresh read
    /// of the element current now.
    pub item: Option<String>,
    /// As `InvokeCall::items`.
    pub items: Vec<String>,
    /// The calling operator's login, set by the portal from the session, at most
    /// [`MAX_OPERATOR_BYTES`].
    pub operator: String,
}

variants! {
    undrawn;
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum InvokeOutcome {
        Ok { message: String, reveal: Option<Box<SecretReveal>>, redirect: Option<Link> },
        FieldErrors(BTreeMap<String, String>),
        Conflict { current_revision: u64 },
        /// The request was valid but there was nothing to do.
        NoOp { message: String },
    }
}

#[cfg(test)]
mod tests;
