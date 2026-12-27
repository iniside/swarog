//! Every op the CLI calls: wire name, HTTP method and gateway path (`{wildcard}` segments are
//! filled from arguments). One `Route { .. }` literal per entry.

use crate::http::Method;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub wire: &'static str,
    pub method: Method,
    pub path: &'static str,
}

#[rustfmt::skip]
pub const ROUTES: &[Route] = &[
    Route { wire: "accounts.createAgent", method: Method::Post, path: "/accounts/agents" },
    Route { wire: "accounts.listAgents", method: Method::Get, path: "/accounts/agents" },
    Route { wire: "accounts.disableAgent", method: Method::Post, path: "/accounts/agents/disable" },
    Route { wire: "accounts.enableAgent", method: Method::Post, path: "/accounts/agents/enable" },
    Route { wire: "accounts.deleteAgent", method: Method::Post, path: "/accounts/agents/delete" },
    Route { wire: "accounts.issueAgentSession", method: Method::Post, path: "/accounts/agents/session" },
    Route { wire: "tracker.list", method: Method::Post, path: "/tracker/projects/list" },
    Route { wire: "tracker.get", method: Method::Post, path: "/tracker/projects/{id}/get" },
    Route { wire: "tracker.setRepository", method: Method::Post, path: "/tracker/projects/{id}/repository" },
    Route { wire: "tracker.ready", method: Method::Post, path: "/tracker/projects/{id}/items/ready" },
    Route { wire: "tracker.claim", method: Method::Post, path: "/tracker/items/{key}/claim" },
    Route { wire: "tracker.renew", method: Method::Post, path: "/tracker/items/{key}/renew" },
    Route { wire: "tracker.unclaim", method: Method::Post, path: "/tracker/items/{key}/unclaim" },
    Route { wire: "tracker.createItem", method: Method::Post, path: "/tracker/projects/{id}/items" },
    Route { wire: "tracker.areas", method: Method::Post, path: "/tracker/projects/{id}/areas/list" },
    Route { wire: "tracker.setAreaPaths", method: Method::Post, path: "/tracker/projects/{id}/areas/paths" },
    Route { wire: "tracker.setScopeMode", method: Method::Post, path: "/tracker/projects/{id}/scope/mode" },
    Route { wire: "tracker.stepScope", method: Method::Post, path: "/tracker/projects/{id}/scope" },
    Route { wire: "tracker.recordStepEvent", method: Method::Post, path: "/tracker/items/{key}/step-events" },
    Route { wire: "tracker.stepEvents", method: Method::Post, path: "/tracker/items/{key}/step-events/list" },
    Route { wire: "tracker.getItem", method: Method::Post, path: "/tracker/items/{key}/get" },
    Route { wire: "tracker.listItems", method: Method::Post, path: "/tracker/projects/{id}/items/list" },
    Route { wire: "tracker.comment", method: Method::Post, path: "/tracker/items/{key}/comment" },
    Route { wire: "tracker.recordDecision", method: Method::Post, path: "/tracker/items/{key}/decision" },
    Route { wire: "tracker.setState", method: Method::Post, path: "/tracker/items/{key}/state" },
    Route { wire: "tracker.decisions", method: Method::Post, path: "/tracker/projects/{id}/decisions" },
    Route { wire: "tracker.setFields", method: Method::Post, path: "/tracker/items/{key}/fields" },
    Route { wire: "tracker.setItemMilestone", method: Method::Post, path: "/tracker/items/{key}/milestone" },
    Route { wire: "tracker.link", method: Method::Post, path: "/tracker/items/{key}/link" },
    Route { wire: "tracker.unlink", method: Method::Post, path: "/tracker/items/{key}/unlink" },
    Route { wire: "tracker.getDocument", method: Method::Post, path: "/tracker/projects/{id}/documents/get" },
    Route { wire: "tracker.syncDocument", method: Method::Post, path: "/tracker/projects/{id}/documents" },
    Route { wire: "tracker.editPlan", method: Method::Post, path: "/tracker/projects/{id}/documents/plan-edit" },
    Route { wire: "tracker.listDocuments", method: Method::Post, path: "/tracker/projects/{id}/documents/list" },
    Route { wire: "tracker.documentRevisions", method: Method::Post, path: "/tracker/projects/{id}/documents/revisions" },
    Route { wire: "tracker.documentDecision", method: Method::Post, path: "/tracker/projects/{id}/documents/decision" },
    Route { wire: "tracker.setDocumentStatus", method: Method::Post, path: "/tracker/projects/{id}/documents/status" },
    Route { wire: "tracker.listMilestones", method: Method::Post, path: "/tracker/projects/{id}/milestones/list" },
    Route { wire: "tracker.getMilestone", method: Method::Post, path: "/tracker/projects/{id}/milestones/get" },
    Route { wire: "tracker.createMilestone", method: Method::Post, path: "/tracker/projects/{id}/milestones" },
    Route { wire: "tracker.editMilestone", method: Method::Post, path: "/tracker/projects/{id}/milestones/edit" },
    Route { wire: "tracker.setMilestoneState", method: Method::Post, path: "/tracker/projects/{id}/milestones/state" },
    Route { wire: "tracker.deleteMilestone", method: Method::Post, path: "/tracker/projects/{id}/milestones/delete" },
    Route { wire: "tracker.listRoadmaps", method: Method::Post, path: "/tracker/projects/{id}/roadmaps/list" },
    Route { wire: "tracker.getRoadmap", method: Method::Post, path: "/tracker/projects/{id}/roadmaps/get" },
    Route { wire: "tracker.createRoadmap", method: Method::Post, path: "/tracker/projects/{id}/roadmaps" },
    Route { wire: "tracker.editRoadmap", method: Method::Post, path: "/tracker/projects/{id}/roadmaps/edit" },
    Route { wire: "tracker.setRoadmapState", method: Method::Post, path: "/tracker/projects/{id}/roadmaps/state" },
    Route { wire: "tracker.deleteRoadmap", method: Method::Post, path: "/tracker/projects/{id}/roadmaps/delete" },
    Route { wire: "tracker.commits", method: Method::Post, path: "/tracker/commits" },
    Route { wire: "tracker.myClaims", method: Method::Post, path: "/tracker/my-claims" },
    Route { wire: "review.list", method: Method::Post, path: "/review/merge-requests/list" },
    Route { wire: "review.openCounts", method: Method::Post, path: "/review/merge-requests/open-counts" },
    Route { wire: "review.get", method: Method::Post, path: "/review/merge-requests/{id}/get" },
    Route { wire: "review.create", method: Method::Post, path: "/review/merge-requests" },
    Route { wire: "review.ready", method: Method::Post, path: "/review/merge-requests/{id}/ready" },
    Route { wire: "review.edit", method: Method::Post, path: "/review/merge-requests/{id}/edit" },
    Route { wire: "review.askOwners", method: Method::Post, path: "/review/merge-requests/{id}/ask-owners" },
    Route { wire: "review.mergeNow", method: Method::Post, path: "/review/merge-requests/{id}/merge" },
    Route { wire: "review.updateBranch", method: Method::Post, path: "/review/merge-requests/{id}/update" },
    Route { wire: "review.applySuggestion", method: Method::Post, path: "/review/merge-requests/{id}/apply-suggestion" },
    Route { wire: "review.proposeChange", method: Method::Post, path: "/review/changes" },
    Route { wire: "review.setReviewers", method: Method::Post, path: "/review/merge-requests/{id}/reviewers" },
    Route { wire: "review.comment", method: Method::Post, path: "/review/merge-requests/{id}/comments" },
    Route { wire: "review.saveDraft", method: Method::Post, path: "/review/merge-requests/{id}/drafts" },
    Route { wire: "review.deleteDraft", method: Method::Post, path: "/review/merge-requests/{id}/drafts/delete" },
    Route { wire: "review.drafts", method: Method::Post, path: "/review/merge-requests/{id}/drafts/list" },
    Route { wire: "review.resolve", method: Method::Post, path: "/review/merge-requests/{id}/resolve" },
    Route { wire: "review.review", method: Method::Post, path: "/review/merge-requests/{id}/review" },
    Route { wire: "review.viewed", method: Method::Post, path: "/review/merge-requests/{id}/viewed" },
    Route { wire: "review.viewedFiles", method: Method::Post, path: "/review/merge-requests/{id}/viewed/list" },
    Route { wire: "review.close", method: Method::Post, path: "/review/merge-requests/{id}/close" },
    Route { wire: "review.reopen", method: Method::Post, path: "/review/merge-requests/{id}/reopen" },
    Route { wire: "review.rules", method: Method::Post, path: "/review/repositories/{id}/rules/get" },
    Route { wire: "review.setRules", method: Method::Post, path: "/review/repositories/{id}/rules" },
    Route { wire: "review.setRequiredChecks", method: Method::Post, path: "/review/repositories/{id}/required-checks" },
    Route { wire: "review.deleteSourceBranches", method: Method::Post, path: "/review/source-branches/delete" },
    Route { wire: "review.setBranchApprovals", method: Method::Post, path: "/review/repositories/{id}/branch-approvals" },
    Route { wire: "review.setPathOwners", method: Method::Post, path: "/review/repositories/{id}/path-owners" },
    Route { wire: "review.setBranchCleanup", method: Method::Post, path: "/review/repositories/{id}/branch-cleanup" },
    Route { wire: "review.mergedBySource", method: Method::Post, path: "/review/repositories/{repository}/merged-sources" },
    Route { wire: "review.revisionStatuses", method: Method::Post, path: "/review/repositories/{repository}/revisions/{revision}/statuses/list" },
    Route { wire: "review.overrideReview", method: Method::Post, path: "/review/merge-requests/{id}/override" },
    Route { wire: "review.byMergeRevisions", method: Method::Post, path: "/review/repositories/{repository}/merge-revisions" },
    Route { wire: "review.timeline", method: Method::Post, path: "/review/merge-requests/{merge_request_id}/timeline" },
    Route { wire: "review.activity", method: Method::Post, path: "/review/activity" },
    Route { wire: "review.revisionComments", method: Method::Post, path: "/review/repositories/{repository}/revisions/{revision}/comments/list" },
    Route { wire: "review.commentRevision", method: Method::Post, path: "/review/repositories/{repository}/revisions/{revision}/comments" },
];

pub fn route(wire: &str) -> &'static Route {
    ROUTES
        .iter()
        .find(|route| route.wire == wire)
        .unwrap_or_else(|| panic!("tracker-cli: no route for {wire}"))
}

#[cfg(test)]
#[path = "routes_tests.rs"]
mod routes_tests;
