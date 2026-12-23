//! `review.mergeNow` and what a merge request's view says of a merge. The repository token sent is the caller's and
//! is in the body of this one call alone.

use serde::Deserialize;

use super::{merge_request_path, Review};
use crate::gateway::OpError;

/// The answer of `review.mergeNow` (`reviewapi::MergeAnswer`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct MergeAnswer {
    /// `merged`, `running` or `refused`.
    pub(crate) state: String,
    pub(crate) refusal: Option<MergeRefusal>,
}

/// Why a merge did not happen (`reviewapi::MergeRefusal`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct MergeRefusal {
    pub(crate) reason: String,
    pub(crate) text: String,
    pub(crate) paths: Vec<RefusedPath>,
    pub(crate) paths_total: i64,
    pub(crate) by_handle: String,
    /// RFC 3339; empty in an answer whose refusal is not kept.
    pub(crate) at: String,
}

/// A file in the way of a merge (`reviewapi::RefusedPath`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct RefusedPath {
    pub(crate) path: String,
    /// `conflict`, `binary`, `link` or `locked`.
    pub(crate) kind: String,
    pub(crate) owner_handle: String,
}

/// A merge under way (`reviewapi::RunningMerge`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct RunningMerge {
    pub(crate) by_handle: String,
    pub(crate) started_at: String,
}

impl Review<'_> {
    /// Merges `id` at the source head `head` by `kind` (`merge` or `squash`) with `token`, the caller's token of its
    /// repository. Sent once.
    pub(crate) async fn merge_now(
        &self,
        id: &str,
        head: &str,
        kind: &str,
        token: &str,
    ) -> Result<MergeAnswer, OpError> {
        let body = serde_json::json!({ "head": head, "kind": kind, "token": token });
        self.call(&merge_request_path(id, "merge")?, &body).await
    }
}
