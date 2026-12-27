//! What [`crate::User::merge_now`] takes and answers, and how a merge request's view shows it.

use serde::{Deserialize, Serialize};

/// The merge kind that keeps the source branch's revisions as the second parent of the merge.
pub const MERGE_KIND_MERGE: &str = "merge";

/// The merge kind that brings the same changes as one revision with one parent. The source branch's own revisions stay
/// out of the target branch, so the branch is not to be used further.
pub const MERGE_KIND_SQUASH: &str = "squash";

/// Byte cap on the repository token of [`crate::User::merge_now`].
pub const MAX_MERGE_TOKEN_BYTES: usize = 4096;

/// [`MergeAnswer::state`]: the merge request is merged.
pub const MERGE_MERGED: &str = "merged";
/// [`MergeAnswer::state`]: the merge is not finished; [`crate::MergeRequestView`] tells what becomes of it.
pub const MERGE_PENDING: &str = "running";
/// [`MergeAnswer::state`]: nothing was merged, for [`MergeAnswer::refusal`].
pub const MERGE_REFUSED: &str = "refused";

/// The most [`MergeRefusal::paths`] of one refusal.
pub const MAX_REFUSED_PATHS: usize = 50;

/// [`MergeRefusal::reason`]: both branches changed the same files; `paths` names them.
pub const REFUSED_CONFLICTS: &str = "conflicts";
/// [`MergeRefusal::reason`]: somebody else holds locks on files the merge changes; `paths` names them.
pub const REFUSED_LOCKED: &str = "locked";
/// [`MergeRefusal::reason`]: the target branch got a push meanwhile.
pub const REFUSED_TARGET_MOVED: &str = "target_moved";
/// [`MergeRefusal::reason`]: the source branch got a push meanwhile.
pub const REFUSED_SOURCE_MOVED: &str = "source_moved";

/// [`RefusedPath::kind`]: both sides changed the text.
pub const PATH_CONFLICT: &str = "conflict";
/// [`RefusedPath::kind`]: both sides changed a binary file.
pub const PATH_BINARY: &str = "binary";
/// [`RefusedPath::kind`]: both sides changed a link to another repository.
pub const PATH_LINK: &str = "link";
/// [`RefusedPath::kind`]: `owner_handle` holds a lock on it.
pub const PATH_LOCKED: &str = "locked";

/// The answer of [`crate::User::merge_now`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeAnswer {
    /// [`MERGE_MERGED`], [`MERGE_PENDING`] or [`MERGE_REFUSED`].
    pub state: String,
    /// The revision on the target branch, only when merged.
    #[serde(default)]
    pub merge_revision: String,
    /// Only when refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<MergeRefusal>,
}

/// Why a merge did not happen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRefusal {
    /// A closed vocabulary for programs, the `REFUSED_*` constants among it.
    pub reason: String,
    /// What happened and what to do, for people.
    pub text: String,
    /// [`MERGE_KIND_MERGE`] or [`MERGE_KIND_SQUASH`]; empty in the refusal of an update.
    pub kind: String,
    /// Up to [`MAX_REFUSED_PATHS`] files in the way.
    #[serde(default)]
    pub paths: Vec<RefusedPath>,
    /// All of them.
    #[serde(default)]
    pub paths_total: i64,
    /// Who asked for the merge, empty when that account is gone.
    #[serde(default)]
    pub by_handle: String,
    /// RFC 3339; empty in an answer whose refusal is not kept.
    #[serde(default)]
    pub at: String,
}

/// A file in the way of a merge.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedPath {
    pub path: String,
    /// One of the `PATH_*` constants.
    pub kind: String,
    /// Who holds the lock; empty for another kind, and when the holder is not known.
    #[serde(default)]
    pub owner_handle: String,
}

/// A merge under way.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningMerge {
    /// [`MERGE_KIND_MERGE`] or [`MERGE_KIND_SQUASH`].
    pub kind: String,
    /// Who asked for it, empty when that account is gone.
    pub by_handle: String,
    /// RFC 3339.
    pub started_at: String,
}
