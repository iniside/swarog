//! Local DTOs and request inputs for `trackerapi` (`api/tracker/api/src/{lib.rs,item_types.rs,documents.rs}`):
//! the portal shares no workspace crate with Swarog modules (`archcheck` Rule 24).

use std::collections::BTreeMap;

use serde::Deserialize;

pub(crate) const MAX_PAGE_LIMIT: i64 = 100;
pub(crate) const DEFAULT_PAGE_LIMIT: i64 = 50;
pub(crate) const MAX_REVISION_PAGE: i64 = 4;
pub(crate) const MAX_SHOWN: usize = 200;

pub(crate) const STATES: [&str; 8] = [
    "open",
    "in-progress",
    "needs-decision",
    "needs-check",
    "blocked",
    "done",
    "obsolete",
    "duplicate",
];

/// `trackerapi::DEFAULT_SCOPE_MODE`: the scope mode of a project that never set one.
pub(crate) const DEFAULT_SCOPE_MODE: &str = "warn";

pub(crate) const CLEARABLE: [&str; 5] = ["delegate", "area", "flags", "body", "priority"];

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Project {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) public: bool,
    pub(crate) actions: Vec<String>,
    pub(crate) repository: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct ProjectPage {
    pub(crate) projects: Vec<Project>,
    pub(crate) next: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Member {
    pub(crate) user: String,
    pub(crate) handle: String,
    pub(crate) role: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct Members {
    pub(crate) members: Vec<Member>,
    pub(crate) grantable: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Area {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) archived: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct Areas {
    pub(crate) areas: Vec<Area>,
}

/// `trackerapi::AreaPaths`: the path patterns one area holds, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct AreaPaths {
    pub(crate) area: String,
    pub(crate) patterns: Vec<String>,
}

/// `trackerapi::ScopeMode`: a project's scope mode (`off`, `warn`, `enforce`); `updated_by` and `updated_at` are
/// empty while the project holds the default unset.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct ScopeMode {
    pub(crate) mode: String,
    pub(crate) updated_by: String,
    pub(crate) updated_at: String,
}

/// `trackerapi::AreaScope`: one live area with its path patterns.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct AreaScope {
    pub(crate) area: String,
    pub(crate) name: String,
    pub(crate) patterns: Vec<String>,
}

/// `trackerapi::StepScope`: the scope mode and the live areas with their patterns.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct StepScope {
    pub(crate) mode: ScopeMode,
    pub(crate) areas: Vec<AreaScope>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct VocabularyValue {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) position: i16,
    pub(crate) archived: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct Vocabulary {
    pub(crate) types: Vec<VocabularyValue>,
    pub(crate) flags: Vec<VocabularyValue>,
    pub(crate) priorities: Vec<VocabularyValue>,
    #[serde(default)]
    pub(crate) doc_types: Vec<VocabularyValue>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Item {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) project: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) item_type: String,
    pub(crate) priority: String,
    pub(crate) flags: Vec<String>,
    pub(crate) area: String,
    pub(crate) state: String,
    pub(crate) decision_subject: String,
    pub(crate) owner: String,
    pub(crate) delegate: String,
    pub(crate) version: i64,
    pub(crate) created_by: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    pub(crate) claimed_by: String,
    pub(crate) claimed_for: String,
    pub(crate) claim_model: String,
    pub(crate) claim_expires_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct ItemSummary {
    pub(crate) key: String,
    #[serde(default)]
    pub(crate) id: Option<String>,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) body: Option<String>,
    #[serde(default)]
    pub(crate) item_type: Option<String>,
    #[serde(default)]
    pub(crate) priority: Option<String>,
    #[serde(default)]
    pub(crate) flags: Option<Vec<String>>,
    #[serde(default)]
    pub(crate) area: Option<String>,
    #[serde(default)]
    pub(crate) state: Option<String>,
    #[serde(default)]
    pub(crate) decision_subject: Option<String>,
    #[serde(default)]
    pub(crate) owner: Option<String>,
    #[serde(default)]
    pub(crate) delegate: Option<String>,
    #[serde(default)]
    pub(crate) version: Option<i64>,
    #[serde(default)]
    pub(crate) created_by: Option<String>,
    #[serde(default)]
    pub(crate) on_behalf_of: Option<String>,
    #[serde(default)]
    pub(crate) model: Option<String>,
    #[serde(default)]
    pub(crate) created_at: Option<String>,
    #[serde(default)]
    pub(crate) updated_at: Option<String>,
    #[serde(default)]
    pub(crate) claimed_by: Option<String>,
    #[serde(default)]
    pub(crate) claimed_for: Option<String>,
    #[serde(default)]
    pub(crate) claim_model: Option<String>,
    #[serde(default)]
    pub(crate) claim_expires_at: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct ItemPage {
    pub(crate) items: Vec<ItemSummary>,
    pub(crate) next: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct Candidate {
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) state: String,
    pub(crate) score: f32,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct CreateResult {
    pub(crate) created: Option<Item>,
    pub(crate) candidates: Vec<Candidate>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Comment {
    pub(crate) id: String,
    pub(crate) author: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) body: String,
    pub(crate) created_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct CommentPage {
    pub(crate) comments: Vec<Comment>,
    pub(crate) next: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Decision {
    pub(crate) id: String,
    pub(crate) item: String,
    pub(crate) document: String,
    pub(crate) recorded_by: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) decided_by: String,
    pub(crate) decided_at: String,
    pub(crate) what: String,
    pub(crate) quote: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct DecisionPage {
    pub(crate) decisions: Vec<Decision>,
    pub(crate) next: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Link {
    pub(crate) from: String,
    pub(crate) kind: String,
    pub(crate) to_kind: String,
    pub(crate) to: String,
    pub(crate) source: String,
    pub(crate) source_ref: String,
    pub(crate) created_by: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) created_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct LinkPage {
    pub(crate) links: Vec<Link>,
    pub(crate) next: String,
}

/// An item with an `implemented-by` link to the target `tracker.itemsLinkedTo` names; `plan` and `step` are empty
/// unless the item is a document's step task.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct LinkedItem {
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) state: String,
    pub(crate) plan: String,
    pub(crate) step: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct LinkedItems {
    pub(crate) items: Vec<LinkedItem>,
    pub(crate) more: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct ItemHistoryEntry {
    pub(crate) version: i64,
    pub(crate) actor: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) at: String,
    pub(crate) reason: String,
    pub(crate) changes: BTreeMap<String, Vec<serde_json::Value>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct ItemHistoryPage {
    pub(crate) entries: Vec<ItemHistoryEntry>,
    pub(crate) next: String,
}

/// A scope extension a step command recorded (`trackerapi::StepExtension`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct StepExtension {
    pub(crate) kind: String,
    pub(crate) value: String,
    pub(crate) why: String,
}

/// One logged `tracker step` command (`trackerapi::StepEvent`); `recorded_by` and `on_behalf_of` are handles.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct StepEvent {
    pub(crate) id: i64,
    pub(crate) command: String,
    pub(crate) exit_code: i32,
    pub(crate) state: String,
    pub(crate) detail: serde_json::Value,
    pub(crate) extensions: Vec<StepExtension>,
    pub(crate) recorded_by: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct StepEventPage {
    pub(crate) events: Vec<StepEvent>,
    pub(crate) next: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ItemDetail {
    pub(crate) item: Item,
    pub(crate) comments: Vec<Comment>,
    pub(crate) more_comments: bool,
    pub(crate) links: Vec<Link>,
    pub(crate) more_links: bool,
    pub(crate) decisions: Vec<Decision>,
    pub(crate) more_decisions: bool,
    #[serde(default)]
    pub(crate) next_comments: String,
    #[serde(default)]
    pub(crate) next_links: String,
    /// The item's place in its plan; present for a plan step's task only.
    #[serde(default)]
    pub(crate) plan_step: Option<ItemPlanStep>,
}

/// `trackerapi::ItemPlanStep`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct ItemPlanStep {
    pub(crate) document: String,
    pub(crate) step_id: String,
    #[serde(default)]
    pub(crate) version: i64,
    #[serde(default)]
    pub(crate) position: Option<i64>,
    #[serde(default)]
    pub(crate) tags: Vec<String>,
    #[serde(default)]
    pub(crate) edited_after_approval: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct CommitSummary {
    pub(crate) repository: String,
    pub(crate) signature: String,
    pub(crate) branch: Option<String>,
    pub(crate) pushed_by: Option<String>,
    pub(crate) committed_by: Option<String>,
    pub(crate) created_by: Option<String>,
    pub(crate) committed_at: Option<String>,
    pub(crate) subject: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) agent_type: Option<String>,
    pub(crate) session: Option<String>,
    pub(crate) kind: Option<String>,
    pub(crate) task_key: Option<String>,
    pub(crate) task_item: Option<String>,
    pub(crate) plan: Option<String>,
    pub(crate) step: Option<String>,
    pub(crate) trailers: Vec<(String, String)>,
    pub(crate) metadata_read: bool,
    pub(crate) seen_at: String,
    #[serde(default)]
    pub(crate) pushed_by_handle: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct CommitPage {
    pub(crate) commits: Vec<CommitSummary>,
    pub(crate) next: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct Document {
    pub(crate) id: String,
    pub(crate) slug: String,
    pub(crate) doc_type: String,
    pub(crate) status: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) version: i64,
    pub(crate) created_by: String,
    pub(crate) updated_by: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    /// The newest status change; none while the document holds the status it was created with.
    #[serde(default)]
    pub(crate) status_change: Option<DocumentStatusChange>,
    /// The body is composed from the plan's parts.
    #[serde(default)]
    pub(crate) structured: bool,
}

/// `trackerapi::DocumentStatusChange`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct DocumentStatusChange {
    pub(crate) from_status: String,
    pub(crate) status: String,
    pub(crate) changed_by: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) changed_at: String,
}

/// `trackerapi::DOC_STATUSES`: the statuses a document holds, in the order the status control lists them.
pub(crate) const DOC_STATUSES: [&str; 4] = ["draft", "waiting for approval", "in progress", "done"];

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct DocumentStep {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) state: String,
    pub(crate) claimed_for: Option<String>,
    #[serde(default)]
    pub(crate) position: Option<i64>,
    #[serde(default)]
    pub(crate) tags: Vec<String>,
    #[serde(default)]
    pub(crate) edited_after_approval: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct DocumentAddress {
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) state: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct DocumentDetail {
    pub(crate) document: Document,
    pub(crate) steps: Vec<DocumentStep>,
    pub(crate) commits: Vec<CommitSummary>,
    pub(crate) more_commits: bool,
    #[serde(default)]
    pub(crate) addresses: Vec<DocumentAddress>,
    #[serde(default)]
    pub(crate) decisions: Vec<Decision>,
    #[serde(default)]
    pub(crate) more_decisions: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct DocumentSummary {
    pub(crate) slug: String,
    pub(crate) doc_type: String,
    pub(crate) status: String,
    pub(crate) title: String,
    pub(crate) version: i64,
    pub(crate) updated_at: String,
    #[serde(default)]
    pub(crate) steps_total: i64,
    #[serde(default)]
    pub(crate) steps_done: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct DocumentPage {
    pub(crate) documents: Vec<DocumentSummary>,
    pub(crate) next: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct DocumentRevision {
    pub(crate) version: i64,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) author: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct RevisionPage {
    pub(crate) revisions: Vec<DocumentRevision>,
    pub(crate) next: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NewItem<'a> {
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
    pub(crate) item_type: &'a str,
    pub(crate) priority: &'a str,
    pub(crate) flags: &'a [String],
    pub(crate) area: &'a str,
    pub(crate) owner: &'a str,
    pub(crate) delegate: &'a str,
    pub(crate) on_behalf_of: &'a str,
    pub(crate) model: &'a str,
    pub(crate) distinct_because: &'a str,
    pub(crate) claim_token: &'a str,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SetFields<'a> {
    pub(crate) expected_version: i64,
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
    pub(crate) item_type: &'a str,
    pub(crate) priority: &'a str,
    pub(crate) flags: &'a [String],
    pub(crate) area: &'a str,
    pub(crate) owner: &'a str,
    pub(crate) delegate: &'a str,
    pub(crate) clear: &'a [String],
    pub(crate) on_behalf_of: &'a str,
    pub(crate) model: &'a str,
}

/// `trackerapi::PlanEditOp`: the kind of a [`PlanEdit`]; each kind names the fields it reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PlanEditOp {
    /// A request that names no op; the module refuses it.
    #[default]
    Missing,
    Section,
    RemoveSection,
    AddStep,
    RemoveStep,
    MoveStep,
    Tags,
}

impl PlanEditOp {
    /// The wire name (snake case); none for [`PlanEditOp::Missing`], which the wire never carries.
    pub(crate) fn wire(self) -> Option<&'static str> {
        match self {
            Self::Missing => None,
            Self::Section => Some("section"),
            Self::RemoveSection => Some("remove_section"),
            Self::AddStep => Some("add_step"),
            Self::RemoveStep => Some("remove_step"),
            Self::MoveStep => Some("move_step"),
            Self::Tags => Some("tags"),
        }
    }
}

/// `trackerapi::PlanEdit`: the `op` and the fields it reads; a field the op does not read, or a missing one it
/// needs, is refused by the module.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PlanEdit<'a> {
    pub(crate) op: PlanEditOp,
    pub(crate) title: Option<&'a str>,
    pub(crate) body: Option<&'a str>,
    pub(crate) id: Option<&'a str>,
    pub(crate) tags: Option<&'a [String]>,
    pub(crate) after: Option<&'a str>,
}

/// `trackerapi::PlanEdited`: the plan's version after the edit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct PlanEdited {
    pub(crate) version: i64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SetState<'a> {
    pub(crate) expected_version: i64,
    pub(crate) state: &'a str,
    pub(crate) subject: &'a str,
    pub(crate) decided_by: &'a str,
    pub(crate) what: &'a str,
    pub(crate) quote: &'a str,
    pub(crate) on_behalf_of: &'a str,
    pub(crate) model: &'a str,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RecordDecision<'a> {
    pub(crate) decided_by: &'a str,
    pub(crate) what: &'a str,
    pub(crate) quote: &'a str,
    pub(crate) on_behalf_of: &'a str,
    pub(crate) model: &'a str,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LinkChange<'a> {
    pub(crate) kind: &'a str,
    pub(crate) to_kind: &'a str,
    pub(crate) to: &'a str,
    pub(crate) on_behalf_of: &'a str,
    pub(crate) model: &'a str,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CommitFilter<'a> {
    pub(crate) project: &'a str,
    pub(crate) pushed_by: &'a str,
    pub(crate) model: &'a str,
    pub(crate) agent_type: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) task: &'a str,
    pub(crate) item: &'a str,
    pub(crate) repository: &'a str,
    pub(crate) plan: &'a str,
}
