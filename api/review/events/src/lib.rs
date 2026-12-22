//! `reviewevents` — the published event vocabulary of the "review" domain. Anyone who reacts
//! to a merge request changing imports this; nobody imports the review implementation.
//!
//! Each topic is emitted INSIDE the transaction that writes the change, so the event is
//! durable iff the change is. `merge_request_id` is in every payload and is a consumer's key;
//! ordering is per subscription, so never infer order across topics. `number` is the merge
//! request's short number, one sequence for every repository (`reviewapi::MergeRequest::number`), `0` on an event
//! written before it existed.
//!
//! **Payloads carry the actor's HANDLE and the merge request's title and author**, as
//! `friendsevents` does: a consumer runs inside its delivery transaction and must not call
//! `accounts` or `review` from there. A handle is a snapshot taken at emit time and is empty
//! when the account was already deleted.
//!
//! **Recipients are named here**: `reviewer_ids` and `mentioned_ids` held `read` on the repository when
//! review named them, so `notifications` turns a payload into inbox rows without calling `review`.
//!
//! Evolve additively (constraint #6): a new field needs `#[serde(default)]` or must be
//! `Option`, since a retained event has no key for it; anything else is a new version.

use std::sync::LazyLock;

use bus::{define, EventType, HistoryPolicy};
use serde::{Deserialize, Serialize};

/// A merge request was created. The author is the actor. `draft` is `1` for a draft, else
/// `0`; `reviewer_ids` are the requested reviewers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    pub merge_request_id: String,
    pub repository: String,
    #[serde(default)]
    pub number: i64,
    pub source_branch: String,
    pub target_branch: String,
    pub title: String,
    /// The merge request's description at emit time, empty on an event written before it existed.
    #[serde(default)]
    pub description: String,
    pub author_id: String,
    pub author_handle: String,
    pub draft: i64,
    pub reviewer_ids: Vec<String>,
}

/// What an [`Updated`] changed, on the wire as `"ready"`, `"reviewers"` or `"edited"`. A new
/// variant is a new event version: a consumer of this one refuses a value it does not know.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    /// The author marked a draft ready (`reviewapi::User::ready`).
    Ready,
    /// The author set the reviewers (`reviewapi::User::set_reviewers`).
    Reviewers,
    /// The author edited the title or description (`reviewapi::User::edit`).
    Edited,
}

/// The author marked a draft ready, set the reviewers or edited the title or description;
/// `change` says which. `title` is the one after the change. `reviewer_ids` is the whole
/// current set, `added_reviewer_ids` the users in it who were not reviewers before (always
/// empty on [`Change::Ready`] and [`Change::Edited`]). A `set_reviewers` naming the same reviewers as
/// before, or an `edit` with the stored title and description, changes nothing and emits no
/// `Updated`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Updated {
    pub merge_request_id: String,
    pub change: Change,
    pub repository: String,
    #[serde(default)]
    pub number: i64,
    pub title: String,
    /// The description after the change, empty on an event written before it existed.
    #[serde(default)]
    pub description: String,
    pub author_id: String,
    pub actor_id: String,
    pub actor_handle: String,
    pub draft: i64,
    pub reviewer_ids: Vec<String>,
    pub added_reviewer_ids: Vec<String>,
}

/// A comment was added. `thread_root` is empty for a top-level comment; `file` is empty and
/// `line` is `0` when the comment names none; `side` is `reviewapi`'s `SIDE_OLD` or `SIDE_NEW` on
/// a line comment, empty otherwise (and on an event written before it existed); `revision` is the
/// signature the comment was written against, empty for none. A review's body is not a comment event: it rides
/// [`Reviewed`]. `draft` and `reviewer_ids` are the merge request's at the comment's commit;
/// `mentioned_ids` are the users the body mentions by handle who may read the repository,
/// never the actor. `review_id` is that of the [`Reviewed`] the comment was sent with, in the same
/// transaction; it is empty for a comment sent alone (and on an event written before it existed).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commented {
    pub merge_request_id: String,
    pub repository: String,
    #[serde(default)]
    pub number: i64,
    pub title: String,
    pub author_id: String,
    pub comment_id: String,
    pub thread_root: String,
    pub actor_id: String,
    pub actor_handle: String,
    pub body: String,
    pub file: String,
    pub line: i64,
    pub revision: String,
    #[serde(default)]
    pub draft: i64,
    #[serde(default)]
    pub reviewer_ids: Vec<String>,
    #[serde(default)]
    pub mentioned_ids: Vec<String>,
    #[serde(default)]
    pub side: String,
    #[serde(default)]
    pub review_id: String,
}

/// A review was sent: a reviewer's verdict, `reviewapi::VERDICT_APPROVE` or
/// `reviewapi::VERDICT_REQUEST_CHANGES`, or `reviewapi::VERDICT_COMMENT`, which any reader gives, the author too.
/// `body` is the review's body and `comment_id` the comment storing it, both empty when it
/// had none; the body is no `review.commented`. Each draft sent with the review is one, before this event in
/// the same transaction: `comment_count` of them, carrying this `review_id`.
/// `mentioned_ids` are as in [`Commented`], taken from `body` and every comment sent with it.
/// `reviewer_ids` are the merge request's reviewers, the actor among them when they are one, filled only when
/// comments were sent with the review or it is `VERDICT_COMMENT`, and never while the merge request is a draft.
/// `review_id`, `comment_count` and `reviewer_ids` are empty on an event written before they existed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reviewed {
    pub merge_request_id: String,
    pub repository: String,
    #[serde(default)]
    pub number: i64,
    pub title: String,
    pub author_id: String,
    pub actor_id: String,
    pub actor_handle: String,
    pub verdict: String,
    pub body: String,
    pub comment_id: String,
    #[serde(default)]
    pub mentioned_ids: Vec<String>,
    #[serde(default)]
    pub review_id: String,
    #[serde(default)]
    pub comment_count: i64,
    #[serde(default)]
    pub reviewer_ids: Vec<String>,
}

/// A user closed an open merge request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Closed {
    pub merge_request_id: String,
    pub repository: String,
    #[serde(default)]
    pub number: i64,
    pub title: String,
    pub author_id: String,
    pub actor_id: String,
    pub actor_handle: String,
}

/// A user reopened a closed merge request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reopened {
    pub merge_request_id: String,
    pub repository: String,
    #[serde(default)]
    pub number: i64,
    pub title: String,
    pub author_id: String,
    pub actor_id: String,
    pub actor_handle: String,
}

/// The target branch's head `target_head` contains the merge request's `source_head`. No
/// user acted, so there is no actor; `merged_by_id` is the user whose push of the target
/// branch the merge was found in and `merged_by_handle` their handle snapshot, `None` and empty
/// when the merge was found otherwise, the push named no pusher or the event predates them (the
/// handle is also empty when the directory lookup failed).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Merged {
    pub merge_request_id: String,
    pub repository: String,
    #[serde(default)]
    pub number: i64,
    pub title: String,
    /// The merge request's description, empty on an event written before it existed.
    #[serde(default)]
    pub description: String,
    pub author_id: String,
    /// The branch merged from, empty on an event written before it existed.
    #[serde(default)]
    pub source_branch: String,
    pub target_branch: String,
    pub source_head: String,
    pub target_head: String,
    #[serde(default)]
    pub merged_by_id: Option<String>,
    #[serde(default)]
    pub merged_by_handle: String,
    /// Whether `target_branch` was the repository's default branch when the merge was found; false
    /// when that read failed or named no default branch, and on an event written before it existed.
    /// A merge closes tracker items only into the default branch.
    #[serde(default)]
    pub into_default_branch: bool,
    /// The commit on `target_branch` that merged `source_head`, empty on an event written before
    /// it existed.
    #[serde(default)]
    pub merge_revision: String,
}

/// `MinRetention { days: 30 }` matches `AUDIT_RETENTION_DAYS`'s default: the log is the
/// delivery path, the `review` schema is the authority. The history policy is IMMUTABLE
/// after the first emit.
pub static OPENED: LazyLock<EventType<Opened>> =
    LazyLock::new(|| define("review.opened", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`OPENED`].
pub static UPDATED: LazyLock<EventType<Updated>> =
    LazyLock::new(|| define("review.updated", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`OPENED`].
pub static COMMENTED: LazyLock<EventType<Commented>> =
    LazyLock::new(|| define("review.commented", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`OPENED`].
pub static REVIEWED: LazyLock<EventType<Reviewed>> =
    LazyLock::new(|| define("review.reviewed", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`OPENED`].
pub static CLOSED: LazyLock<EventType<Closed>> =
    LazyLock::new(|| define("review.closed", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`OPENED`].
pub static REOPENED: LazyLock<EventType<Reopened>> =
    LazyLock::new(|| define("review.reopened", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`OPENED`].
pub static MERGED: LazyLock<EventType<Merged>> =
    LazyLock::new(|| define("review.merged", 1, HistoryPolicy::MinRetention { days: 30 }));

const MR: &str = "mr-1";
const REPO: &str = "0123456789abcdef0123456789abcdef";
const TITLE: &str = "Add the forest level";
const DESCRIPTION: &str = "Closes TRK-12";
const AUTHOR: &str = "user-1";

/// Fully-POPULATED wire sample per defined `(topic, version)`: every field set, so serde's
/// actual JSON keys land in the golden. [`Merged`] has a second sample with no merger
/// (`merged_by_id` `None`), pinning its `null` shape (the Option-None convention). topiccheck's contract-golden stage reads these
/// samples, so a silent `#[serde(rename)]` or a reshaped field fails it instead of
/// poisoning retained durable JSON.
#[doc(hidden)]
pub fn golden_samples() -> Vec<(&'static str, u32, serde_json::Value)> {
    vec![
        (
            "review.opened",
            1,
            serde_json::to_value(Opened {
                merge_request_id: MR.to_string(),
                repository: REPO.to_string(),
                number: 7,
                source_branch: "11111111111111111111111111111111".to_string(),
                target_branch: "22222222222222222222222222222222".to_string(),
                title: TITLE.to_string(),
                description: DESCRIPTION.to_string(),
                author_id: AUTHOR.to_string(),
                author_handle: "Alice#1234".to_string(),
                draft: 1,
                reviewer_ids: vec!["user-2".to_string()],
            })
            .expect("Opened serializes to json"),
        ),
        (
            "review.updated",
            1,
            serde_json::to_value(Updated {
                merge_request_id: MR.to_string(),
                change: Change::Reviewers,
                repository: REPO.to_string(),
                number: 7,
                title: TITLE.to_string(),
                description: DESCRIPTION.to_string(),
                author_id: AUTHOR.to_string(),
                actor_id: AUTHOR.to_string(),
                actor_handle: "Alice#1234".to_string(),
                draft: 0,
                reviewer_ids: vec!["user-2".to_string(), "user-3".to_string()],
                added_reviewer_ids: vec!["user-3".to_string()],
            })
            .expect("Updated serializes to json"),
        ),
        (
            "review.commented",
            1,
            serde_json::to_value(Commented {
                merge_request_id: MR.to_string(),
                repository: REPO.to_string(),
                number: 7,
                title: TITLE.to_string(),
                author_id: AUTHOR.to_string(),
                comment_id: "comment-2".to_string(),
                thread_root: "comment-1".to_string(),
                actor_id: "user-2".to_string(),
                actor_handle: "Bob#5678".to_string(),
                body: "This spawns twice.".to_string(),
                file: "levels/forest.lvl".to_string(),
                line: 42,
                revision: "c".repeat(64),
                draft: 0,
                reviewer_ids: vec!["user-2".to_string(), "user-3".to_string()],
                mentioned_ids: vec!["user-4".to_string()],
                side: "new".to_string(),
                review_id: "review-1".to_string(),
            })
            .expect("Commented serializes to json"),
        ),
        (
            "review.reviewed",
            1,
            serde_json::to_value(Reviewed {
                merge_request_id: MR.to_string(),
                repository: REPO.to_string(),
                number: 7,
                title: TITLE.to_string(),
                author_id: AUTHOR.to_string(),
                actor_id: "user-2".to_string(),
                actor_handle: "Bob#5678".to_string(),
                verdict: "request_changes".to_string(),
                body: "Please fix the spawn.".to_string(),
                comment_id: "comment-3".to_string(),
                mentioned_ids: vec!["user-1".to_string()],
                review_id: "review-1".to_string(),
                comment_count: 1,
                reviewer_ids: vec!["user-2".to_string(), "user-3".to_string()],
            })
            .expect("Reviewed serializes to json"),
        ),
        (
            "review.closed",
            1,
            serde_json::to_value(Closed {
                merge_request_id: MR.to_string(),
                repository: REPO.to_string(),
                number: 7,
                title: TITLE.to_string(),
                author_id: AUTHOR.to_string(),
                actor_id: "user-2".to_string(),
                actor_handle: "Bob#5678".to_string(),
            })
            .expect("Closed serializes to json"),
        ),
        (
            "review.reopened",
            1,
            serde_json::to_value(Reopened {
                merge_request_id: MR.to_string(),
                repository: REPO.to_string(),
                number: 7,
                title: TITLE.to_string(),
                author_id: AUTHOR.to_string(),
                actor_id: AUTHOR.to_string(),
                actor_handle: "Alice#1234".to_string(),
            })
            .expect("Reopened serializes to json"),
        ),
        (
            "review.merged",
            1,
            serde_json::to_value(Merged {
                merge_request_id: MR.to_string(),
                repository: REPO.to_string(),
                number: 7,
                title: TITLE.to_string(),
                description: DESCRIPTION.to_string(),
                author_id: AUTHOR.to_string(),
                source_branch: "11111111111111111111111111111111".to_string(),
                target_branch: "22222222222222222222222222222222".to_string(),
                source_head: "a".repeat(64),
                target_head: "b".repeat(64),
                merged_by_id: Some("user-2".to_string()),
                merged_by_handle: "Bob#5678".to_string(),
                into_default_branch: true,
                merge_revision: "e".repeat(64),
            })
            .expect("Merged serializes to json"),
        ),
        (
            "review.merged",
            1,
            serde_json::to_value(Merged {
                merge_request_id: MR.to_string(),
                repository: REPO.to_string(),
                number: 7,
                title: TITLE.to_string(),
                description: DESCRIPTION.to_string(),
                author_id: AUTHOR.to_string(),
                source_branch: "11111111111111111111111111111111".to_string(),
                target_branch: "22222222222222222222222222222222".to_string(),
                source_head: "c".repeat(64),
                target_head: "d".repeat(64),
                merged_by_id: None,
                merged_by_handle: String::new(),
                into_default_branch: true,
                merge_revision: "f".repeat(64),
            })
            .expect("Merged serializes to json"),
        ),
    ]
}

#[cfg(test)]
mod tests;
