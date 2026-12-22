//! The caller's own draft comments on a merge request (`review.saveDraft`, `review.deleteDraft`, `review.drafts`).

use serde::Deserialize;

use super::{merge_request_path, NewComment, OpError, Review};

/// A draft comment (`reviewapi::DraftComment`): only its author reads it.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct DraftComment {
    pub(crate) id: String,
    pub(crate) body: String,
    pub(crate) file: String,
    pub(crate) line: i64,
    /// `old` or `new` on a line comment, else empty.
    pub(crate) side: String,
    pub(crate) revision: String,
    pub(crate) thread_root: String,
    pub(crate) created_at: String,
}

impl Review<'_> {
    /// Adds `comment` as a draft of `id`, or with a `draft_id` replaces the body of that draft, which ignores the
    /// other fields (`review.saveDraft`).
    pub(crate) async fn save_draft(
        &self,
        id: &str,
        draft_id: &str,
        comment: &NewComment<'_>,
    ) -> Result<DraftComment, OpError> {
        let body = serde_json::json!({
            "draft_id": draft_id,
            "body": comment.body,
            "file": comment.file,
            "line": comment.line,
            "side": comment.side,
            "revision": comment.revision,
            "thread_root": comment.thread_root,
        });
        self.call(&merge_request_path(id, "drafts")?, &body).await
    }

    /// Deletes draft `draft_id` of `id` (`review.deleteDraft`).
    pub(crate) async fn delete_draft(&self, id: &str, draft_id: &str) -> Result<(), OpError> {
        let body = serde_json::json!({ "draft_id": draft_id });
        self.send(&merge_request_path(id, "drafts/delete")?, &body).await
    }

    /// The caller's drafts on `id`, oldest first (`review.drafts`).
    pub(crate) async fn drafts(&self, id: &str) -> Result<Vec<DraftComment>, OpError> {
        self.call(&merge_request_path(id, "drafts/list")?, &serde_json::json!({}))
            .await
    }
}
