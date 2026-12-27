//! The review user ops (`api/review/api/src/lib.rs`, `review.User`): every op a `POST /review/merge-requests...`
//! as the signed-in user, on [`Gateway`]'s call path. None is retried: a replayed write could undo a newer one.

use serde::{Deserialize, Deserializer};

use super::{Gateway, OpError};

mod drafts;
pub(crate) use drafts::DraftComment;
mod merging;
pub(crate) use merging::{MergeRefusal, RefusedPath, RunningMerge};

/// A `0`/`1` flag of the review wire (`draft`, `resolved`) as a bool.
fn flag<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(i64::deserialize(deserializer)? != 0)
}

/// A merge request (`reviewapi::MergeRequest`). Handles are empty once the account is deleted;
/// `merged_at`, `closed_by_handle` and `closed_at` are empty unless the state says so.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct MergeRequest {
    pub(crate) id: String,
    /// The merge request's number, one sequence for every repository, `!1`, `!2`…: what users see; the id stays in URLs.
    pub(crate) number: i64,
    pub(crate) repository: String,
    pub(crate) source_branch: String,
    pub(crate) target_branch: String,
    pub(crate) source_head: String,
    pub(crate) base_head: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) author_id: String,
    pub(crate) author_handle: String,
    /// `open`, `closed` or `merged`.
    pub(crate) state: String,
    #[serde(deserialize_with = "flag")]
    pub(crate) draft: bool,
    pub(crate) labels: Vec<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    pub(crate) merged_at: String,
    pub(crate) closed_by_handle: String,
    pub(crate) closed_at: String,
    pub(crate) merged_by_handle: String,
    #[serde(default)]
    pub(crate) merge_revision: String,
    pub(crate) comment_count: i64,
    /// When review found the source branch deleted, empty while it is not known to be; a gateway without it says
    /// nothing.
    #[serde(default)]
    pub(crate) source_deleted_at: String,
    /// The name of that deleted branch, which no listing holds; empty while `source_deleted_at` is, and when nobody
    /// told review.
    #[serde(default)]
    pub(crate) source_branch_name: String,
}

/// One page of `review.list` (`reviewapi::MergeRequestPage`), newest first; `next_cursor` is empty on the
/// last page. `counts` apply every filter but the state.
#[derive(Debug, Deserialize)]
pub(crate) struct MergeRequestPage {
    pub(crate) items: Vec<MergeRequest>,
    pub(crate) next_cursor: String,
    pub(crate) counts: StateCounts,
    /// One per item, in item order, when the list was asked [`ListFilter::with_review_state`]; else empty.
    #[serde(default)]
    pub(crate) review_states: Vec<ListReviewState>,
}

/// The review state of one [`MergeRequestPage`] item for the caller now (`reviewapi::ListReviewState`), as
/// `review.get` answers it: its reviewers, approvals and whether the author may merge.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct ListReviewState {
    pub(crate) merge_request_id: String,
    pub(crate) reviewers: Vec<Reviewer>,
    pub(crate) approvals: i64,
    pub(crate) merge_allowed: bool,
}

/// One lifecycle event of `review.activity` (`reviewapi::ReviewActivityEvent`): its merge request, what happened and
/// who did it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ReviewActivityEvent {
    pub(crate) merge_request_id: String,
    pub(crate) number: i64,
    pub(crate) title: String,
    pub(crate) repository: String,
    /// `opened`, `ready`, `reviewed`, `merged`, `closed`, `reopened` or `overridden`.
    pub(crate) kind: String,
    /// The reviewer's verdict on a `reviewed` event, else empty.
    pub(crate) verdict: String,
    /// Empty once the actor's account is purged.
    pub(crate) actor_id: String,
    /// Empty when neither the event nor accounts name the actor.
    pub(crate) actor_handle: String,
    /// `super::ACTOR_AGENT`, `super::ACTOR_PERSON` or `super::ACTOR_UNKNOWN`.
    pub(crate) actor_kind: String,
    /// The owner's handle of an agent.
    #[serde(default)]
    pub(crate) agent_of_handle: Option<String>,
    /// RFC3339.
    pub(crate) at: String,
}

/// One page of `review.activity` (`reviewapi::ReviewActivityPage`), newest first; `next_cursor` is empty on the last
/// page.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ReviewActivityPage {
    pub(crate) items: Vec<ReviewActivityEvent>,
    pub(crate) next_cursor: String,
}

/// `reviewapi::MAX_ACTIVITY_LIMIT`: the most events one `review.activity` page carries.
#[cfg(test)]
pub(crate) const MAX_ACTIVITY_LIMIT: i64 = 50;

/// `open` counts the open merge requests that are not drafts, `draft` the open drafts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct StateCounts {
    pub(crate) open: i64,
    pub(crate) merged: i64,
    pub(crate) closed: i64,
    pub(crate) draft: i64,
}

/// A reviewer (`reviewapi::Reviewer`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Reviewer {
    pub(crate) user_id: String,
    pub(crate) handle: String,
    /// `requested`, `approved` or `changes_requested`.
    pub(crate) state: String,
    /// The source head of the latest verdict; empty when none.
    #[serde(default)]
    pub(crate) reviewed_head: String,
    #[serde(default)]
    pub(crate) reviewed_at: String,
    /// How many verdicts the reviewer gave.
    #[serde(default)]
    pub(crate) rounds: i64,
    /// The latest verdict is at the merge request's current source head.
    #[serde(default)]
    pub(crate) current: bool,
    #[serde(default)]
    pub(crate) verdict_comment: String,
    /// The model of the author's agent that wrote it; empty without provenance.
    #[serde(default)]
    pub(crate) model: String,
    #[serde(default)]
    pub(crate) agent_type: String,
}

/// A comment (`reviewapi::ReviewComment`): `thread_root` empty on a top-level comment, `file` empty on one
/// about the whole merge request, `line` `0` for none.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct ReviewComment {
    pub(crate) id: String,
    pub(crate) author_handle: String,
    pub(crate) body: String,
    pub(crate) file: String,
    pub(crate) line: i64,
    /// `old` or `new` on a line comment, else empty.
    pub(crate) side: String,
    pub(crate) revision: String,
    pub(crate) thread_root: String,
    #[serde(deserialize_with = "flag")]
    pub(crate) resolved: bool,
    #[serde(default)]
    pub(crate) resolved_by_handle: String,
    pub(crate) created_at: String,
    /// The model of the author's agent that wrote it; empty without provenance.
    #[serde(default)]
    pub(crate) model: String,
    #[serde(default)]
    pub(crate) agent_type: String,
}

/// The answer of `review.get` (`reviewapi::MergeRequestView`): comments oldest first, `next_cursor` empty on
/// their last page.
#[derive(Debug, Deserialize)]
pub(crate) struct MergeRequestView {
    pub(crate) merge_request: MergeRequest,
    pub(crate) reviewers: Vec<Reviewer>,
    pub(crate) approvals: i64,
    pub(crate) comments: Vec<ReviewComment>,
    pub(crate) next_cursor: String,
    /// The repository's merge rules let the author merge now.
    #[serde(default)]
    pub(crate) merge_allowed: bool,
    /// Why not, one sentence each.
    #[serde(default)]
    pub(crate) merge_blockers: Vec<String>,
    /// What the code owners have to do with it; defaults from a gateway without the gate.
    #[serde(default)]
    pub(crate) code_owners: CodeOwnersGate,
    /// The source head the author overrode the review at; counts only while it is the source head.
    #[serde(default)]
    pub(crate) override_head: String,
    #[serde(default)]
    pub(crate) override_reason: String,
    /// Whether the review itself blocks; a required check does not set it.
    #[serde(default)]
    pub(crate) review_blocked: bool,
    /// The contexts the repository requires; none from a gateway without checks.
    #[serde(default)]
    pub(crate) required_checks: Option<Vec<String>>,
    /// The statuses of the source head; none from a gateway without checks.
    #[serde(default)]
    pub(crate) statuses: Option<Vec<RevisionStatus>>,
    /// The approvals the rules ask of the target branch now, whatever the request's state; none while review is not
    /// required and from a gateway without the number.
    #[serde(default)]
    pub(crate) approvals_required: Option<i64>,
    /// Approvals are missing and not waited for: nobody but the author may give one. False from a gateway without it.
    #[serde(default)]
    pub(crate) approvals_waived: bool,
    /// The merge under way.
    #[serde(default)]
    pub(crate) running_merge: Option<RunningMerge>,
    /// Why the last merge at the current source head did not happen.
    #[serde(default)]
    pub(crate) last_refusal: Option<MergeRefusal>,
    /// `merge` or `squash` of a request merged from the page; empty for any other.
    #[serde(default)]
    pub(crate) merged_kind: String,
}

/// The last report of one check on one revision (`reviewapi::RevisionStatus`). A public read fills only `context`,
/// `state` and `updated_at`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct RevisionStatus {
    pub(crate) context: String,
    /// `pending`, `success`, `failure` or `error`.
    pub(crate) state: String,
    pub(crate) description: String,
    pub(crate) url: String,
    pub(crate) reporter_handle: String,
    pub(crate) updated_at: String,
}

/// The checks a repository requires for a merge (`reviewapi::RequiredChecks`); `revision` is `0` while it never had a
/// list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
pub(crate) struct RequiredChecks {
    pub(crate) contexts: Vec<String>,
    pub(crate) revision: i64,
}

/// The approvals a merge into the branch `branch` (id) needs (`reviewapi::BranchApproval`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
pub(crate) struct BranchApproval {
    pub(crate) branch: String,
    pub(crate) approvals: i64,
}

/// The branches with a number of approvals of their own (`reviewapi::BranchApprovals`); `revision` is `0` while the
/// repository never had a list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
pub(crate) struct BranchApprovals {
    pub(crate) branches: Vec<BranchApproval>,
    pub(crate) revision: i64,
}

/// The merge rules of one repository (`reviewapi::RepositoryRules`); `revision` is `0` while none are stored.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
pub(crate) struct RepositoryRules {
    pub(crate) review_required: bool,
    pub(crate) round_limit: i64,
    pub(crate) approvals_required: i64,
    pub(crate) override_allowed: bool,
    pub(crate) revision: i64,
    /// Read only: `review.setRules` ignores it. None from a gateway without checks.
    #[serde(default)]
    pub(crate) required_checks: Option<RequiredChecks>,
    /// Read only, as `required_checks`. None from a gateway without the rule.
    #[serde(default)]
    pub(crate) branch_cleanup: Option<BranchCleanup>,
    /// Read only, as `required_checks`. None from a gateway without the numbers.
    #[serde(default)]
    pub(crate) branch_approvals: Option<BranchApprovals>,
    /// Read only, as `required_checks`. None from a gateway without code owners.
    #[serde(default)]
    pub(crate) path_owners: Option<PathOwners>,
}

/// One owner of one rule (`reviewapi::RuleOwner`); `may_review` is answered to a rule editor only.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
pub(crate) struct RuleOwner {
    pub(crate) handle: String,
    #[serde(default)]
    pub(crate) may_review: Option<bool>,
    /// The right was asked for and could not be read: the owner has not lost it. False from an older gateway.
    #[serde(default)]
    pub(crate) right_unread: bool,
}

/// One stored rule (`reviewapi::OwnerRule`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
pub(crate) struct OwnerRule {
    pub(crate) pattern: String,
    pub(crate) owners: Vec<RuleOwner>,
}

/// The code owners of a repository (`reviewapi::PathOwners`); `revision` is `0` while it never had a list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
pub(crate) struct PathOwners {
    pub(crate) rules: Vec<OwnerRule>,
    pub(crate) revision: i64,
}

/// What the code owners have to do with one merge request (`reviewapi::CodeOwnersGate`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct CodeOwnersGate {
    /// `reading`, `unreadable` or `known`; empty without rules and for a request that is not open.
    pub(crate) state: String,
    /// The code owners are among the merge blockers.
    pub(crate) awaited: bool,
    /// Why nothing waits for them: `override`, `review_not_required` or `round_limit`; empty while they count.
    pub(crate) lifted: String,
    /// The touched rules; empty in a public answer.
    pub(crate) rules: Vec<TouchedRule>,
}

/// A rule that matches a changed path (`reviewapi::TouchedRule`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct TouchedRule {
    pub(crate) pattern: String,
    /// `met`, `waiting` or `unmeetable`.
    pub(crate) state: String,
    pub(crate) owners: Vec<TouchedRuleOwner>,
}

/// One owner of a [`TouchedRule`] (`reviewapi::TouchedRuleOwner`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct TouchedRuleOwner {
    pub(crate) handle: String,
    pub(crate) author: bool,
    pub(crate) reviewer: bool,
    pub(crate) approved: bool,
    /// Absent when not asked for or not read; only `Some(false)` says the right is lost.
    pub(crate) may_review: Option<bool>,
}

/// The answer of `review.askOwners` (`reviewapi::OwnersAsked`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct OwnersAsked {
    pub(crate) asked: Vec<String>,
    pub(crate) not_asked: Vec<OwnerNotAsked>,
}

/// An owner `review.askOwners` did not add; `reason` is `reviewer`, `no_right`, `right_unread` or `full`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct OwnerNotAsked {
    pub(crate) handle: String,
    pub(crate) reason: String,
}

/// One rule as `review.setPathOwners` takes it (`reviewapi::SetOwnerRule`).
#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct SetOwnerRule {
    pub(crate) pattern: String,
    pub(crate) owners: Vec<String>,
}

/// The rule "delete the source branch after a merge" (`reviewapi::BranchCleanup`); `revision` is `0` while it was never
/// set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
pub(crate) struct BranchCleanup {
    pub(crate) enabled: bool,
    pub(crate) revision: i64,
}

/// What `review.deleteSourceBranches` did for one merge request (`reviewapi::SourceBranchDeletion`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct SourceBranchDeletion {
    pub(crate) merge_request_id: String,
    pub(crate) result: String,
    pub(crate) branch_name: String,
    pub(crate) head: String,
    pub(crate) in_use_by: i64,
}

/// The latest merged merge request from one branch (`reviewapi::MergedSource`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct MergedSource {
    pub(crate) branch: String,
    pub(crate) merge_request_id: String,
    pub(crate) number: i64,
    pub(crate) source_head: String,
    /// The open merge request, drafts included, that uses the branch; `0` for none.
    pub(crate) in_use_by: i64,
}

/// A file the caller marked viewed, at the revision of its latest mark (`reviewapi::ViewedFile`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ViewedFile {
    pub(crate) file: String,
    pub(crate) revision: String,
}

/// One page of `review.viewedFiles` (`reviewapi::ViewedFilePage`), ordered by file.
#[derive(Debug, Deserialize)]
pub(crate) struct ViewedFilePage {
    pub(crate) items: Vec<ViewedFile>,
    pub(crate) next_cursor: String,
}

/// How many open merge requests `review.openCounts` finds in `repository`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct RepositoryCount {
    pub(crate) repository: String,
    pub(crate) open: i64,
}

/// A merge request matched to a target-branch merge revision (`reviewapi::MergeRevisionRef`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct MergeRevisionRef {
    pub(crate) revision: String,
    pub(crate) merge_request_id: String,
    pub(crate) number: i64,
    pub(crate) target_branch: String,
}

/// One lifecycle event on a merge request's timeline (`reviewapi::TimelineEvent`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct TimelineEvent {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) actor_id: String,
    pub(crate) actor_handle: String,
    pub(crate) detail: String,
    pub(crate) created_at: String,
    /// The model of the author's agent that wrote it; empty without provenance.
    #[serde(default)]
    pub(crate) model: String,
    #[serde(default)]
    pub(crate) agent_type: String,
}

/// One page of `review.timeline` (`reviewapi::TimelinePage`), oldest first; `next_cursor` is empty on the last page.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct TimelinePage {
    pub(crate) items: Vec<TimelineEvent>,
    pub(crate) next_cursor: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct RevisionComment {
    pub(crate) id: String,
    pub(crate) repository: String,
    pub(crate) revision: String,
    pub(crate) author_id: String,
    pub(crate) author_handle: String,
    pub(crate) body: String,
    pub(crate) file: String,
    pub(crate) line: i64,
    pub(crate) side: String,
    pub(crate) thread_root: String,
    pub(crate) created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct RevisionCommentPage {
    pub(crate) items: Vec<RevisionComment>,
    pub(crate) next_cursor: String,
}

pub(crate) const MAX_REVISION_COMMENTS_LIMIT: i64 = 100;

/// `reviewapi::MAX_BRANCH_DELETIONS`: the most merge requests one `review.deleteSourceBranches` call names.
pub(crate) const MAX_BRANCH_DELETIONS: usize = 50;

/// `reviewapi::MAX_MERGE_REVISIONS`: the most revision signatures one `review.byMergeRevisions` call names.
pub(crate) const MAX_MERGE_REVISIONS: usize = 50;

/// `reviewapi::MAX_COUNTED_REPOSITORIES`: the most repository ids one `review.openCounts` call names.
pub(crate) const MAX_COUNTED_REPOSITORIES: usize = 1_000;

/// `reviewapi::MAX_ID_BYTES`: the longest user id `review.list` takes as an author or reviewer filter.
pub(crate) const MAX_ID_BYTES: usize = 64;

/// The filters of `review.list`; each empty one keeps every merge request.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ListFilter<'a> {
    /// A repository id; empty lists every repository the caller reads.
    pub(crate) repository: &'a str,
    /// `open` (not drafts), `draft` (open drafts), `closed` or `merged`.
    pub(crate) state: &'a str,
    pub(crate) author_id: &'a str,
    pub(crate) reviewer_id: &'a str,
    /// Also answer each item's [`ListReviewState`] (`with_review_state`), at the cost of the reviewer reads and authz
    /// checks `review.get` makes; sent only when set, and never by an anonymous list.
    pub(crate) with_review_state: bool,
}

/// What `review.create` opens.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NewMergeRequest<'a> {
    pub(crate) repository: &'a str,
    pub(crate) source_branch: &'a str,
    pub(crate) target_branch: &'a str,
    pub(crate) title: &'a str,
    pub(crate) description: &'a str,
    pub(crate) draft: bool,
    pub(crate) labels: &'a [String],
    /// Handles.
    pub(crate) reviewers: &'a [String],
}

/// What `review.comment` adds: a line comment names `file`, `line` above 0 and `side`; a reply names its
/// thread's top-level comment in `thread_root`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NewComment<'a> {
    pub(crate) body: &'a str,
    pub(crate) file: &'a str,
    pub(crate) line: i64,
    pub(crate) side: &'a str,
    pub(crate) revision: &'a str,
    pub(crate) thread_root: &'a str,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NewRevisionComment<'a> {
    pub(crate) body: &'a str,
    pub(crate) file: &'a str,
    pub(crate) line: i64,
    pub(crate) side: &'a str,
    pub(crate) thread_root: &'a str,
}

/// The review ops; `bearer` is `Some` for a signed-in user and `None` for anonymous public reads.
pub(crate) struct Review<'a> {
    gateway: &'a Gateway,
    bearer: Option<&'a str>,
}

impl Gateway {
    /// The review ops as the user whose access token is `bearer`.
    pub(crate) fn review<'a>(&'a self, bearer: &'a str) -> Review<'a> {
        Review {
            gateway: self,
            bearer: Some(bearer),
        }
    }

    /// The review ops as the signed-in user (`Some(bearer)`) or anonymously (`None`: only the `auth = "none"` reads of
    /// one repository, every other op Unauthorized before any call).
    pub(crate) fn review_as<'a>(&'a self, bearer: Option<&'a str>) -> Review<'a> {
        Review { gateway: self, bearer }
    }
}

/// The path of op `op` of merge request `id`, the opaque id percent-encoded so it stays one path segment. An id
/// no segment can carry (empty, `.` or `..`, which URL parsing collapses) names no merge request: NotFound.
fn merge_request_path(id: &str, op: &str) -> Result<String, OpError> {
    Ok(format!("review/merge-requests/{}/{op}", super::encode_segment(id)?))
}

/// The public path of op `op` of merge request `id`, as [`merge_request_path`] builds the user one.
fn public_merge_request_path(id: &str, op: &str) -> Result<String, OpError> {
    Ok(format!(
        "review/public/merge-requests/{}/{op}",
        super::encode_segment(id)?
    ))
}

impl Review<'_> {
    fn require_bearer(&self) -> Result<&str, OpError> {
        self.bearer.ok_or(OpError::Unauthorized)
    }

    async fn call<T: serde::de::DeserializeOwned>(&self, path: &str, body: &serde_json::Value) -> Result<T, OpError> {
        self.gateway.call(path, Some(self.require_bearer()?), body).await
    }

    async fn send(&self, path: &str, body: &serde_json::Value) -> Result<(), OpError> {
        self.gateway
            .send(path, Some(self.require_bearer()?), body)
            .await
            .map(drop)
    }

    /// The page after `cursor` (empty: the first) of the merge requests `filter` keeps (`review.list`).
    /// Anonymous, it reads one repository (`review.publicList`) and refuses an author or reviewer filter, or no
    /// repository, as Unauthorized before any call.
    pub(crate) async fn list(
        &self,
        filter: &ListFilter<'_>,
        cursor: &str,
        limit: u32,
    ) -> Result<MergeRequestPage, OpError> {
        if self.bearer.is_none() {
            if filter.repository.is_empty() || !filter.author_id.is_empty() || !filter.reviewer_id.is_empty() {
                return Err(OpError::Unauthorized);
            }
            let body = serde_json::json!({
                "repository": filter.repository,
                "state": filter.state,
                "cursor": cursor,
                "limit": limit,
            });
            return self
                .gateway
                .call("review/public/merge-requests/list", None, &body)
                .await;
        }
        let mut body = serde_json::json!({
            "repository": filter.repository,
            "state": filter.state,
            "author_id": filter.author_id,
            "reviewer_id": filter.reviewer_id,
            "cursor": cursor,
            "limit": limit,
        });
        if filter.with_review_state {
            body["with_review_state"] = serde_json::Value::Bool(true);
        }
        self.call("review/merge-requests/list", &body).await
    }

    /// The page after `cursor` (empty: the first) of the merge request lifecycle events in the repositories the user
    /// reads, newest first, `limit` at most (50 at most, a larger one is clamped; `review.activity`).
    pub(crate) async fn activity(&self, cursor: &str, limit: i64) -> Result<ReviewActivityPage, OpError> {
        self.call(
            "review/activity",
            &serde_json::json!({ "cursor": cursor, "limit": limit }),
        )
        .await
    }

    /// The open merge requests of each repository of `ids` the bearer's user may read; the answer leaves out the
    /// others (`review.openCounts`).
    #[rustfmt::skip]
    pub(crate) async fn open_counts(&self, ids: &[String]) -> Result<Vec<RepositoryCount>, OpError> {
        self.call("review/merge-requests/open-counts", &serde_json::json!({ "repositories": ids })).await
    }

    /// Merge request `id` with its reviewers and the page of its comments after `cursor` (`review.get`, anonymous:
    /// `review.publicGet`).
    pub(crate) async fn get(&self, id: &str, cursor: &str, limit: u32) -> Result<MergeRequestView, OpError> {
        let body = serde_json::json!({ "cursor": cursor, "limit": limit });
        match self.bearer {
            Some(_) => self.call(&merge_request_path(id, "get")?, &body).await,
            None => {
                self.gateway
                    .call(&public_merge_request_path(id, "get")?, None, &body)
                    .await
            }
        }
    }

    /// Opens `new` (`review.create`).
    pub(crate) async fn create(&self, new: &NewMergeRequest<'_>) -> Result<MergeRequest, OpError> {
        let body = serde_json::json!({
            "repository": new.repository,
            "source_branch": new.source_branch,
            "target_branch": new.target_branch,
            "title": new.title,
            "description": new.description,
            "draft": i64::from(new.draft),
            "labels": new.labels,
            "reviewers": new.reviewers,
        });
        self.call("review/merge-requests", &body).await
    }

    /// Marks draft `id` ready for review (`review.ready`, author only).
    pub(crate) async fn ready(&self, id: &str) -> Result<MergeRequest, OpError> {
        self.call(&merge_request_path(id, "ready")?, &serde_json::json!({}))
            .await
    }

    /// Adds the owners of the unmet code owner rules of `id` as reviewers (`review.askOwners`, author only).
    pub(crate) async fn ask_owners(&self, id: &str) -> Result<OwnersAsked, OpError> {
        self.call(&merge_request_path(id, "ask-owners")?, &serde_json::json!({}))
            .await
    }

    /// Replaces the title and description of `id` (`review.edit`, author only).
    pub(crate) async fn edit(&self, id: &str, title: &str, description: &str) -> Result<MergeRequest, OpError> {
        let body = serde_json::json!({ "title": title, "description": description });
        self.call(&merge_request_path(id, "edit")?, &body).await
    }

    /// Replaces the reviewers of `id` by their `handles` and answers the new list (`review.setReviewers`,
    /// author only).
    pub(crate) async fn set_reviewers(&self, id: &str, handles: &[String]) -> Result<Vec<Reviewer>, OpError> {
        let body = serde_json::json!({ "reviewers": handles });
        self.call(&merge_request_path(id, "reviewers")?, &body).await
    }

    /// Adds `comment` to `id` (`review.comment`).
    pub(crate) async fn comment(&self, id: &str, comment: &NewComment<'_>) -> Result<ReviewComment, OpError> {
        let body = serde_json::json!({
            "body": comment.body,
            "file": comment.file,
            "line": comment.line,
            "side": comment.side,
            "revision": comment.revision,
            "thread_root": comment.thread_root,
        });
        self.call(&merge_request_path(id, "comments")?, &body).await
    }

    /// Resolves the thread that comment `comment_id` of `id` starts (`review.resolve`).
    pub(crate) async fn resolve(&self, id: &str, comment_id: &str) -> Result<(), OpError> {
        let body = serde_json::json!({ "comment_id": comment_id });
        self.send(&merge_request_path(id, "resolve")?, &body).await
    }

    /// Records the caller's `verdict` (`approve` or `request_changes`) on `id`, `body` non-empty stored as a
    /// comment, `head` the source head the verdict covers, empty for unchecked, `draft_ids` the drafts sent with it
    /// (`review.review`). The verdict `comment` records none and needs a body or a draft.
    pub(crate) async fn review(
        &self,
        id: &str,
        verdict: &str,
        body: &str,
        head: &str,
        draft_ids: &[String],
    ) -> Result<Reviewer, OpError> {
        let mut body = serde_json::json!({ "verdict": verdict, "body": body, "head": head });
        // Without drafts the body is the one every gateway takes.
        if !draft_ids.is_empty() {
            body["draft_ids"] = serde_json::json!(draft_ids);
        }
        self.call(&merge_request_path(id, "review")?, &body).await
    }

    /// Marks `file` of `id` viewed at `revision` (`viewed`) or removes the mark (`review.viewed`).
    pub(crate) async fn viewed(&self, id: &str, file: &str, revision: &str, viewed: bool) -> Result<(), OpError> {
        let body = serde_json::json!({ "file": file, "revision": revision, "viewed": i64::from(viewed) });
        self.send(&merge_request_path(id, "viewed")?, &body).await
    }

    /// The page after `cursor` of the caller's viewed marks on `id` (`review.viewedFiles`).
    pub(crate) async fn viewed_files(&self, id: &str, cursor: &str, limit: u32) -> Result<ViewedFilePage, OpError> {
        let body = serde_json::json!({ "cursor": cursor, "limit": limit });
        self.call(&merge_request_path(id, "viewed/list")?, &body).await
    }

    /// The merge rules of repository `repository` (32 lowercase hex), the defaults with revision `0` when none are
    /// stored (`review.rules`).
    pub(crate) async fn rules(&self, repository: &str) -> Result<RepositoryRules, OpError> {
        let path = format!("review/repositories/{}/rules/get", super::encode_segment(repository)?);
        self.call(&path, &serde_json::json!({})).await
    }

    /// Replaces the merge rules of `repository` by `rules` (its `revision` is ignored) when the stored revision is
    /// still `revision`, the one the form showed; Conflict otherwise (`review.setRules`, lorehub admin or owner).
    pub(crate) async fn set_rules(
        &self,
        repository: &str,
        rules: &RepositoryRules,
        revision: i64,
    ) -> Result<RepositoryRules, OpError> {
        let path = format!("review/repositories/{}/rules", super::encode_segment(repository)?);
        let body = serde_json::json!({
            "rules": {
                "review_required": rules.review_required,
                "round_limit": rules.round_limit,
                "approvals_required": rules.approvals_required,
                "override_allowed": rules.override_allowed,
                "revision": 0,
            },
            "revision": revision,
        });
        self.call(&path, &body).await
    }

    /// Replaces the required checks of `repository` by `contexts` when the stored list is still at `revision`, the one
    /// the form showed; Conflict otherwise (`review.setRequiredChecks`, lorehub admin or owner).
    pub(crate) async fn set_required_checks(
        &self,
        repository: &str,
        contexts: &[String],
        revision: i64,
    ) -> Result<RequiredChecks, OpError> {
        let path = format!(
            "review/repositories/{}/required-checks",
            super::encode_segment(repository)?
        );
        self.call(
            &path,
            &serde_json::json!({ "contexts": contexts, "revision": revision }),
        )
        .await
    }

    /// Replaces the approvals per target branch of `repository` by `branches` when the stored list is still at
    /// `revision`; Conflict otherwise (`review.setBranchApprovals`, lorehub admin or owner).
    pub(crate) async fn set_branch_approvals(
        &self,
        repository: &str,
        branches: &[BranchApproval],
        revision: i64,
    ) -> Result<BranchApprovals, OpError> {
        let path = format!(
            "review/repositories/{}/branch-approvals",
            super::encode_segment(repository)?
        );
        self.call(
            &path,
            &serde_json::json!({ "branches": branches, "revision": revision }),
        )
        .await
    }

    /// Replaces the code owners of `repository` by `rules` when the stored list is still at `revision`; Conflict
    /// otherwise (`review.setPathOwners`, lorehub admin or owner).
    pub(crate) async fn set_path_owners(
        &self,
        repository: &str,
        rules: &[SetOwnerRule],
        revision: i64,
    ) -> Result<PathOwners, OpError> {
        let path = format!("review/repositories/{}/path-owners", super::encode_segment(repository)?);
        self.call(&path, &serde_json::json!({ "rules": rules, "revision": revision }))
            .await
    }

    /// Deletes the source branch of each of `ids` and answers one result each (`review.deleteSourceBranches`).
    pub(crate) async fn delete_source_branches(&self, ids: &[String]) -> Result<Vec<SourceBranchDeletion>, OpError> {
        let body = serde_json::json!({ "merge_request_ids": ids });
        self.call("review/source-branches/delete", &body).await
    }

    /// Turns the branch cleanup rule of `repository` on or off when it is still at `revision`; Conflict otherwise
    /// (`review.setBranchCleanup`, lorehub admin or owner).
    pub(crate) async fn set_branch_cleanup(
        &self,
        repository: &str,
        enabled: bool,
        revision: i64,
    ) -> Result<BranchCleanup, OpError> {
        let path = format!(
            "review/repositories/{}/branch-cleanup",
            super::encode_segment(repository)?
        );
        self.call(&path, &serde_json::json!({ "enabled": enabled, "revision": revision }))
            .await
    }

    /// The latest merged merge request from each of `branches` of `repository` that has one (`review.mergedBySource`,
    /// anonymous: `review.publicMergedBySource`).
    pub(crate) async fn merged_by_source(
        &self,
        repository: &str,
        branches: &[String],
    ) -> Result<Vec<MergedSource>, OpError> {
        let repository = super::encode_segment(repository)?;
        let body = serde_json::json!({ "branches": branches });
        match self.bearer {
            Some(_) => {
                let path = format!("review/repositories/{repository}/merged-sources");
                self.call(&path, &body).await
            }
            None => {
                let path = format!("review/public/repositories/{repository}/merged-sources");
                self.gateway.call(&path, None, &body).await
            }
        }
    }

    /// The statuses of `revision` in `repository` (`review.revisionStatuses`, anonymous:
    /// `review.publicRevisionStatuses`).
    pub(crate) async fn revision_statuses(
        &self,
        repository: &str,
        revision: &str,
    ) -> Result<Vec<RevisionStatus>, OpError> {
        let (repository, revision) = (super::encode_segment(repository)?, super::encode_segment(revision)?);
        let body = serde_json::json!({});
        match self.bearer {
            Some(_) => {
                let path = format!("review/repositories/{repository}/revisions/{revision}/statuses/list");
                self.call(&path, &body).await
            }
            None => {
                let path = format!("review/public/repositories/{repository}/revisions/{revision}/statuses/list");
                self.gateway.call(&path, None, &body).await
            }
        }
    }

    /// Closes `id` (`review.close`).
    pub(crate) async fn close(&self, id: &str) -> Result<MergeRequest, OpError> {
        self.call(&merge_request_path(id, "close")?, &serde_json::json!({}))
            .await
    }

    /// Reopens `id` (`review.reopen`).
    pub(crate) async fn reopen(&self, id: &str) -> Result<MergeRequest, OpError> {
        self.call(&merge_request_path(id, "reopen")?, &serde_json::json!({}))
            .await
    }

    /// Merge requests in `repository` whose `merge_revision` is in `revisions` (`review.byMergeRevisions`).
    pub(crate) async fn by_merge_revisions(
        &self,
        repository: &str,
        revisions: &[String],
    ) -> Result<Vec<MergeRevisionRef>, OpError> {
        let path = format!(
            "review/repositories/{}/merge-revisions",
            super::encode_segment(repository)?
        );
        self.call(&path, &serde_json::json!({ "revisions": revisions })).await
    }

    /// The page after `cursor` of lifecycle events on merge request `id`, oldest first (`review.timeline`, anonymous:
    /// `review.publicTimeline`).
    pub(crate) async fn timeline(&self, id: &str, cursor: &str, limit: i64) -> Result<TimelinePage, OpError> {
        let body = serde_json::json!({ "cursor": cursor, "limit": limit });
        match self.bearer {
            Some(_) => self.call(&merge_request_path(id, "timeline")?, &body).await,
            None => {
                self.gateway
                    .call(&public_merge_request_path(id, "timeline")?, None, &body)
                    .await
            }
        }
    }

    pub(crate) async fn revision_comments(
        &self,
        repository: &str,
        revision: &str,
        cursor: &str,
        limit: i64,
    ) -> Result<RevisionCommentPage, OpError> {
        let path = format!(
            "review/repositories/{}/revisions/{}/comments/list",
            super::encode_segment(repository)?,
            super::encode_segment(revision)?,
        );
        self.call(&path, &serde_json::json!({ "cursor": cursor, "limit": limit }))
            .await
    }

    pub(crate) async fn comment_revision(
        &self,
        repository: &str,
        revision: &str,
        comment: &NewRevisionComment<'_>,
    ) -> Result<RevisionComment, OpError> {
        let path = format!(
            "review/repositories/{}/revisions/{}/comments",
            super::encode_segment(repository)?,
            super::encode_segment(revision)?,
        );
        let body = serde_json::json!({
            "body": comment.body,
            "file": comment.file,
            "line": comment.line,
            "side": comment.side,
            "thread_root": comment.thread_root,
        });
        self.call(&path, &body).await
    }
}
