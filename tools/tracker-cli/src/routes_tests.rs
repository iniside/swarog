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
