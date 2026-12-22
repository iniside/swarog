//! Deleted source branches, the deletion of a merged source branch and the repository's rule for it.

use serde::{Deserialize, Serialize};

/// Most merge requests one [`crate::User::delete_source_branches`] names; more is Invalid.
pub const MAX_BRANCH_DELETIONS: usize = 50;

/// Most branches one [`crate::User::merged_by_source`] asks about; more is Invalid.
pub const MAX_MERGED_SOURCES: usize = 100;

/// [`SourceBranchDeletion::result`]: this call deleted the branch. `head` is the head it was deleted at,
/// empty when Lore named none; another than the merged source head is a push that landed in the same
/// moment and went with the branch.
pub const DELETION_DELETED: &str = "deleted";
/// [`SourceBranchDeletion::result`]: the branch was deleted before this call; `head` as in
/// [`DELETION_DELETED`].
pub const DELETION_ALREADY_DELETED: &str = "already_deleted";
/// [`SourceBranchDeletion::result`]: the server did not answer, so **the branch may be deleted**. Never show
/// it as "nothing was deleted". Asking again is safe, and the timeline names the deletion once it is known.
pub const DELETION_UNKNOWN: &str = "unknown";
/// [`SourceBranchDeletion::result`]: the call ran out of time before this branch was asked for. Nothing was
/// deleted; ask again.
pub const DELETION_NOT_SENT: &str = "not_sent";
/// [`SourceBranchDeletion::result`]: no merge request with that id in a repository the caller may read.
pub const DELETION_NOT_FOUND: &str = "not_found";
/// [`SourceBranchDeletion::result`]: the caller holds no `write` on the repository.
pub const DELETION_FORBIDDEN: &str = "forbidden";
/// [`SourceBranchDeletion::result`]: the merge request is not [`crate::STATE_MERGED`].
pub const DELETION_NOT_MERGED: &str = "not_merged";
/// [`SourceBranchDeletion::result`]: the open or draft merge request `in_use_by` has the branch as its source
/// or target.
pub const DELETION_IN_USE: &str = "in_use";
/// [`SourceBranchDeletion::result`]: the branch is at `head`, not at the merged source head; `head` is empty
/// when the branch has no revision.
pub const DELETION_HEAD_MOVED: &str = "head_moved";
/// [`SourceBranchDeletion::result`]: a file of the branch is locked.
pub const DELETION_LOCKED: &str = "locked";
/// [`SourceBranchDeletion::result`]: Lore protects the branch.
pub const DELETION_PROTECTED: &str = "protected";
/// [`SourceBranchDeletion::result`]: it is the repository's default branch.
pub const DELETION_DEFAULT_BRANCH: &str = "default_branch";
/// [`SourceBranchDeletion::result`]: lorehub's service client may not delete branches; the operator widens it.
pub const DELETION_NOT_SET_UP: &str = "not_set_up";
/// [`SourceBranchDeletion::result`]: Lore knows no such branch, or not the repository.
pub const DELETION_UNKNOWN_BRANCH: &str = "unknown_branch";
/// [`SourceBranchDeletion::result`]: Lore refused for a reason of its own.
pub const DELETION_REFUSED: &str = "refused";
/// [`SourceBranchDeletion::result`]: lorehub could not act on what Lore or review told it. Nothing was deleted.
pub const DELETION_FAILED: &str = "failed";
/// Only in the `detail` of [`crate::TIMELINE_BRANCH_KEPT`]: the rule reached no answer for 7 days. The branch
/// may be deleted all the same; [`crate::MergeRequest::source_deleted_at`] tells.
pub const KEPT_UNAVAILABLE: &str = "unavailable";
/// Only in the `detail` of [`crate::TIMELINE_BRANCH_KEPT`]: the merge request brought nothing, its source head was in
/// the target's history when it was opened. The branch may be new, with work still to come.
pub const KEPT_NOTHING_MERGED: &str = "nothing_merged";
/// Only in the `detail` of [`crate::TIMELINE_BRANCH_KEPT`]: whether the merge request brought anything could not be
/// read, because the target's history above the source head is too long or Lore's answer does not check out.
pub const KEPT_HISTORY_UNREAD: &str = "history_unread";

/// What [`crate::User::delete_source_branches`] did for one merge request. A program reads `result`, one of the
/// `DELETION_` constants; a value it does not know means the branch was not deleted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceBranchDeletion {
    pub merge_request_id: String,
    pub result: String,
    /// The branch's name on [`DELETION_DELETED`] and [`DELETION_ALREADY_DELETED`], else empty.
    pub branch_name: String,
    /// See [`DELETION_DELETED`] and [`DELETION_HEAD_MOVED`]; empty on every other result.
    pub head: String,
    /// The number of the merge request of [`DELETION_IN_USE`], else `0`.
    pub in_use_by: i64,
}

/// The latest merged merge request from one branch ([`crate::User::merged_by_source`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedSource {
    pub branch: String,
    pub merge_request_id: String,
    pub number: i64,
    /// The head that was merged: a branch at another head moved since.
    pub source_head: String,
    /// RFC3339.
    pub merged_at: String,
    /// The number of an open merge request, drafts included, that has the branch as its source or target;
    /// `0` for none. The branch is not deleted while there is one.
    pub in_use_by: i64,
}

/// The rule "delete the source branch after a merge" of one repository, off by default. While it is on, a
/// merge queues the deletion of its source branch, which review then does under the conditions of
/// [`crate::User::delete_source_branches`]; a refusal is not tried again. The rule leaves the branch of a merge
/// request that brought nothing ([`KEPT_NOTHING_MERGED`]); a person may still delete it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchCleanup {
    pub enabled: bool,
    /// Raised by every [`crate::User::set_branch_cleanup`]; `0` while the rule was never set.
    pub revision: i64,
}
