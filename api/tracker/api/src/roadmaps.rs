//! Roadmaps, the tracker's project-scoped groups of milestones: the types and caps their ops on [`crate::User`]
//! answer and check. A milestone is on at most one roadmap of its project, or on none, through its
//! [`crate::Milestone::roadmap`]; a roadmap has no due date of its own and no stored counts.

use serde::{Deserialize, Serialize};

use crate::MilestoneRow;

/// A roadmap that takes milestones.
pub const ROADMAP_OPEN: &str = "open";
/// A roadmap done with; it stays listed, keeps its milestones and takes no new ones.
pub const ROADMAP_ARCHIVED: &str = "archived";
/// Every state of a roadmap.
pub const ROADMAP_STATES: [&str; 2] = [ROADMAP_OPEN, ROADMAP_ARCHIVED];
/// Bytes of a roadmap name.
pub const MAX_ROADMAP_NAME_BYTES: usize = 255;
/// Bytes of a roadmap description.
pub const MAX_ROADMAP_DESCRIPTION_BYTES: usize = 4096;
/// Roadmaps a project holds, archived ones included.
pub const MAX_ROADMAPS_PER_PROJECT: usize = 50;
/// The fields [`crate::User::edit_roadmap`] clears when named in `clear`.
pub const ROADMAP_CLEARABLE: [&str; 1] = ["description"];

/// A roadmap of a project. Users are shown by handle, as on a [`crate::Milestone`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roadmap {
    /// A uuid.
    pub id: String,
    /// The project's id.
    pub project: String,
    /// Unique among the project's roadmaps, case-insensitively, archived ones included.
    pub name: String,
    pub description: String,
    /// One of [`ROADMAP_STATES`].
    pub state: String,
    /// Counts the roadmap's changes, 1 for a new one.
    pub version: i64,
    pub created_by: String,
    /// RFC 3339, UTC.
    pub created_at: String,
    /// RFC 3339, UTC.
    pub updated_at: String,
}

/// The roadmap a milestone is on, as the milestone shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoadmapRef {
    /// The roadmap's id.
    pub id: String,
    pub name: String,
}

/// The open milestone of a roadmap with the earliest due date, so an overdue one comes first; closed and undated
/// milestones are ignored, and of two with the same date the first in the order of [`crate::Milestones`] is it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoadmapDue {
    /// The milestone's id.
    pub id: String,
    pub title: String,
    /// `YYYY-MM-DD`.
    pub due_date: String,
}

/// A roadmap with counts over its milestones and the items on them the caller reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoadmapRow {
    pub roadmap: Roadmap,
    /// Its milestones in [`crate::MILESTONE_OPEN`].
    pub open: i64,
    /// Its milestones in [`crate::MILESTONE_CLOSED`].
    pub closed: i64,
    /// The sum of [`MilestoneRow::done`] over its milestones.
    pub done: i64,
    /// The sum of [`MilestoneRow::total`] over its milestones.
    pub total: i64,
    /// As [`RoadmapDue`]; None when no open milestone of it has a due date.
    pub next_due: Option<RoadmapDue>,
}

/// The answer of [`crate::User::list_roadmaps`]: open roadmaps first by name, archived ones after.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roadmaps {
    pub roadmaps: Vec<RoadmapRow>,
    /// The milestones of the project on no roadmap, in the order of [`crate::Milestones`].
    pub no_roadmap: Vec<MilestoneRow>,
    /// As [`crate::Milestones::unassigned_open`].
    pub unassigned_open: i64,
}

/// The answer of [`crate::User::get_roadmap`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoadmapDetail {
    pub row: RoadmapRow,
    /// Its milestones, in the order of [`crate::Milestones`].
    pub milestones: Vec<MilestoneRow>,
}
