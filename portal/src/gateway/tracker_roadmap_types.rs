//! The wire types of the roadmap ops (`api/tracker/api/src/roadmaps.rs`) and their inputs: a roadmap groups the
//! milestones of one project; a milestone is on at most one.

use serde::Deserialize;

use super::tracker_types::MilestoneRow;

/// `trackerapi::RoadmapRef`: the roadmap a milestone is on, as the milestone shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct RoadmapRef {
    pub(crate) id: String,
    pub(crate) name: String,
}

/// `trackerapi::Roadmap`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Roadmap {
    pub(crate) id: String,
    pub(crate) project: String,
    pub(crate) name: String,
    pub(crate) description: String,
    /// `open` or `archived`.
    pub(crate) state: String,
    pub(crate) version: i64,
    pub(crate) created_by: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

/// `trackerapi::RoadmapDue`: the open milestone of a roadmap with the earliest due date.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct RoadmapDue {
    pub(crate) id: String,
    pub(crate) title: String,
    /// `YYYY-MM-DD`.
    pub(crate) due_date: String,
}

/// `trackerapi::RoadmapRow`: a roadmap with counts over its milestones and the items on them the caller reads.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct RoadmapRow {
    pub(crate) roadmap: Roadmap,
    pub(crate) open: i64,
    pub(crate) closed: i64,
    pub(crate) done: i64,
    pub(crate) total: i64,
    #[serde(default)]
    pub(crate) next_due: Option<RoadmapDue>,
}

/// `trackerapi::Roadmaps`: open roadmaps first by name, archived ones after, and the milestones on no roadmap.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct Roadmaps {
    pub(crate) roadmaps: Vec<RoadmapRow>,
    pub(crate) no_roadmap: Vec<MilestoneRow>,
    pub(crate) unassigned_open: i64,
}

/// `trackerapi::RoadmapDetail`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct RoadmapDetail {
    pub(crate) row: RoadmapRow,
    pub(crate) milestones: Vec<MilestoneRow>,
}

// Called by the roadmap forms of plan step 8, which drops this allow.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NewRoadmap<'a> {
    pub(crate) name: &'a str,
    pub(crate) description: &'a str,
    pub(crate) on_behalf_of: &'a str,
    pub(crate) model: &'a str,
}

// Called by the roadmap forms of plan step 8, which drops this allow.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RoadmapEdit<'a> {
    pub(crate) expected_version: i64,
    pub(crate) name: &'a str,
    pub(crate) description: &'a str,
    pub(crate) clear: &'a [String],
    pub(crate) on_behalf_of: &'a str,
    pub(crate) model: &'a str,
}
