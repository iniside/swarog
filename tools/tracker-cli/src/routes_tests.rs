use super::route;
use crate::http::Method;

#[test]
fn set_document_status_is_a_post_to_the_documents_status_path() {
    let found = route("tracker.setDocumentStatus");
    assert_eq!(found.method, Method::Post);
    assert_eq!(found.path, "/tracker/projects/{id}/documents/status");
}

#[test]
fn edit_plan_is_a_post_to_the_documents_plan_edit_path() {
    let found = route("tracker.editPlan");
    assert_eq!(found.method, Method::Post);
    assert_eq!(found.path, "/tracker/projects/{id}/documents/plan-edit");
}

#[test]
fn set_area_paths_is_a_post_to_the_areas_paths_path() {
    let found = route("tracker.setAreaPaths");
    assert_eq!(found.method, Method::Post);
    assert_eq!(found.path, "/tracker/projects/{id}/areas/paths");
}

#[test]
fn the_scope_ops_are_posts_to_the_scope_paths() {
    let mode = route("tracker.setScopeMode");
    assert_eq!(
        (mode.method, mode.path),
        (Method::Post, "/tracker/projects/{id}/scope/mode")
    );
    let scope = route("tracker.stepScope");
    assert_eq!(
        (scope.method, scope.path),
        (Method::Post, "/tracker/projects/{id}/scope")
    );
}

#[test]
fn set_item_milestone_is_a_post_to_the_items_milestone_path() {
    let found = route("tracker.setItemMilestone");
    assert_eq!(
        (found.method, found.path),
        (Method::Post, "/tracker/items/{key}/milestone")
    );
}

#[test]
fn the_milestone_reads_are_posts_to_the_milestones_paths() {
    let list = route("tracker.listMilestones");
    assert_eq!(
        (list.method, list.path),
        (Method::Post, "/tracker/projects/{id}/milestones/list")
    );
    let get = route("tracker.getMilestone");
    assert_eq!(
        (get.method, get.path),
        (Method::Post, "/tracker/projects/{id}/milestones/get")
    );
}

#[test]
fn the_milestone_writes_are_posts_to_the_milestones_paths() {
    for (wire, path) in [
        ("tracker.createMilestone", "/tracker/projects/{id}/milestones"),
        ("tracker.editMilestone", "/tracker/projects/{id}/milestones/edit"),
        ("tracker.setMilestoneState", "/tracker/projects/{id}/milestones/state"),
        ("tracker.deleteMilestone", "/tracker/projects/{id}/milestones/delete"),
    ] {
        let found = route(wire);
        assert_eq!((found.method, found.path), (Method::Post, path), "{wire}");
    }
}

#[test]
fn the_step_event_ops_are_posts_to_the_step_events_paths() {
    let record = route("tracker.recordStepEvent");
    assert_eq!(
        (record.method, record.path),
        (Method::Post, "/tracker/items/{key}/step-events")
    );
    let read = route("tracker.stepEvents");
    assert_eq!(
        (read.method, read.path),
        (Method::Post, "/tracker/items/{key}/step-events/list")
    );
}

#[test]
fn the_roadmap_ops_are_posts_to_the_roadmaps_paths() {
    for (wire, path) in [
        ("tracker.listRoadmaps", "/tracker/projects/{id}/roadmaps/list"),
        ("tracker.getRoadmap", "/tracker/projects/{id}/roadmaps/get"),
        ("tracker.createRoadmap", "/tracker/projects/{id}/roadmaps"),
        ("tracker.editRoadmap", "/tracker/projects/{id}/roadmaps/edit"),
        ("tracker.setRoadmapState", "/tracker/projects/{id}/roadmaps/state"),
        ("tracker.deleteRoadmap", "/tracker/projects/{id}/roadmaps/delete"),
    ] {
        let found = route(wire);
        assert_eq!((found.method, found.path), (Method::Post, path), "{wire}");
    }
}
