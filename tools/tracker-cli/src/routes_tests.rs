use super::route;
use crate::http::Method;

#[test]
fn set_document_status_is_a_post_to_the_documents_status_path() {
    let found = route("tracker.setDocumentStatus");
    assert_eq!(found.method, Method::Post);
    assert_eq!(found.path, "/tracker/projects/{id}/documents/status");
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
    assert_eq!((mode.method, mode.path), (Method::Post, "/tracker/projects/{id}/scope/mode"));
    let scope = route("tracker.stepScope");
    assert_eq!((scope.method, scope.path), (Method::Post, "/tracker/projects/{id}/scope"));
}
