//! Local DTOs and request inputs for `trackerapi` (`api/tracker/api/src/{lib.rs,item_types.rs,documents.rs}`):
//! the portal shares no workspace crate with Swarog modules (`archcheck` Rule 24).

use std::collections::BTreeMap;

use serde::Deserialize;

use super::tracker_roadmap_types::RoadmapRef;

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
    /// The milestone the item is on; absent or null for none.
    #[serde(default)]
    pub(crate) milestone: Option<ItemMilestone>,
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
    /// Selected, an item on no milestone answers an [`ItemMilestone`] with an empty id and title.
    #[serde(default)]
    pub(crate) milestone: Option<ItemMilestone>,
    /// Selected, an item that is no plan step's task answers an [`ItemPlan`] with an empty slug and title.
    #[serde(default)]
    pub(crate) plan: Option<ItemPlan>,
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

/// `trackerapi::ItemPlan`: the document an item is a step's task of; empty slug and title for none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct ItemPlan {
    pub(crate) slug: String,
    pub(crate) title: String,
}

/// `trackerapi::SavedView`: a list query and columns, private to one user or shared with the project.
#[cfg_attr(not(test), expect(dead_code))]
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct SavedView {
    pub(crate) id: String,
    pub(crate) project: String,
    pub(crate) name: String,
    pub(crate) query: String,
    pub(crate) columns: Vec<String>,
    pub(crate) shared: bool,
    pub(crate) mine: bool,
    pub(crate) created_by: String,
    pub(crate) version: i64,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

/// `trackerapi::SavedViews`: shared views first, each group by name ignoring case.
#[cfg_attr(not(test), expect(dead_code))]
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct SavedViews {
    pub(crate) views: Vec<SavedView>,
}

/// What a create or an edit of a saved view stores.
#[cfg_attr(not(test), expect(dead_code))]
pub(crate) struct ViewFields<'a> {
    pub(crate) name: &'a str,
    pub(crate) query: &'a str,
    pub(crate) columns: &'a [String],
}

/// `trackerapi::ItemMilestone`: the milestone an item is on, as the item shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct ItemMilestone {
    pub(crate) id: String,
    pub(crate) title: String,
}

/// `trackerapi::Milestone`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Milestone {
    pub(crate) id: String,
    pub(crate) project: String,
    pub(crate) title: String,
    pub(crate) description: String,
    /// `YYYY-MM-DD`; empty for none.
    pub(crate) due_date: String,
    /// `open` or `closed`.
    pub(crate) state: String,
    /// The roadmap it is on; none for no roadmap.
    #[serde(default)]
    pub(crate) roadmap: Option<RoadmapRef>,
    pub(crate) version: i64,
    pub(crate) created_by: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

/// `trackerapi::StateCount`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct StateCount {
    pub(crate) state: String,
    pub(crate) count: i64,
}

/// `trackerapi::MilestoneItem`: a not-done item a milestone row names.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct MilestoneItem {
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) state: String,
    pub(crate) priority: String,
}

/// `trackerapi::MilestoneRow`: a milestone with counts over the items on it the caller reads.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct MilestoneRow {
    pub(crate) milestone: Milestone,
    pub(crate) done: i64,
    pub(crate) total: i64,
    pub(crate) not_done: Vec<StateCount>,
    pub(crate) top: Vec<MilestoneItem>,
}

/// `trackerapi::Milestones`: open milestones first by due date (none last), closed ones after.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct Milestones {
    pub(crate) milestones: Vec<MilestoneRow>,
    pub(crate) unassigned_open: i64,
}

/// `trackerapi::MilestonePlan`: a plan whose `addresses` links name items on a milestone.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct MilestonePlan {
    pub(crate) slug: String,
    pub(crate) title: String,
    pub(crate) status: String,
    pub(crate) done_steps: i64,
    pub(crate) total_steps: i64,
    pub(crate) addressed: Vec<String>,
}

/// `trackerapi::MilestoneActivity`: one change of a milestone or of an item on it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct MilestoneActivity {
    /// The key of the item changed; empty for a change of the milestone itself.
    pub(crate) item: String,
    pub(crate) actor: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) at: String,
    pub(crate) changes: BTreeMap<String, Vec<serde_json::Value>>,
}

/// `trackerapi::MilestoneDetail`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct MilestoneDetail {
    pub(crate) row: MilestoneRow,
    pub(crate) plans: Vec<MilestonePlan>,
    pub(crate) activity: Vec<MilestoneActivity>,
}

/// `trackerapi::DuplicatePair`: two open items of one project the weekly scan found alike.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct DuplicatePair {
    pub(crate) id: String,
    pub(crate) project: String,
    pub(crate) lower: ItemSummary,
    pub(crate) higher: ItemSummary,
    pub(crate) similarity: f32,
    /// `pending`, `dismissed`, `later` or `merged`.
    pub(crate) state: String,
    pub(crate) resolved_by: String,
    pub(crate) found_at: String,
}

/// `trackerapi::DuplicatePairs`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub(crate) struct DuplicatePairs {
    pub(crate) pairs: Vec<DuplicatePair>,
    pub(crate) last_scan: String,
    pub(crate) next_scan: String,
    pub(crate) next: String,
}

/// `trackerapi::Merged`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Merged {
    pub(crate) merged: Item,
    pub(crate) into: Item,
    pub(crate) moved_links: i64,
    pub(crate) moved_comments: i64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NewMilestone<'a> {
    pub(crate) title: &'a str,
    pub(crate) description: &'a str,
    pub(crate) due_date: &'a str,
    /// A roadmap id; none for no roadmap.
    pub(crate) roadmap: Option<&'a str>,
    pub(crate) on_behalf_of: &'a str,
    pub(crate) model: &'a str,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MilestoneEdit<'a> {
    pub(crate) expected_version: i64,
    pub(crate) title: &'a str,
    pub(crate) description: &'a str,
    pub(crate) due_date: &'a str,
    /// A roadmap id to move to; none leaves it (name `roadmap` in `clear` for no roadmap).
    pub(crate) roadmap: Option<&'a str>,
    pub(crate) clear: &'a [String],
    pub(crate) on_behalf_of: &'a str,
    pub(crate) model: &'a str,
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
