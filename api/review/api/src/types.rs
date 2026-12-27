//! The types review answers with: merge requests, reviewers, comments and their pages.

use serde::{Deserialize, Serialize};

use super::*;

/// A merge request of `source_branch` into `target_branch`.
///
/// `number` is its short number in the repository (`!1`, `!2`…), one more than the repository's highest
/// at create; `id` stays the address of every op.
/// `base_head` is the target head when the merge request was created; `source_head`
/// follows pushes to the source branch until the merge request is merged. `draft` is `1`
/// for a draft, else `0`. `author_handle` is a snapshot taken at create and is empty once
/// the author's account is deleted. Timestamps are RFC3339; `merged_at` is empty unless
/// [`STATE_MERGED`]. `closed_by_handle` and `closed_at` name who closed it and when, empty unless
/// [`STATE_CLOSED`] (a reopen clears them). `merged_by_handle` is the handle of the user whose push
/// of the target branch merged it, empty when the merge was found otherwise or the pusher is unknown.
/// The handles are snapshots, empty once the account is deleted. `comment_count` counts every
/// comment of the merge request, replies included.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRequest {
    pub id: String,
    pub repository: String,
    pub number: i64,
    pub source_branch: String,
    pub target_branch: String,
    pub source_head: String,
    pub base_head: String,
    pub title: String,
    pub description: String,
    pub author_id: String,
    pub author_handle: String,
    /// [`STATE_OPEN`], [`STATE_CLOSED`] or [`STATE_MERGED`].
    pub state: String,
    pub draft: i64,
    pub labels: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
    pub merged_at: String,
    pub closed_by_handle: String,
    pub closed_at: String,
    pub merged_by_handle: String,
    #[serde(default)]
    pub merge_revision: String,
    pub comment_count: i64,
    /// When review found `source_branch` deleted (RFC3339), in every state; empty while it is not known to be.
    /// A branch brought back under its id empties it again; a new branch of the same name is another
    /// branch. An open merge request with it set is blocked.
    #[serde(default)]
    pub source_deleted_at: String,
    /// The name of that deleted branch, which no branch listing holds any more; empty while
    /// `source_deleted_at` is, and when nobody told review the name.
    #[serde(default)]
    pub source_branch_name: String,
}

/// One page of [`crate::User::list`], newest first. `next_cursor` is opaque and EMPTY when the
/// page is the last one. `counts` apply every filter of the list but `state`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRequestPage {
    pub items: Vec<MergeRequest>,
    pub next_cursor: String,
    pub counts: StateCounts,
    /// One per item, in item order, when [`crate::User::list`] was asked `with_review_state`; else empty.
    /// [`crate::User::public_list`] never fills it.
    #[serde(default)]
    pub review_states: Vec<ListReviewState>,
}

/// The review state of one [`MergeRequestPage`] item, as [`crate::User::get`] answers it for the caller now:
/// its reviewers, [`MergeRequestView::approvals`] and [`MergeRequestView::merge_allowed`], required checks included.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListReviewState {
    pub merge_request_id: String,
    pub reviewers: Vec<Reviewer>,
    pub approvals: i64,
    pub merge_allowed: bool,
}

/// How many merge requests [`crate::User::list`] finds in each state: `open` counts the open ones that are not
/// drafts, `draft` the open drafts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateCounts {
    pub open: i64,
    pub merged: i64,
    pub closed: i64,
    #[serde(default)]
    pub draft: i64,
}

/// How many open merge requests [`crate::User::open_counts`] finds in `repository`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryCount {
    pub repository: String,
    pub open: i64,
}

/// A reviewer of a merge request. `handle` is a snapshot, empty once the account is
/// deleted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reviewer {
    pub user_id: String,
    pub handle: String,
    /// [`REVIEWER_REQUESTED`], [`REVIEWER_APPROVED`] or [`REVIEWER_CHANGES_REQUESTED`]; empty only in the answer
    /// of [`crate::User::review`] to a caller who is no reviewer.
    pub state: String,
    /// The source head of the reviewer's latest verdict, empty when they never gave one; a
    /// later push leaves it.
    #[serde(default)]
    pub reviewed_head: String,
    /// RFC3339 time of the latest verdict, empty when they never gave one.
    #[serde(default)]
    pub reviewed_at: String,
    /// How many verdicts the reviewer gave; a reviewer kept by `set_reviewers` keeps it, a removed one loses it.
    #[serde(default)]
    pub rounds: i64,
    /// Whether `reviewed_head` is the merge request's current source head.
    #[serde(default)]
    pub current: bool,
    /// The comment body submitted with the latest verdict, empty when none was given.
    #[serde(default)]
    pub verdict_comment: String,
    /// The model slug declared with the reviewer's latest verdict ([`TIMELINE_REVIEWED`] event);
    /// empty while `state` is [`REVIEWER_REQUESTED`] or when that verdict declared none.
    #[serde(default)]
    pub model: String,
    /// The agent type declared with the same verdict as `model`, empty under the same rule.
    #[serde(default)]
    pub agent_type: String,
}

/// A comment. A top-level comment has an empty `thread_root`; a reply names its thread's
/// top-level comment. `file` is empty for a comment on the whole merge request; `line` is
/// `0` for none, else 1-based; `side` is [`SIDE_OLD`] or [`SIDE_NEW`] on a line comment, empty
/// otherwise; `revision` is the signature the comment was written against, empty for none. `resolved` is `1` on a resolved top-level comment, else `0`.
/// `author_handle` is a snapshot, empty once the account is deleted (the comment stays).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewComment {
    pub id: String,
    pub author_id: String,
    pub author_handle: String,
    pub body: String,
    pub file: String,
    pub line: i64,
    pub side: String,
    pub revision: String,
    pub thread_root: String,
    pub resolved: i64,
    #[serde(default)]
    pub resolved_by_handle: String,
    /// RFC3339.
    pub created_at: String,
    /// The model slug the comment's writer declared, empty when none was.
    #[serde(default)]
    pub model: String,
    /// The agent type the comment's writer declared, empty when none was.
    #[serde(default)]
    pub agent_type: String,
}

/// The answer of [`crate::User::get`]: the merge request, its reviewers, the number of
/// [`REVIEWER_APPROVED`] reviewers at the current head, the merge gate and one page of comments (oldest first; `next_cursor`
/// is EMPTY on the last page). Viewed files are not in it: [`crate::User::viewed_files`] reads
/// them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRequestView {
    pub merge_request: MergeRequest,
    pub reviewers: Vec<Reviewer>,
    /// [`REVIEWER_APPROVED`] reviewers whose [`Reviewer::current`] is true and who hold `write` on the
    /// repository now: approvals at the current head.
    pub approvals: i64,
    pub comments: Vec<ReviewComment>,
    pub next_cursor: String,
    /// Whether the repository's [`RepositoryRules`] let the author merge now: `merge_blockers` is empty.
    /// [`crate::User::merge_now`] refuses while it is false; a merge pushed to Lore without review is only observed.
    #[serde(default)]
    pub merge_allowed: bool,
    /// Why the merge is not allowed, one sentence each: the merge request is not open, its source branch was
    /// deleted, is a draft, or
    /// (with `review_required`) a reviewer requested changes at the current head, at any round, or
    /// fewer current approvals than `approvals_required` while no reviewer's
    /// `rounds` reached [`RepositoryRules::round_limit`] and somebody but the author may review.
    /// Only a reviewer who holds `write` on the repository now counts, in each of these.
    /// While approvals count, so do the code owners: one sentence for each touched rule nobody met, or one while the
    /// changed files are not known. [`User::public_get`] answers one sentence that names neither rule nor owner.
    /// The review sentences go while `override_head` is the current source head. A reviewer is
    /// named by handle, `unknown user` when the handle was cleared, never by user id.
    /// Then, on an open merge request, one sentence for each of `required_checks` that is not
    /// [`STATUS_SUCCESS`] at the source head: missing, pending, failed or in error. Neither an override nor
    /// `review_required` off lifts those. The sentences are for people: a program reads `review_blocked`,
    /// `required_checks`, `statuses` and [`MergeRequest::source_deleted_at`].
    #[serde(default)]
    pub merge_blockers: Vec<String>,
    /// The source head the author last overrode the review at ([`crate::User::override_review`]),
    /// empty when never; it counts only while it is [`MergeRequest::source_head`], so a later
    /// push voids it.
    #[serde(default)]
    pub override_head: String,
    /// The reason of that override, empty when never.
    #[serde(default)]
    pub override_reason: String,
    /// The user id of the author who recorded that override, empty when never.
    #[serde(default)]
    pub override_by: String,
    /// Whether the review blocks the merge: changes requested, missing approvals or the code owners are among
    /// `merge_blockers`. A draft, a merge request that is not open and a required check do not set it.
    /// False from a server without checks too, which answers no `required_checks`.
    #[serde(default)]
    pub review_blocked: bool,
    /// The contexts the repository requires now ([`RequiredChecks::contexts`]). One without an entry in
    /// `statuses` was never reported at the source head.
    #[serde(default)]
    pub required_checks: Vec<String>,
    /// Every status of [`MergeRequest::source_head`], required or not, in byte order of the context.
    #[serde(default)]
    pub statuses: Vec<RevisionStatus>,
    /// The approvals the rules ask of a request into this target branch: its number in
    /// [`RepositoryRules::branch_approvals`], else [`RepositoryRules::approvals_required`]. Absent while
    /// `review_required` is off and from a server without the field; `0` only when the number is `0`. A reviewer
    /// at the round limit and an override lift the approvals but leave the number, and so does `approvals_waived`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals_required: Option<i64>,
    /// Fewer approvals than `approvals_required` were given and the merge does not wait for the rest: nobody but
    /// the author holds `write` or `review` on the repository. Changes requested, code owners and required checks
    /// still block. False too when an override or the round limit lifted the approvals, and while who may
    /// review cannot be read, which leaves the approvals required.
    #[serde(default)]
    pub approvals_waived: bool,
    /// What the merge request waits for from the code owners ([`RepositoryRules::path_owners`]).
    #[serde(default)]
    pub code_owners: CodeOwnersGate,
    /// The merge under way; closing the merge request and merging it again are Conflict meanwhile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_merge: Option<RunningMerge>,
    /// Why the last merge at the current source head did not happen, while the merge request is open and none is under way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refusal: Option<MergeRefusal>,
    /// How [`crate::User::merge_now`] merged a merged merge request: [`crate::MERGE_KIND_MERGE`] or
    /// [`crate::MERGE_KIND_SQUASH`], whose source branch's own revisions are not in the target branch. Empty for a
    /// merge pushed to Lore by other means, and from a server without the field.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub merged_kind: String,
    /// The ids of the comments among `comments` whose suggestion [`crate::User::apply_suggestion`] may be offered for:
    /// they start an open thread on a line of the new side with a revision and hold exactly one `suggestion` block, and
    /// the merge request is open with its source branch there and no merge under way. Not looked at: the caller's
    /// rights, whether the line was changed since, whether the file is text of a size that can be changed, locks and
    /// whether the suggestion was applied already; the call itself answers those. Empty in a public answer.
    #[serde(default)]
    pub applicable_suggestions: Vec<String>,
}

/// A file the caller marked viewed by [`crate::User::viewed`], at the `revision` of its latest
/// mark.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewedFile {
    pub file: String,
    pub revision: String,
}

/// One page of [`crate::User::viewed_files`], ordered by `file`. `next_cursor` is opaque and
/// EMPTY when the page is the last one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewedFilePage {
    pub items: Vec<ViewedFile>,
    pub next_cursor: String,
}

/// A merge request matched to a target-branch merge revision by [`crate::User::by_merge_revisions`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRevisionRef {
    pub revision: String,
    pub merge_request_id: String,
    pub number: i64,
    pub target_branch: String,
}

/// A comment on a specific revision outside a merge request ([`crate::User::comment_revision`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionComment {
    pub id: String,
    pub repository: String,
    pub revision: String,
    pub author_id: String,
    pub author_handle: String,
    pub body: String,
    pub file: String,
    pub line: i64,
    pub side: String,
    pub thread_root: String,
    /// RFC3339.
    pub created_at: String,
}

/// One page of [`crate::User::revision_comments`], oldest first. `next_cursor` is opaque and EMPTY on the last page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionCommentPage {
    pub items: Vec<RevisionComment>,
    pub next_cursor: String,
}
