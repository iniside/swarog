//! The words of the merge request, reviewer, comment side and verdict fields.

/// [`crate::MergeRequest::state`] of a merge request open for review.
pub const STATE_OPEN: &str = "open";

/// [`crate::MergeRequest::state`] after [`crate::User::close`].
pub const STATE_CLOSED: &str = "closed";

/// [`crate::MergeRequest::state`] once the target branch's head contains the source head.
pub const STATE_MERGED: &str = "merged";

/// The [`crate::User::list`] `state` of the [`STATE_OPEN`] merge requests that are drafts; never a stored
/// [`crate::MergeRequest::state`].
pub const STATE_DRAFT: &str = "draft";

/// [`crate::Reviewer::state`] of a reviewer who has not reviewed yet.
pub const REVIEWER_REQUESTED: &str = "requested";

/// [`crate::Reviewer::state`] after a [`VERDICT_APPROVE`] review.
pub const REVIEWER_APPROVED: &str = "approved";

/// [`crate::Reviewer::state`] after a [`VERDICT_REQUEST_CHANGES`] review.
pub const REVIEWER_CHANGES_REQUESTED: &str = "changes_requested";

/// [`crate::ReviewComment::side`] of a line comment on the old (target) side of the diff.
pub const SIDE_OLD: &str = "old";

/// [`crate::ReviewComment::side`] of a line comment on the new (source) side of the diff.
pub const SIDE_NEW: &str = "new";

/// [`crate::User::review`] verdict that approves.
pub const VERDICT_APPROVE: &str = "approve";

/// [`crate::User::review`] verdict that requests changes.
pub const VERDICT_REQUEST_CHANGES: &str = "request_changes";

/// [`crate::User::review`] without a verdict: sends drafts and a body, and changes no reviewer and no merge gate.
pub const VERDICT_COMMENT: &str = "comment";
