//! A public page names the author of a revision the tree stream attributes only by `committed_by`, through `lorehub.publicUsers`.

use axum::http::StatusCode;
use lore_wire::lore::thin_client::v1::revision_tree_response::Payload;

use super::tests::{
    anonymous_page, anonymous_portal, assert_public_names, authored_public, name_reads, MARTA, MARTA_HANDLE, SHARED,
    STALE,
};
use crate::fake_issuer::FakeIssuer;

#[tokio::test]
async fn a_public_page_names_the_committer_of_a_tree_revision_whose_created_by_is_empty() {
    let issuer = FakeIssuer::start().await;
    let fake = authored_public();
    for response in fake.state.lock().unwrap().tree.iter_mut() {
        if let Some(Payload::Revision(attribution)) = &mut response.payload {
            let revision = attribution.revision.as_mut().unwrap();
            revision.created_by.clear();
            revision.committed_by = MARTA.to_string();
        }
    }
    let (app, _, _, gateway) = anonymous_portal(&issuer, &fake, true).await;
    gateway.state.lock().unwrap().users = vec![serde_json::json!({ "id": MARTA, "handle": MARTA_HANDLE })];
    for path in [format!("/r/{SHARED}"), format!("/r/{SHARED}/blob/guide.md")] {
        let before = name_reads(&gateway).len();
        let (status, body) = anonymous_page(&app, &path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert!(
            body.contains(MARTA_HANDLE) && !body.contains(&MARTA[..8]),
            "{path}: {body}"
        );
        assert!(!body.contains(STALE), "{path}: {body}");
        assert_public_names(&gateway, SHARED, before, MARTA, &path);
    }
}
