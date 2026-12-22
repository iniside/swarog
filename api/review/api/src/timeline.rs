//! The lifecycle events of merge requests: one merge request's timeline and the activity across repositories.

use serde::{Deserialize, Serialize};

/// [`TimelineEvent::kind`] when a merge request is opened.
pub const TIMELINE_OPENED: &str = "opened";
/// [`TimelineEvent::kind`] when a draft merge request is marked ready.
pub const TIMELINE_READY: &str = "ready";
/// [`TimelineEvent::kind`] when the title or description is edited.
pub const TIMELINE_EDITED: &str = "edited";
/// [`TimelineEvent::kind`] when reviewers are updated.
pub const TIMELINE_REVIEWERS: &str = "reviewers";
/// [`TimelineEvent::kind`] when new revisions are pushed to the source branch.
pub const TIMELINE_PUSHED: &str = "pushed";
/// [`TimelineEvent::kind`] when a reviewer submits a verdict.
pub const TIMELINE_REVIEWED: &str = "reviewed";
/// [`TimelineEvent::kind`] when a comment thread is resolved.
pub const TIMELINE_RESOLVED: &str = "resolved";
/// [`TimelineEvent::kind`] when a merge request is closed.
pub const TIMELINE_CLOSED: &str = "closed";
/// [`TimelineEvent::kind`] when a closed merge request is reopened.
pub const TIMELINE_REOPENED: &str = "reopened";
/// [`TimelineEvent::kind`] when a merge request is merged.
pub const TIMELINE_MERGED: &str = "merged";
/// [`TimelineEvent::kind`] when the author overrides review blockers.
pub const TIMELINE_OVERRIDDEN: &str = "overridden";
/// [`TimelineEvent::kind`] when review finds the source branch of an open merge request deleted; no actor.
pub const TIMELINE_SOURCE_DELETED: &str = "source_deleted";
/// [`TimelineEvent::kind`] when a source branch the timeline shows as deleted is back; no actor. `detail` is its
/// head, empty when it has no revision.
pub const TIMELINE_SOURCE_RESTORED: &str = "source_restored";
/// [`TimelineEvent::kind`] when the actor deleted the merged source branch, by Lore's own answer
/// ([`crate::User::delete_source_branches`]). `detail` is the head it was deleted at, empty when unknown.
pub const TIMELINE_BRANCH_DELETED: &str = "branch_deleted";
/// [`TimelineEvent::kind`] when the repository's rule ([`crate::BranchCleanup`]) deleted the merged source branch;
/// no actor. `detail` as in [`TIMELINE_BRANCH_DELETED`].
pub const TIMELINE_BRANCH_DELETED_BY_RULE: &str = "branch_deleted_by_rule";
/// [`TimelineEvent::kind`] when the merged source branch is gone after the actor asked to delete it and the answer
/// was lost: **who deleted it is not known**, so show "asked for by", never "deleted by". `detail` as in
/// [`TIMELINE_BRANCH_DELETED`]; no actor once the account is purged.
pub const TIMELINE_BRANCH_DELETION_ASKED: &str = "branch_deletion_asked";
/// [`TimelineEvent::kind`] as [`TIMELINE_BRANCH_DELETION_ASKED`], asked for by the repository's rule; no actor.
pub const TIMELINE_BRANCH_DELETION_ASKED_BY_RULE: &str = "branch_deletion_asked_by_rule";
/// [`TimelineEvent::kind`] when the rule gave up on the branch; no actor. `detail` is the reason, a
/// `DELETION_` or `KEPT_` constant, followed after one space by the head of
/// [`crate::DELETION_HEAD_MOVED`] or the merge request number of [`crate::DELETION_IN_USE`].
pub const TIMELINE_BRANCH_KEPT: &str = "branch_kept";

/// [`ReviewActivityEvent::actor_kind`] of an agent account, named with its owner in `agent_of_handle`.
pub const ACTOR_AGENT: &str = "agent";
/// [`ReviewActivityEvent::actor_kind`] of a person, set only when accounts answered both lookups.
pub const ACTOR_PERSON: &str = "person";
/// [`ReviewActivityEvent::actor_kind`] when accounts did not answer, or the actor is no longer a user.
pub const ACTOR_UNKNOWN: &str = "unknown";

/// One lifecycle event on a merge request's timeline ([`crate::User::timeline`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineEvent {
    pub id: String,
    pub kind: String,
    pub actor_id: String,
    pub actor_handle: String,
    pub detail: String,
    /// RFC3339.
    pub created_at: String,
    /// The model slug the reviewer declared with a [`TIMELINE_REVIEWED`] event, empty when none
    /// was and on every other kind.
    #[serde(default)]
    pub model: String,
    /// The agent type declared with the same event as `model`, empty under the same rule.
    #[serde(default)]
    pub agent_type: String,
}

/// One page of [`crate::User::timeline`], oldest first. `next_cursor` is opaque and EMPTY on the last page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelinePage {
    pub items: Vec<TimelineEvent>,
    pub next_cursor: String,
}

/// One lifecycle event of [`crate::User::activity`]: its merge request, what happened and who did it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewActivityEvent {
    pub merge_request_id: String,
    pub number: i64,
    pub title: String,
    pub repository: String,
    /// [`TIMELINE_OPENED`], [`TIMELINE_READY`], [`TIMELINE_REVIEWED`], [`TIMELINE_MERGED`],
    /// [`TIMELINE_CLOSED`], [`TIMELINE_REOPENED`] or [`TIMELINE_OVERRIDDEN`].
    pub kind: String,
    /// The reviewer's verdict on a [`TIMELINE_REVIEWED`] event, else empty.
    pub verdict: String,
    /// Empty once the actor's account is purged.
    pub actor_id: String,
    /// Empty when neither the event nor accounts name the actor.
    pub actor_handle: String,
    /// [`ACTOR_AGENT`], [`ACTOR_PERSON`] or [`ACTOR_UNKNOWN`].
    pub actor_kind: String,
    /// The owner's handle of an [`ACTOR_AGENT`].
    #[serde(default)]
    pub agent_of_handle: Option<String>,
    /// RFC3339.
    pub at: String,
}

/// One page of [`crate::User::activity`], newest first. `next_cursor` is opaque and EMPTY on the last page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewActivityPage {
    pub items: Vec<ReviewActivityEvent>,
    pub next_cursor: String,
}
