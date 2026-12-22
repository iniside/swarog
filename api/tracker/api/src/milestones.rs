//! Milestones and duplicate pairs, the tracker's project-scoped objects of F2: the types and caps their
//! ops on [`crate::User`] (milestones) and [`crate::Items`] (an item's milestone, the duplicate pairs and the
//! merge) answer and check. An item is on a milestone through a [`crate::LINK_MILESTONE`] link, at most one
//! per item, written only by [`crate::Items::create_item`], [`crate::Items::set_item_milestone`] and
//! the merge.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{ItemSummary, RoadmapRef};

/// A milestone that takes items.
pub const MILESTONE_OPEN: &str = "open";
/// A milestone done with; it stays listed and takes no new items.
pub const MILESTONE_CLOSED: &str = "closed";
/// Every state of a milestone.
pub const MILESTONE_STATES: [&str; 2] = [MILESTONE_OPEN, MILESTONE_CLOSED];
/// Bytes of a milestone title.
pub const MAX_MILESTONE_TITLE_BYTES: usize = 255;
/// Bytes of a milestone description.
pub const MAX_MILESTONE_DESCRIPTION_BYTES: usize = 4096;
/// Milestones a project holds, closed ones included.
pub const MAX_MILESTONES_PER_PROJECT: usize = 200;
/// The fields [`crate::User::edit_milestone`] clears when named in `clear`.
pub const MILESTONE_CLEARABLE: [&str; 3] = ["description", "due_date", "roadmap"];
/// Items a milestone row names as its top not-done items.
pub const MILESTONE_TOP_ITEMS: usize = 3;
/// Activity rows a milestone detail answers.
pub const MILESTONE_ACTIVITY: usize = 10;

/// A pair the weekly scan found, waiting for an admin.
pub const PAIR_PENDING: &str = "pending";
/// "Not duplicates": never listed again for that pair.
pub const PAIR_DISMISSED: &str = "dismissed";
/// Hidden until the project's next scan, then pending again.
pub const PAIR_LATER: &str = "later";
/// One item of the pair was merged into the other.
pub const PAIR_MERGED: &str = "merged";
/// Every state of a duplicate pair.
pub const PAIR_STATES: [&str; 4] = [PAIR_PENDING, PAIR_DISMISSED, PAIR_LATER, PAIR_MERGED];
/// The `action` of [`crate::Items::resolve_pair`] that moves a pair to [`PAIR_DISMISSED`].
pub const RESOLVE_DISMISS: &str = "dismiss";
/// The `action` of [`crate::Items::resolve_pair`] that moves a pair to [`PAIR_LATER`].
pub const RESOLVE_LATER: &str = "later";
/// Every `action` of [`crate::Items::resolve_pair`].
pub const RESOLVE_ACTIONS: [&str; 2] = [RESOLVE_DISMISS, RESOLVE_LATER];

/// A milestone of a project. Users are shown by handle, as on an [`crate::Item`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Milestone {
    /// A uuid.
    pub id: String,
    /// The project's id.
    pub project: String,
    /// Unique among the project's milestones, case-insensitively, closed ones included.
    pub title: String,
    pub description: String,
    /// `YYYY-MM-DD`; empty for none.
    pub due_date: String,
    /// One of [`MILESTONE_STATES`].
    pub state: String,
    /// The roadmap of the project it is on; None for none.
    pub roadmap: Option<RoadmapRef>,
    /// Counts the milestone's changes, 1 for a new one.
    pub version: i64,
    pub created_by: String,
    /// RFC 3339, UTC.
    pub created_at: String,
    /// RFC 3339, UTC.
    pub updated_at: String,
}

/// The milestone an item is on, as the item shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemMilestone {
    /// The milestone's id.
    pub id: String,
    pub title: String,
}

/// How many of a milestone's items the caller reads are in one state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateCount {
    /// One of [`crate::STATES`].
    pub state: String,
    pub count: i64,
}

/// A not-done item a milestone row names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MilestoneItem {
    pub key: String,
    pub title: String,
    pub state: String,
    /// Empty for none.
    pub priority: String,
}

/// A milestone with counts over the items on it the caller reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MilestoneRow {
    pub milestone: Milestone,
    /// Items in [`crate::STATE_DONE`].
    pub done: i64,
    /// Items in any state but [`crate::STATE_OBSOLETE`] and [`crate::STATE_DUPLICATE`].
    pub total: i64,
    /// The not-done items of `total` by state, each state held by at least one item, in the order of
    /// [`crate::STATES`].
    pub not_done: Vec<StateCount>,
    /// At most [`MILESTONE_TOP_ITEMS`] not-done items, by the position of their priority (none last), then by
    /// project key and number.
    pub top: Vec<MilestoneItem>,
}

/// The answer of [`crate::User::list_milestones`]: open milestones first by due date (none last), closed ones
/// after.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Milestones {
    pub milestones: Vec<MilestoneRow>,
    /// The open items of the project the caller reads that are on no milestone.
    pub unassigned_open: i64,
}

/// A plan whose `addresses` links name items on a milestone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MilestonePlan {
    pub slug: String,
    pub title: String,
    /// The document's status.
    pub status: String,
    /// Step tasks (items with a `part-of` link to the plan) in [`crate::STATE_DONE`].
    pub done_steps: i64,
    pub total_steps: i64,
    /// The keys of the milestone's items the plan addresses, by key number.
    pub addressed: Vec<String>,
}

/// One change of a milestone or of an item on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MilestoneActivity {
    /// The key of the item changed; empty for a change of the milestone itself.
    pub item: String,
    pub actor: String,
    /// The user the actor wrote for, as at [`crate::ItemHistoryEntry`]; empty for none.
    pub on_behalf_of: String,
    /// The model that wrote it, as at [`crate::ItemHistoryEntry`]; empty for a person.
    pub model: String,
    /// RFC 3339, UTC.
    pub at: String,
    /// `{"field": [old, new]}`, as an item's history writes it.
    pub changes: BTreeMap<String, Vec<serde_json::Value>>,
}

/// The answer of [`crate::User::get_milestone`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MilestoneDetail {
    pub row: MilestoneRow,
    /// By slug.
    pub plans: Vec<MilestonePlan>,
    /// At most [`MILESTONE_ACTIVITY`] rows, newest first.
    pub activity: Vec<MilestoneActivity>,
}

/// Two open items of one project the weekly scan found alike; `lower` is the one with the lower key number.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DuplicatePair {
    /// A uuid.
    pub id: String,
    pub project: String,
    pub lower: ItemSummary,
    pub higher: ItemSummary,
    /// The trigram similarity of the two titles, at least [`crate::SIMILARITY_THRESHOLD`].
    pub similarity: f32,
    /// One of [`PAIR_STATES`].
    pub state: String,
    /// The user who resolved the pair; empty while it is pending.
    pub resolved_by: String,
    /// RFC 3339, UTC: when the scan found it.
    pub found_at: String,
}

/// The answer of [`crate::Items::duplicate_pairs`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DuplicatePairs {
    pub pairs: Vec<DuplicatePair>,
    /// RFC 3339, UTC; empty when the project was never scanned.
    pub last_scan: String,
    /// When the project is due for its next scan, RFC 3339, UTC.
    pub next_scan: String,
    /// The cursor of the next page; empty on the last.
    pub next: String,
}

/// The answer of [`crate::Items::merge_items`]: the merged item, now [`crate::STATE_DUPLICATE`], the survivor
/// and what moved to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Merged {
    pub merged: crate::Item,
    pub into: crate::Item,
    /// The links that moved from `merged` to `into`, the milestone link included.
    pub moved_links: i64,
    /// The comments that moved from `merged` to `into`.
    pub moved_comments: i64,
}
