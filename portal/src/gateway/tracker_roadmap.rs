//! The roadmap ops of `trackerapi::User` on [`Tracker`]; a child module of `tracker.rs` for its call helpers. The
//! `Route` rows stay in `ROUTES` there: `tools/apikeysctl` reads that one table as text, so it is not composed.

use serde_json::json;

use super::{NewRoadmap, OpError, Roadmap, RoadmapDetail, RoadmapEdit, Roadmaps, Tracker};

impl Tracker<'_> {
    /// The roadmaps of `project` with their counts and the milestones on no roadmap.
    pub(crate) async fn list_roadmaps(&self, project: &str) -> Result<Roadmaps, OpError> {
        self.call_dual_at(
            "tracker.listRoadmaps",
            "tracker.publicRoadmaps",
            "{id}",
            project,
            &json!({}),
        )
        .await
    }

    /// The roadmap `roadmap` (an id) of `project` with its milestones.
    pub(crate) async fn get_roadmap(&self, project: &str, roadmap: &str) -> Result<RoadmapDetail, OpError> {
        self.call_dual_at(
            "tracker.getRoadmap",
            "tracker.publicRoadmap",
            "{id}",
            project,
            &json!({ "roadmap": roadmap }),
        )
        .await
    }

    // Called by the roadmap forms of plan step 8, which drops this allow.
    #[allow(dead_code)]
    pub(crate) async fn create_roadmap(&self, project: &str, new: &NewRoadmap<'_>) -> Result<Roadmap, OpError> {
        let body = json!({
            "name": new.name,
            "description": new.description,
            "on_behalf_of": new.on_behalf_of,
            "model": new.model,
        });
        self.call_user_at("tracker.createRoadmap", "{id}", project, &body).await
    }

    /// Changes `roadmap` read at `edit.expected_version`; a roadmap at another version is a Conflict.
    // Called by the roadmap forms of plan step 8, which drops this allow.
    #[allow(dead_code)]
    pub(crate) async fn edit_roadmap(
        &self,
        project: &str,
        roadmap: &str,
        edit: &RoadmapEdit<'_>,
    ) -> Result<Roadmap, OpError> {
        let body = json!({
            "roadmap": roadmap,
            "expected_version": edit.expected_version,
            "name": edit.name,
            "description": edit.description,
            "clear": edit.clear,
            "on_behalf_of": edit.on_behalf_of,
            "model": edit.model,
        });
        self.call_user_at("tracker.editRoadmap", "{id}", project, &body).await
    }

    /// Archives or reopens `roadmap` (`state` is `open` or `archived`) read at `expected_version`.
    // Called by the roadmap forms of plan step 8, which drops this allow.
    #[allow(dead_code)]
    pub(crate) async fn set_roadmap_state(
        &self,
        project: &str,
        roadmap: &str,
        expected_version: i64,
        state: &str,
    ) -> Result<Roadmap, OpError> {
        let body = json!({
            "roadmap": roadmap,
            "expected_version": expected_version,
            "state": state,
            "on_behalf_of": "",
            "model": "",
        });
        self.call_user_at("tracker.setRoadmapState", "{id}", project, &body)
            .await
    }

    /// Deletes `roadmap` read at `expected_version`; its milestones stay, on no roadmap.
    // Called by the roadmap forms of plan step 8, which drops this allow.
    #[allow(dead_code)]
    pub(crate) async fn delete_roadmap(
        &self,
        project: &str,
        roadmap: &str,
        expected_version: i64,
    ) -> Result<(), OpError> {
        let body = json!({
            "roadmap": roadmap,
            "expected_version": expected_version,
            "on_behalf_of": "",
            "model": "",
        });
        self.send_user_at("tracker.deleteRoadmap", "{id}", project, &body).await
    }
}

#[cfg(test)]
#[path = "tracker_roadmap_tests.rs"]
mod tests;
