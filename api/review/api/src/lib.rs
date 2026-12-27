//! `reviewapi` — the review module's PURE, transport-free contract: merge requests between
//! two branches of a Lore repository, their comments, reviews and viewed files. `#[rpc]`
//! generates the transport-free surface into the child `user_rpc` module; the
//! edge-dependent glue lives in the sibling `reviewrpc`.
//!
//! Every op but the `public_*` reads and `report_status` takes its caller `Identity` as the leading param and needs
//! `read` on the repository (authz kind `lorehub`). A merge request in a repository the caller cannot read
//! is [`opsapi::Status::NotFound`]; authz unreachable is [`opsapi::Status::Unavailable`].
//! `create` and `review` also need `write`, as [`User::delete_source_branches`] does; `close`, `reopen` and `resolve` need the author or
//! `write`; a reader without it gets [`opsapi::Status::Forbidden`]. `report_status` is authorised by the
//! token in its body.
//!
//! Ids are lowercase hex as in `lorehubapi`: a repository and a branch are [`LORE_ID_LEN`]
//! characters, a revision is its [`REVISION_LEN`]-character signature. Merge request and
//! comment ids are opaque. A string or list over its bound below is
//! [`opsapi::Status::Invalid`]; bounds are byte counts (`str::len()`). A NUL byte in a stored
//! string is Invalid.
//!
//! Scalars are `i64`, `String` and `bool`. The flags of the merge request types are an `i64`
//! that is `0` or `1`; [`Reviewer::current`], [`RepositoryRules`] and the merge gate of
//! [`MergeRequestView`] are `bool`.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;

mod cleanup;
mod drafts;
mod merging;
mod owners;
mod rules;
mod statuses;
mod timeline;
mod types;
mod updating;
pub use cleanup::*;
pub use drafts::*;
pub use merging::*;
pub use owners::*;
pub use rules::*;
pub use statuses::*;
pub use timeline::*;
pub use types::*;
pub use updating::*;

/// Length of a repository or branch id.
pub const LORE_ID_LEN: usize = 32;

/// Length of a revision signature.
pub const REVISION_LEN: usize = 64;

/// Byte cap on a merge request or comment id.
pub const MAX_ID_BYTES: usize = 64;

/// Byte cap on [`MergeRequest::title`]; an empty title is Invalid.
pub const MAX_TITLE_BYTES: usize = 200;

/// Byte cap on [`MergeRequest::description`].
pub const MAX_DESCRIPTION_BYTES: usize = 16_384;

/// Byte cap on a comment body and a review body; an empty comment body is Invalid.
pub const MAX_BODY_BYTES: usize = 8_192;

/// Byte cap on the `model` of [`User::comment`] and [`User::review`]: the model that wrote the
/// comment or verdict, empty when unnamed.
pub const MAX_MODEL_BYTES: usize = 64;

/// Byte cap on the `agent_type` of [`User::comment`] and [`User::review`]: the agent type that
/// wrote the comment or verdict, empty when unnamed.
pub const MAX_AGENT_TYPE_BYTES: usize = 256;

/// Byte cap on the reason of [`User::override_review`]; an empty reason is Invalid.
pub const MAX_OVERRIDE_REASON_BYTES: usize = 2_000;

/// Most labels on one merge request; a repeated label is Invalid.
pub const MAX_LABELS: usize = 16;

/// Byte cap on one label; an empty label is Invalid.
pub const MAX_LABEL_BYTES: usize = 64;

/// Most reviewers the author names in [`User::create`] and [`User::set_reviewers`]; a
/// repeated handle, one longer than `accountsapi::MAX_HANDLE_BYTES` or one holding a NUL is
/// Invalid. The cap is on that named list only: a user who adds themselves by
/// [`User::review`] is not counted, so a merge request may hold more reviewers than this.
pub const MAX_REVIEWERS: usize = 16;

/// Byte cap on a file path in a comment or a viewed mark.
pub const MAX_FILE_BYTES: usize = 1_024;

/// Most files one user marks viewed on one merge request; a new mark past it is
/// [`opsapi::Status::Conflict`]. Re-marking a file the user already marked replaces
/// that mark, so it is not Conflict at the cap.
pub const MAX_VIEWED_FILES: usize = 1_000;

/// Byte cap on the opaque paging cursor of [`User::list`] and [`User::get`]; a longer
/// one is Invalid before it is decoded.
pub const MAX_CURSOR_BYTES: usize = 256;

/// Byte cap on the [`User::viewed_files`] cursor, which is the base64url encoding,
/// without padding, of the last file of the previous page; a longer one is Invalid before
/// it is decoded. It is the padded length of a [`MAX_FILE_BYTES`] path, so the cursor for
/// any path a mark can hold fits.
pub const MAX_VIEWED_CURSOR_BYTES: usize = MAX_FILE_BYTES.div_ceil(3) * 4;

/// Upper bound on a page `limit`; a larger value is clamped to it, not rejected.
pub const MAX_PAGE_LIMIT: i64 = 100;

/// The page size when `limit == 0`; a negative `limit` is Invalid.
pub const DEFAULT_PAGE_LIMIT: i64 = 50;

/// Most repository ids one [`User::open_counts`] asks about; more is Invalid.
pub const MAX_COUNTED_REPOSITORIES: usize = 1_000;

/// Most revision signatures one [`User::by_merge_revisions`] asks about; more is Invalid.
pub const MAX_MERGE_REVISIONS: usize = 50;

/// Upper bound on a [`User::timeline`] `limit`; a larger value is clamped to it.
pub const MAX_TIMELINE_LIMIT: i64 = 100;

/// Upper bound on a [`User::revision_comments`] `limit`; a larger value is clamped to it.
pub const MAX_REVISION_COMMENTS_LIMIT: i64 = 100;

/// The most events one [`User::activity`] page carries; `limit == 0` uses [`DEFAULT_PAGE_LIMIT`].
pub const MAX_ACTIVITY_LIMIT: i64 = 50;

/// [`MergeRequest::state`] of a merge request open for review.
pub const STATE_OPEN: &str = "open";

/// [`MergeRequest::state`] after [`User::close`].
pub const STATE_CLOSED: &str = "closed";

/// [`MergeRequest::state`] once the target branch's head contains the source head.
pub const STATE_MERGED: &str = "merged";

/// The [`User::list`] `state` of the [`STATE_OPEN`] merge requests that are drafts; never a stored
/// [`MergeRequest::state`].
pub const STATE_DRAFT: &str = "draft";

/// [`Reviewer::state`] of a reviewer who has not reviewed yet.
pub const REVIEWER_REQUESTED: &str = "requested";

/// [`Reviewer::state`] after a [`VERDICT_APPROVE`] review.
pub const REVIEWER_APPROVED: &str = "approved";

/// [`Reviewer::state`] after a [`VERDICT_REQUEST_CHANGES`] review.
pub const REVIEWER_CHANGES_REQUESTED: &str = "changes_requested";

/// [`ReviewComment::side`] of a line comment on the old (target) side of the diff.
pub const SIDE_OLD: &str = "old";

/// [`ReviewComment::side`] of a line comment on the new (source) side of the diff.
pub const SIDE_NEW: &str = "new";

/// [`User::review`] verdict that approves.
pub const VERDICT_APPROVE: &str = "approve";

/// [`User::review`] verdict that requests changes.
pub const VERDICT_REQUEST_CHANGES: &str = "request_changes";

/// [`User::review`] without a verdict: sends drafts and a body, and changes no reviewer and no merge gate.
pub const VERDICT_COMMENT: &str = "comment";

/// The client-facing review capability. Reads carry their cursor in the REQUEST BODY, so
/// they are `POST`: the `#[http]` grammar has no query-parameter source. Reads are
/// `#[retry_safe]`; no write is, since a replayed `edit` or `report_status` could undo a newer one.
#[rpc(prefix = "review")]
#[async_trait]
#[allow(clippy::too_many_arguments)]
pub trait User: Send + Sync {
    /// The merge requests of `repository` in `state` ([`STATE_OPEN`] for the open ones that are not
    /// drafts, [`STATE_DRAFT`] for the open drafts, [`STATE_CLOSED`] or [`STATE_MERGED`]; empty for every
    /// state, anything else Invalid), newest first,
    /// keyset-paged by `cursor`. An empty `repository` lists every repository the caller may
    /// read; a set one the caller cannot read is NotFound. `author_id` keeps the merge requests
    /// that user opened, `reviewer_id` those naming that user as a reviewer in any state;
    /// each is a user id, empty for any, at most [`MAX_ID_BYTES`]. `with_review_state` (false when
    /// absent) also fills [`MergeRequestPage::review_states`], which costs the reviewer reads and
    /// authz checks [`User::get`] makes; without it the list asks authz only for `read`.
    #[http(verb = "POST", path = "/review/merge-requests/list", auth = "user", success = 200)]
    #[retry_safe]
    async fn list(
        &self,
        identity: Identity,
        repository: String,
        state: String,
        author_id: String,
        reviewer_id: String,
        cursor: String,
        limit: i64,
        with_review_state: bool,
    ) -> Result<MergeRequestPage, Error>;

    /// The number of [`STATE_OPEN`] merge requests, drafts included, in each of `repositories`, sorted by
    /// `repository`, each id once however often it is asked. More than
    /// [`MAX_COUNTED_REPOSITORIES`] ids, or an id that is not [`LORE_ID_LEN`] lowercase hex, is
    /// Invalid. A repository the caller cannot read is left out of the answer, never an error; a
    /// readable one with no open merge request answers `open: 0`.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/open-counts",
        auth = "user",
        success = 200
    )]
    #[retry_safe]
    async fn open_counts(&self, identity: Identity, repositories: Vec<String>) -> Result<Vec<RepositoryCount>, Error>;

    /// One merge request with its reviewers, approvals and a page of comments from
    /// `cursor`. The only read of comments and reviewer states.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/get",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    #[retry_safe]
    async fn get(
        &self,
        identity: Identity,
        merge_request_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<MergeRequestView, Error>;

    /// Opens a merge request of `source_branch` into `target_branch`, authored by the caller,
    /// with both heads read from lorehub (an unknown branch is NotFound, lorehub unreachable is
    /// Unavailable). An unregistered repository that passes the read check is NotFound once its
    /// merge requests are deleted, Unavailable before that, while it is registered again, or when
    /// it was unregistered after the read check.
    /// `source_branch == target_branch` is Invalid; a second open merge request
    /// for the same repository, source and target is [`opsapi::Status::Conflict`].
    /// The caller needs `write` (else Forbidden).
    /// `reviewers` are handles; an unknown handle, a user without `write` on the
    /// repository, or the caller's own, is Invalid. `draft`
    /// is `0` or `1`, anything else Invalid. Labels are set here and not editable later;
    /// [`User::edit`] changes the title and description.
    #[http(verb = "POST", path = "/review/merge-requests", auth = "user", success = 201)]
    async fn create(
        &self,
        identity: Identity,
        repository: String,
        source_branch: String,
        target_branch: String,
        title: String,
        description: String,
        draft: i64,
        labels: Vec<String>,
        reviewers: Vec<String>,
    ) -> Result<MergeRequest, Error>;

    /// AUTHOR ONLY (anyone else gets [`opsapi::Status::Forbidden`] when they can read the
    /// repository): marks a draft ready for review by clearing its draft flag. A merge
    /// request that is not a draft is Invalid. Only an open merge request is marked ready; a
    /// closed or merged one is [`opsapi::Status::Conflict`].
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/ready",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    async fn ready(&self, identity: Identity, merge_request_id: String) -> Result<MergeRequest, Error>;

    /// AUTHOR ONLY (anyone else gets [`opsapi::Status::Forbidden`] when they can read the
    /// repository): replaces the title and description, both checked as in [`User::create`].
    /// Only an open merge request is edited; a closed or merged one is
    /// [`opsapi::Status::Conflict`]. The same title and description as stored change nothing.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/edit",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    async fn edit(
        &self,
        identity: Identity,
        merge_request_id: String,
        title: String,
        description: String,
    ) -> Result<MergeRequest, Error>;

    /// AUTHOR ONLY (anyone else, or an author without `write` on the repository, gets
    /// [`opsapi::Status::Forbidden`] when they can read the repository; the wire method is
    /// `review.setReviewers`): replaces the whole reviewer
    /// list by handle and answers the new list. A reviewer who stays keeps their state,
    /// including one who added themselves by [`User::review`]; a reviewer left out loses
    /// their state and approval, so `[]` removes every reviewer. A list naming the same
    /// reviewers as before is Ok, changes nothing and emits no `review.updated`. An unknown
    /// handle, a user without `write` on the repository, the author's own, or a list naming
    /// one handle twice is Invalid. Only an open
    /// merge request takes reviewers; a closed or merged one is [`opsapi::Status::Conflict`].
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/reviewers",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    async fn set_reviewers(
        &self,
        identity: Identity,
        merge_request_id: String,
        reviewers: Vec<String>,
    ) -> Result<Vec<Reviewer>, Error>;

    /// AUTHOR ONLY, holding `write`, as [`User::set_reviewers`]: adds the owners of the code owner rules the merge
    /// request waits for as reviewers and answers who was asked and who was not. Nobody is removed, and nobody who
    /// is a reviewer is asked again. While there is room under [`MAX_REVIEWERS`], one owner of each rule goes first.
    /// Nothing changes, and no `review.updated` is emitted, when nobody is added. A merge request that is not open,
    /// one whose changed files are not known, or one that moved during the call is [`opsapi::Status::Conflict`].
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/ask-owners",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    async fn ask_owners(&self, identity: Identity, merge_request_id: String) -> Result<OwnersAsked, Error>;

    /// Merges the open merge request into its target branch as the caller, who holds `write` and is no agent
    /// (both [`opsapi::Status::Forbidden`] otherwise; Unavailable while either cannot be read). `token` is the
    /// caller's token of the repository, used for this call only and neither stored nor logged. `head` is the
    /// source head the caller saw: another one is [`opsapi::Status::Conflict`], as are a merge request that is not
    /// open, one the merge gate of [`MergeRequestView`] holds back and one with a merge under way. `kind` is
    /// [`MERGE_KIND_MERGE`] or [`MERGE_KIND_SQUASH`], which differ in the revision alone; anything else is Invalid, as is
    /// a squash the server cannot build. Answers within 8 seconds; a merge still under way then answers
    /// [`MERGE_PENDING`] and goes on without the caller.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/merge",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    async fn merge_now(
        &self,
        identity: Identity,
        merge_request_id: String,
        head: String,
        kind: String,
        token: String,
    ) -> Result<MergeAnswer, Error>;

    /// Merges what the target branch has now into the source branch of the open merge request, a draft too, as the
    /// caller, with the rights and the `token` of [`User::merge_now`]. The merge gate does not matter. `head` is the
    /// source head the caller saw: when the branch is at another one nothing is written. A merge request that is not
    /// open, whose source branch was deleted or that has a merge under way is [`opsapi::Status::Conflict`]. Approvals
    /// and checks lapse as after any push. Answers within 8 seconds.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/update",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    async fn update_branch(
        &self,
        identity: Identity,
        merge_request_id: String,
        head: String,
        token: String,
    ) -> Result<UpdateAnswer, Error>;

    /// Adds a comment. `file`, `line` and `revision` are optional (empty, `0`, empty); a
    /// `line` needs a `file` and a negative `line` is Invalid. A `line` above `0` needs `side`
    /// [`SIDE_OLD`] or [`SIDE_NEW`]; `line` `0` needs an empty `side`; anything else is Invalid. `thread_root` names a
    /// top-level comment of THIS merge request to reply to (another merge request's, or a
    /// reply, is Invalid); empty starts a thread, which only an open merge request takes: on a closed or merged one it is
    /// [`opsapi::Status::Conflict`]. A reply is taken in every state. `@Name#1234` handles in
    /// `body` are resolved for `review.commented`; accounts or authz unreachable while
    /// resolving them is Unavailable.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/comments",
        auth = "user",
        success = 201,
        path_args(merge_request_id = "id")
    )]
    async fn comment(
        &self,
        identity: Identity,
        merge_request_id: String,
        body: String,
        file: String,
        line: i64,
        side: String,
        revision: String,
        thread_root: String,
        model: String,
        agent_type: String,
    ) -> Result<ReviewComment, Error>;

    /// Saves a comment only the caller sees, or with a `draft_id` replaces the body of that draft of theirs; an
    /// edit ignores the other fields. A new draft's fields are checked as in [`User::comment`]. Nothing is
    /// emitted and nobody is notified. Only an open merge request takes a draft or an edit, a reply included; on
    /// a closed or merged one it is [`opsapi::Status::Conflict`], as is a new draft past
    /// [`MAX_DRAFT_COMMENTS`]. A `draft_id` that is not one of the caller's on this merge request is
    /// [`opsapi::Status::NotFound`], whoever asks.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/drafts",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    async fn save_draft(
        &self,
        identity: Identity,
        merge_request_id: String,
        draft_id: String,
        body: String,
        file: String,
        line: i64,
        side: String,
        revision: String,
        thread_root: String,
    ) -> Result<DraftComment, Error>;

    /// Deletes a draft of the caller's, in every state of the merge request; one that is not theirs on this
    /// merge request, or is gone, is [`opsapi::Status::NotFound`].
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/drafts/delete",
        auth = "user",
        success = 204,
        path_args(merge_request_id = "id")
    )]
    async fn delete_draft(&self, identity: Identity, merge_request_id: String, draft_id: String) -> Result<(), Error>;

    /// The caller's own drafts on one merge request, oldest first, in every state; at most
    /// [`MAX_DRAFT_COMMENTS`], so there are no pages.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/drafts/list",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    #[retry_safe]
    async fn drafts(&self, identity: Identity, merge_request_id: String) -> Result<Vec<DraftComment>, Error>;

    /// Marks the thread started by `comment_id` resolved; resolving a resolved thread is Ok.
    /// A reply, or a comment of another merge request, is Invalid. The thread's author, the merge
    /// request's author or a `write` holder may resolve; anyone else is Forbidden. A thread is
    /// resolved in every state of the merge request.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/resolve",
        auth = "user",
        success = 204,
        path_args(merge_request_id = "id")
    )]
    async fn resolve(&self, identity: Identity, merge_request_id: String, comment_id: String) -> Result<(), Error>;

    /// Records the caller's verdict ([`VERDICT_APPROVE`] or [`VERDICT_REQUEST_CHANGES`]; anything else but
    /// [`VERDICT_COMMENT`], below, is Invalid), adding the caller as a reviewer when it is not one; the
    /// author reviewing their own merge request is Invalid; a caller without `write` is Forbidden. A non-empty `body` is stored as
    /// a top-level comment in the same transaction; it rides `review.reviewed`, never a `review.commented`. Only an open
    /// merge request is reviewed; a closed or merged one is [`opsapi::Status::Conflict`].
    /// Mentions in `body` resolve as in [`User::comment`]. The verdict records the source head
    /// and the time, and adds one to the reviewer's `rounds`. A non-empty `head` is the source
    /// head the reviewer saw; when the merge request moved on since, the review is
    /// [`opsapi::Status::Conflict`] and records nothing. An empty `head` (absent from an HTTP
    /// body) reviews whatever the head is.
    ///
    /// `draft_ids` (empty when absent from an HTTP body) names the caller's drafts to send with the review. They
    /// become comments in the order they were written, each with its own place and revision and this call's `model`
    /// and `agent_type`, and stop being drafts, all in the review's transaction; drafts not named stay. One that is
    /// not the caller's on this merge request, is gone or is edited meanwhile makes the review
    /// [`opsapi::Status::Conflict`]; one given twice, or more than [`MAX_DRAFT_COMMENTS`], is Invalid. A refused
    /// review sends nothing and keeps the drafts.
    ///
    /// [`VERDICT_COMMENT`] sends a body, drafts or both (neither is Invalid) and needs only `read`; the merge
    /// request's author may send it too. It leaves the reviewers, their rounds, the timeline and the gate alone and
    /// answers the caller's stored reviewer row, or for a caller without one a [`Reviewer`] with their id and handle,
    /// an empty `state` and 0 `rounds`.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/review",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    async fn review(
        &self,
        identity: Identity,
        merge_request_id: String,
        verdict: String,
        body: String,
        head: String,
        model: String,
        agent_type: String,
        draft_ids: Vec<String>,
    ) -> Result<Reviewer, Error>;

    /// `viewed` `1` marks `file` viewed by the caller at `revision` (replacing an earlier
    /// mark), `0` removes the mark (removing an absent mark is Ok); anything else is
    /// Invalid. An empty `file` is Invalid. `revision` is exactly [`REVISION_LEN`] characters on a mark and an unmark
    /// alike; any other length, empty included, is Invalid. Only an open merge request takes
    /// marks; a closed or merged one is [`opsapi::Status::Conflict`].
    /// [`User::viewed_files`] reads the marks back.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/viewed",
        auth = "user",
        success = 204,
        path_args(merge_request_id = "id")
    )]
    async fn viewed(
        &self,
        identity: Identity,
        merge_request_id: String,
        file: String,
        revision: String,
        viewed: i64,
    ) -> Result<(), Error>;

    /// The caller's own viewed marks on one merge request (never another user's), ordered
    /// by `file` ascending in byte order and keyset-paged by `cursor`; readable in every
    /// state. `cursor` is opaque: the base64url encoding, without padding, of the last
    /// file of the previous page; empty starts at the first file. `limit == 0` means
    /// [`DEFAULT_PAGE_LIMIT`] and a `limit` above [`MAX_PAGE_LIMIT`] is clamped to it. A
    /// negative `limit`, or a cursor that is malformed or longer than
    /// [`MAX_VIEWED_CURSOR_BYTES`], is Invalid. A merge request in a repository the caller cannot
    /// read is [`opsapi::Status::NotFound`]. The wire method is `review.viewedFiles`.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/viewed/list",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    #[retry_safe]
    async fn viewed_files(
        &self,
        identity: Identity,
        merge_request_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<ViewedFilePage, Error>;

    /// Closes an open merge request; the author or a `write` holder may, anyone else is Forbidden. A closed or merged one is
    /// [`opsapi::Status::Conflict`], as is one a merge is running for.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/close",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    async fn close(&self, identity: Identity, merge_request_id: String) -> Result<MergeRequest, Error>;

    /// Reopens a closed merge request; the author or a `write` holder may, anyone else is Forbidden. An open or merged one, or a
    /// second open merge request for the same source and target, is
    /// [`opsapi::Status::Conflict`], and so is one whose source branch was deleted. lorehub unreachable is
    /// Unavailable.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/reopen",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    async fn reopen(&self, identity: Identity, merge_request_id: String) -> Result<MergeRequest, Error>;

    /// The merge rules of `repository` (exactly [`LORE_ID_LEN`] lowercase hex, else Invalid);
    /// [`RepositoryRules::default`] when none are stored. A repository the caller cannot read is
    /// [`opsapi::Status::NotFound`]. Every reader sees the code owners and their handles;
    /// [`RuleOwner::may_review`] only a caller who may change the rules, with [`RuleOwner::right_unread`] for an
    /// owner whose right cannot be read.
    #[http(
        verb = "POST",
        path = "/review/repositories/{id}/rules/get",
        auth = "user",
        success = 200,
        path_args(repository = "id")
    )]
    #[retry_safe]
    async fn rules(&self, identity: Identity, repository: String) -> Result<RepositoryRules, Error>;

    /// Replaces the merge rules of `repository` and answers them with the new revision; the wire
    /// method is `review.setRules`. Needs lorehub `admin` or `owner`, globally or on the
    /// repository: a reader without either is [`opsapi::Status::Forbidden`], a caller without
    /// `read` NotFound. `revision` is the one [`User::rules`] answered (`0` for none stored);
    /// when the stored rules moved past it the call is [`opsapi::Status::Conflict`] and writes
    /// nothing. `rules.revision`, `rules.required_checks`, `rules.branch_cleanup`, `rules.branch_approvals` and `rules.path_owners` are ignored; the answer carries the stored ones. A `round_limit` outside `1..=`[`MAX_ROUND_LIMIT`],
    /// an `approvals_required` outside `0..=`[`MAX_APPROVALS_REQUIRED`] or a negative `revision` is
    /// Invalid. An unregistered repository is NotFound as soon as its tombstone is planted.
    #[http(
        verb = "POST",
        path = "/review/repositories/{id}/rules",
        auth = "user",
        success = 200,
        path_args(repository = "id")
    )]
    async fn set_rules(
        &self,
        identity: Identity,
        repository: String,
        rules: RepositoryRules,
        revision: i64,
    ) -> Result<RepositoryRules, Error>;

    /// The author records "merge despite changes requested" at `head` with `reason`; while
    /// `head` stays the source head the merge gate of [`User::get`] passes the review, a later
    /// push voids it. It never lifts a required check. The reason is posted as a top-level comment ("merged despite changes
    /// requested: <reason>") with its `review.commented` event, in the same transaction, which
    /// answers that comment. A repeat at the same head replaces the reason and posts another
    /// comment. Anyone but the author, an author without `write` on the repository, or a
    /// repository whose [`RepositoryRules::override_allowed`] is off, is
    /// [`opsapi::Status::Forbidden`]; a draft is Invalid; a closed or merged merge
    /// request, or a `head` that is no longer the source head, is [`opsapi::Status::Conflict`].
    /// `head` is exactly [`REVISION_LEN`] lowercase hex and `reason` 1 to
    /// [`MAX_OVERRIDE_REASON_BYTES`] bytes, else Invalid. The wire method is `review.overrideReview`.
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{id}/override",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    async fn override_review(
        &self,
        identity: Identity,
        merge_request_id: String,
        head: String,
        reason: String,
    ) -> Result<ReviewComment, Error>;

    /// Looks up merged merge requests in `repository` whose `merge_revision` is in `revisions`.
    /// More than [`MAX_MERGE_REVISIONS`] revisions or a malformed revision is Invalid; a repository
    /// the caller cannot read is [`opsapi::Status::NotFound`].
    #[http(
        verb = "POST",
        path = "/review/repositories/{repository}/merge-revisions",
        auth = "user",
        success = 200,
        path_args(repository = "repository")
    )]
    #[retry_safe]
    async fn by_merge_revisions(
        &self,
        identity: Identity,
        repository: String,
        revisions: Vec<String>,
    ) -> Result<Vec<MergeRevisionRef>, Error>;

    /// One page of lifecycle events on `merge_request_id`, oldest first and keyset-paged by
    /// `cursor`. `limit == 0` uses [`DEFAULT_PAGE_LIMIT`] and values over [`MAX_TIMELINE_LIMIT`]
    /// are clamped. A merge request in a repository the caller cannot read is
    /// [`opsapi::Status::NotFound`].
    #[http(
        verb = "POST",
        path = "/review/merge-requests/{merge_request_id}/timeline",
        auth = "user",
        success = 200,
        path_args(merge_request_id = "merge_request_id")
    )]
    #[retry_safe]
    async fn timeline(
        &self,
        identity: Identity,
        merge_request_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<TimelinePage, Error>;

    /// One page of lifecycle events (opened, ready, reviewed, merged, closed, reopened,
    /// overridden) of merge requests in the repositories the caller may read, newest first and
    /// keyset-paged by `cursor`. A repository being purged is left out. `limit == 0` uses
    /// [`DEFAULT_PAGE_LIMIT`], [`MAX_ACTIVITY_LIMIT`] clamps a larger one; a negative one is Invalid. Each
    /// actor is labelled through accounts once per page; a failed lookup leaves the actor
    /// [`ACTOR_UNKNOWN`] and never fails the page.
    #[http(verb = "POST", path = "/review/activity", auth = "user", success = 200)]
    #[retry_safe]
    async fn activity(&self, identity: Identity, cursor: String, limit: i64) -> Result<ReviewActivityPage, Error>;

    /// [`User::list`] of one `repository` for anyone who may read it without signing in: lorehub's
    /// anonymous client must hold `read` there (`lorehubapi::Revisions::public_read`), else NotFound,
    /// as for an unknown repository. An empty `repository` is Invalid. Needs no identity, only the
    /// gateway's API key. Every user id in the answer is empty; handles stay.
    #[http(
        verb = "POST",
        path = "/review/public/merge-requests/list",
        auth = "none",
        success = 200
    )]
    #[retry_safe]
    async fn public_list(
        &self,
        repository: String,
        state: String,
        cursor: String,
        limit: i64,
    ) -> Result<MergeRequestPage, Error>;

    /// [`User::get`] for anyone who may read the merge request's repository without signing in, as
    /// in [`User::public_list`]; else NotFound, as for an unknown merge request. Every user id in the
    /// answer is empty (`author_id`, each reviewer's `user_id`, each comment's `author_id`,
    /// `override_by`); handles, bodies, verdicts and the merge gate stay, but for the code owners: only whether they
    /// are awaited, never a rule or an owner. The statuses are those of
    /// [`User::public_revision_statuses`].
    #[http(
        verb = "POST",
        path = "/review/public/merge-requests/{id}/get",
        auth = "none",
        success = 200,
        path_args(merge_request_id = "id")
    )]
    #[retry_safe]
    async fn public_get(&self, merge_request_id: String, cursor: String, limit: i64)
        -> Result<MergeRequestView, Error>;

    /// [`User::timeline`] for anyone who may read the merge request's repository without signing in,
    /// as in [`User::public_get`]. Each event's `actor_id` is empty, and a [`TIMELINE_REVIEWERS`]
    /// `detail` names a removed reviewer whose handle was cleared "unknown user", never by user id.
    #[http(
        verb = "POST",
        path = "/review/public/merge-requests/{merge_request_id}/timeline",
        auth = "none",
        success = 200,
        path_args(merge_request_id = "merge_request_id")
    )]
    #[retry_safe]
    async fn public_timeline(
        &self,
        merge_request_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<TimelinePage, Error>;

    /// One page of comments on `revision` in `repository`, oldest first and keyset-paged by
    /// `cursor`. `limit == 0` uses [`DEFAULT_PAGE_LIMIT`] and values over
    /// [`MAX_REVISION_COMMENTS_LIMIT`] are clamped. A repository the caller cannot read is
    /// [`opsapi::Status::NotFound`].
    #[http(
        verb = "POST",
        path = "/review/repositories/{repository}/revisions/{revision}/comments/list",
        auth = "user",
        success = 200,
        path_args(repository = "repository", revision = "revision")
    )]
    #[retry_safe]
    async fn revision_comments(
        &self,
        identity: Identity,
        repository: String,
        revision: String,
        cursor: String,
        limit: i64,
    ) -> Result<RevisionCommentPage, Error>;

    /// Adds a comment on `revision` in `repository`. `file`, `line`, `side`, and `thread_root`
    /// follow the validation rules of [`User::comment`]. A repository the caller cannot read is
    /// [`opsapi::Status::NotFound`].
    #[http(
        verb = "POST",
        path = "/review/repositories/{repository}/revisions/{revision}/comments",
        auth = "user",
        success = 201,
        path_args(repository = "repository", revision = "revision")
    )]
    async fn comment_revision(
        &self,
        identity: Identity,
        repository: String,
        revision: String,
        body: String,
        file: String,
        line: i64,
        side: String,
        thread_root: String,
    ) -> Result<RevisionComment, Error>;

    /// Replaces the required checks of `repository` and answers them with the new revision; an empty list
    /// requires none. Every merge request needs each of `contexts` to be [`STATUS_SUCCESS`] at its source
    /// head. Needs lorehub `admin` or `owner` as [`User::set_rules`] does. `revision` is the
    /// [`RequiredChecks::revision`] of the list the caller saw (`0` for none stored); when the stored list
    /// moved past it the call is [`opsapi::Status::Conflict`] and writes nothing. More than
    /// [`MAX_REQUIRED_CHECKS`] contexts, one named twice, one [`User::report_status`] would refuse or a
    /// negative `revision` is Invalid.
    #[http(
        verb = "POST",
        path = "/review/repositories/{id}/required-checks",
        auth = "user",
        success = 200,
        path_args(repository = "id")
    )]
    async fn set_required_checks(
        &self,
        identity: Identity,
        repository: String,
        contexts: Vec<String>,
        revision: i64,
    ) -> Result<RequiredChecks, Error>;

    /// Reports the state of the build `context` on `revision`; the last report of a context on a revision
    /// replaces the one before. No signed-in user: `token` is a personal access token limited to
    /// `repository` with the right to report (`accountsapi::ReportTokens`), whose owner holds `write` there
    /// now. Any other token, and any repository it cannot report to, is [`opsapi::Status::Unauthorized`]
    /// with one text for every reason; accounts or authz unreachable, or a repository being removed, is
    /// Unavailable. The token is never stored, logged or answered.
    ///
    /// `revision` is not looked up in Lore: a status counts only for a merge request of this repository
    /// whose source head it is. `context` is 1 to [`MAX_STATUS_CONTEXT_BYTES`] printable bytes without a
    /// leading or trailing space, `state` one of the four `STATUS_` states, `description` at most
    /// [`MAX_STATUS_DESCRIPTION_BYTES`] bytes without a control, invisible or text-direction
    /// character, `url` empty or at most [`MAX_STATUS_URL_BYTES`] bytes of `http` or `https` with a host and no
    /// user info; else Invalid. A new context past [`MAX_REVISION_STATUSES`] on the revision, or past
    /// [`MAX_REPOSITORY_STATUSES`] when every stored status is on the source head of an open merge request, is
    /// [`opsapi::Status::Conflict`].
    #[http(
        verb = "POST",
        path = "/review/repositories/{repository}/revisions/{revision}/statuses",
        auth = "none",
        success = 204,
        path_args(repository = "repository", revision = "revision")
    )]
    async fn report_status(
        &self,
        token: String,
        repository: String,
        revision: String,
        context: String,
        state: String,
        description: String,
        url: String,
    ) -> Result<(), Error>;

    /// Every status of `revision` in `repository`, in byte order of the context; empty when none was
    /// reported. A repository the caller cannot read is [`opsapi::Status::NotFound`].
    #[http(
        verb = "POST",
        path = "/review/repositories/{repository}/revisions/{revision}/statuses/list",
        auth = "user",
        success = 200,
        path_args(repository = "repository", revision = "revision")
    )]
    #[retry_safe]
    async fn revision_statuses(
        &self,
        identity: Identity,
        repository: String,
        revision: String,
    ) -> Result<Vec<RevisionStatus>, Error>;

    /// [`User::revision_statuses`] for anyone who may read `repository` without signing in, as in
    /// [`User::public_list`]. Only the context, the state and the time are filled: a description or an
    /// address can name an internal machine, and the reporter is a member.
    #[http(
        verb = "POST",
        path = "/review/public/repositories/{repository}/revisions/{revision}/statuses/list",
        auth = "none",
        success = 200,
        path_args(repository = "repository", revision = "revision")
    )]
    #[retry_safe]
    async fn public_revision_statuses(
        &self,
        repository: String,
        revision: String,
    ) -> Result<Vec<RevisionStatus>, Error>;

    /// Deletes the source branch of each of `merge_request_ids` and answers one result per id, in order; no
    /// failure of one touches another. More than [`MAX_BRANCH_DELETIONS`] ids, an id over [`MAX_ID_BYTES`] or
    /// one named twice is Invalid; authz unreachable is Unavailable and deleted nothing.
    ///
    /// A branch is deleted when its merge request is merged, the caller holds `write` on the repository, no
    /// open or draft merge request has the branch as its source or target, and Lore still has it at the merged
    /// source head, unlocked, unprotected and not the default. Nothing else changes, and no revision is
    /// deleted: `lore branch create --id` brings the branch back. The timeline names who did it
    /// ([`TIMELINE_BRANCH_DELETED`]). A push or a new merge request in that very moment can still lose the race.
    /// The call answers within about 8 seconds of its first deletion: what is still waiting then is
    /// [`DELETION_UNKNOWN`] or [`DELETION_NOT_SENT`].
    #[http(verb = "POST", path = "/review/source-branches/delete", auth = "user", success = 200)]
    async fn delete_source_branches(
        &self,
        identity: Identity,
        merge_request_ids: Vec<String>,
    ) -> Result<Vec<SourceBranchDeletion>, Error>;

    /// Turns the rule [`BranchCleanup`] of `repository` on or off and answers it with the new revision;
    /// [`User::rules`] reads it. Needs lorehub `admin` or `owner` as [`User::set_rules`] does. `revision` is the
    /// [`BranchCleanup::revision`] the caller saw (`0` for never set, negative is Invalid); when the stored rule
    /// moved past it the call is [`opsapi::Status::Conflict`] and writes nothing. Only a merge found while the
    /// rule is on queues a deletion, and turning it off drops the ones not done yet.
    #[http(
        verb = "POST",
        path = "/review/repositories/{id}/branch-cleanup",
        auth = "user",
        success = 200,
        path_args(repository = "id")
    )]
    async fn set_branch_cleanup(
        &self,
        identity: Identity,
        repository: String,
        enabled: bool,
        revision: i64,
    ) -> Result<BranchCleanup, Error>;

    /// Replaces the approvals per target branch of `repository` and answers them with the new revision; an empty
    /// list leaves [`RepositoryRules::approvals_required`] for every branch. Needs lorehub `admin` or `owner` as
    /// [`User::set_rules`] does. `revision` is the [`BranchApprovals::revision`] the caller saw (`0` for none
    /// stored); when the stored list moved past it the call is [`opsapi::Status::Conflict`] and writes nothing.
    /// More than [`MAX_BRANCH_APPROVALS`] branches, one named twice, a `branch` that is no id, `approvals`
    /// outside `0..=`[`MAX_APPROVALS_REQUIRED`] or a negative `revision` is Invalid.
    ///
    /// A branch the stored list does not have must exist, else Invalid; one it has may stay after the branch was
    /// deleted. When lorehub cannot say whether an added branch exists the call is
    /// [`opsapi::Status::Unavailable`] and writes nothing.
    #[http(
        verb = "POST",
        path = "/review/repositories/{id}/branch-approvals",
        auth = "user",
        success = 200,
        path_args(repository = "id")
    )]
    async fn set_branch_approvals(
        &self,
        identity: Identity,
        repository: String,
        branches: Vec<BranchApproval>,
        revision: i64,
    ) -> Result<BranchApprovals, Error>;

    /// Replaces the code owners of `repository` and answers them with the new revision; an empty list leaves no
    /// path with an owner. Needs lorehub `admin` or `owner` as [`User::set_rules`] does. `revision` is the
    /// [`PathOwners::revision`] the caller saw (`0` for none stored); when the stored list moved past it the call
    /// is [`opsapi::Status::Conflict`] and writes nothing.
    ///
    /// Invalid: more than [`MAX_OWNER_RULES`] rules, [`MAX_RULE_OWNERS`] owners of a rule or
    /// [`MAX_DIFFERENT_OWNERS`] different owners, a negative `revision`, a refused pattern, one that repeats
    /// another but for case, an owner named twice in a rule, a handle that names no user, and an added owner who
    /// may not review the repository (lorehub `write` or `review`). An error about one rule begins with
    /// `rule <n>: `, `n` counted from 1.
    ///
    /// A handle the stored list has names the user stored with it, who stays without being asked for the right
    /// again. A rule without owners is Invalid unless the stored list has the same pattern without owners. When the
    /// added owners cannot be looked up the call is [`opsapi::Status::Unavailable`] and writes nothing.
    #[http(
        verb = "POST",
        path = "/review/repositories/{id}/path-owners",
        auth = "user",
        success = 200,
        path_args(repository = "id")
    )]
    async fn set_path_owners(
        &self,
        identity: Identity,
        repository: String,
        rules: Vec<SetOwnerRule>,
        revision: i64,
    ) -> Result<PathOwners, Error>;

    /// The latest merged merge request from each of `branches` of `repository`, in the order asked; a branch
    /// without one is left out. More than [`MAX_MERGED_SOURCES`] ids or a malformed one is Invalid; a
    /// repository the caller cannot read is [`opsapi::Status::NotFound`].
    #[http(
        verb = "POST",
        path = "/review/repositories/{repository}/merged-sources",
        auth = "user",
        success = 200,
        path_args(repository = "repository")
    )]
    #[retry_safe]
    async fn merged_by_source(
        &self,
        identity: Identity,
        repository: String,
        branches: Vec<String>,
    ) -> Result<Vec<MergedSource>, Error>;

    /// [`User::merged_by_source`] for anyone who may read `repository` without signing in, as in
    /// [`User::public_list`].
    #[http(
        verb = "POST",
        path = "/review/public/repositories/{repository}/merged-sources",
        auth = "none",
        success = 200,
        path_args(repository = "repository")
    )]
    #[retry_safe]
    async fn public_merged_by_source(
        &self,
        repository: String,
        branches: Vec<String>,
    ) -> Result<Vec<MergedSource>, Error>;
}

#[cfg(test)]
mod tests;
