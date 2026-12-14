//! The item half of `trackerapi`: the state codes, the caps an item write checks, [`Item`] and
//! the [`Items`] capability. An item lives in one project and is readable exactly when its project
//! is ([`crate::User::get`]); one in a project the caller cannot read is
//! [`opsapi::Status::NotFound`].

// A create names every field of an item, each one a body argument of the op.
#![allow(clippy::too_many_arguments)]

use std::collections::BTreeMap;

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

use crate::{DocStep, DocumentDetail, DocumentPage, DocumentSynced, RevisionPage};

pub const STATE_OPEN: &str = "open";
pub const STATE_IN_PROGRESS: &str = "in-progress";
pub const STATE_NEEDS_DECISION: &str = "needs-decision";
pub const STATE_NEEDS_CHECK: &str = "needs-check";
pub const STATE_BLOCKED: &str = "blocked";
pub const STATE_DONE: &str = "done";
pub const STATE_OBSOLETE: &str = "obsolete";
pub const STATE_DUPLICATE: &str = "duplicate";
/// Every item state; a new item is [`STATE_OPEN`].
pub const STATES: [&str; 8] = [
    STATE_OPEN,
    STATE_IN_PROGRESS,
    STATE_NEEDS_DECISION,
    STATE_NEEDS_CHECK,
    STATE_BLOCKED,
    STATE_DONE,
    STATE_OBSOLETE,
    STATE_DUPLICATE,
];
/// The states of a closed item, which no create answers as a candidate.
pub const CLOSED_STATES: [&str; 3] = [STATE_DONE, STATE_OBSOLETE, STATE_DUPLICATE];
/// The trigram similarity, 0 to 1, from which an open item's title is close to a new item's.
pub const SIMILARITY_THRESHOLD: f32 = 0.3;

/// Bytes of an item title; an empty or longer one is Invalid.
pub const MAX_TITLE_BYTES: usize = 255;
/// Bytes of an item body.
pub const MAX_BODY_BYTES: usize = 65536;
/// Bytes of the free-text `model` a write names.
pub const MAX_MODEL_BYTES: usize = 64;
/// Flags on one item.
pub const MAX_FLAGS: usize = 16;
/// Bytes of the question an item in [`STATE_NEEDS_DECISION`] waits on.
pub const MAX_SUBJECT_BYTES: usize = 1024;
/// Bytes of the `distinct_because` a create names.
pub const MAX_REASON_BYTES: usize = 1024;
/// Candidates a create answers at most.
pub const MAX_CANDIDATES: usize = 5;
/// The fields [`Items::set_fields`] may name in `clear`.
pub const CLEARABLE: [&str; 5] = ["delegate", "area", "flags", "body", "priority"];
/// Bytes of a comment body.
pub const MAX_COMMENT_BYTES: usize = 16384;
/// Bytes of a decision's `what`, and of its `quote`.
pub const MAX_DECISION_BYTES: usize = 4096;
/// Bytes of a link's `to`: an item key or an external value.
pub const MAX_REF_BYTES: usize = 128;
/// Item keys one text links as mentions; later ones are not linked.
pub const MAX_MENTIONS: usize = 20;
/// Comments, and links, [`Items::get_item`] answers at most.
pub const MAX_SHOWN: usize = 200;

pub const LINK_DUPLICATES: &str = "duplicates";
pub const LINK_BLOCKS: &str = "blocks";
pub const LINK_MENTIONS: &str = "mentions";
pub const LINK_DISCOVERED_FROM: &str = "discovered-from";
pub const LINK_ORIGINATES_FROM: &str = "originates-from";
/// A link from an item to the revision or merge request that names it, written only from a push
/// ([`SOURCE_COMMIT`]) or a merge request ([`SOURCE_REVIEW`]); [`Items::link`] refuses it, [`Items::unlink`]
/// removes one.
pub const LINK_IMPLEMENTED_BY: &str = "implemented-by";
/// A link from a plan step's task item to its document, written by a document sync ([`SOURCE_SYNC`]) only.
pub const LINK_PART_OF: &str = "part-of";
/// A link from a document to an item its body names ([`SOURCE_MENTION`]), written by a document sync only.
pub const LINK_ADDRESSES: &str = "addresses";
/// Every link kind.
pub const LINK_KINDS: [&str; 8] = [
    LINK_DUPLICATES,
    LINK_BLOCKS,
    LINK_MENTIONS,
    LINK_DISCOVERED_FROM,
    LINK_ORIGINATES_FROM,
    LINK_IMPLEMENTED_BY,
    LINK_PART_OF,
    LINK_ADDRESSES,
];

/// An item of the tracker, named by its key.
pub const OBJECT_ITEM: &str = "item";
pub const OBJECT_LORE_REVISION: &str = "lore-revision";
pub const OBJECT_LORE_REVIEW: &str = "lore-review";
pub const OBJECT_GIT_COMMIT: &str = "git-commit";
/// A document of the tracker, stored by id and shown by its slug.
pub const OBJECT_DOCUMENT: &str = "document";
/// Every kind a link end may be: an item, a document, or an external value stored as given and never resolved.
pub const OBJECT_KINDS: [&str; 5] =
    [OBJECT_ITEM, OBJECT_LORE_REVISION, OBJECT_LORE_REVIEW, OBJECT_GIT_COMMIT, OBJECT_DOCUMENT];
/// Every (from kind, link kind, to kind) a link with a document end takes. A document sync writes them;
/// [`Items::link`] and [`Items::unlink`] refuse their kinds, which no pair of [`LINK_PAIRS`] names.
pub const DOC_LINK_PAIRS: [(&str, &str, &str); 2] =
    [(OBJECT_ITEM, LINK_PART_OF, OBJECT_DOCUMENT), (OBJECT_DOCUMENT, LINK_ADDRESSES, OBJECT_ITEM)];
/// Every (link kind, `to` kind) a link from an item may take.
pub const LINK_PAIRS: [(&str, &str); 12] = [
    (LINK_DUPLICATES, OBJECT_ITEM),
    (LINK_BLOCKS, OBJECT_ITEM),
    (LINK_MENTIONS, OBJECT_ITEM),
    (LINK_DISCOVERED_FROM, OBJECT_ITEM),
    (LINK_ORIGINATES_FROM, OBJECT_LORE_REVISION),
    (LINK_ORIGINATES_FROM, OBJECT_LORE_REVIEW),
    (LINK_ORIGINATES_FROM, OBJECT_GIT_COMMIT),
    (LINK_MENTIONS, OBJECT_LORE_REVISION),
    (LINK_MENTIONS, OBJECT_LORE_REVIEW),
    (LINK_MENTIONS, OBJECT_GIT_COMMIT),
    (LINK_IMPLEMENTED_BY, OBJECT_LORE_REVISION),
    (LINK_IMPLEMENTED_BY, OBJECT_LORE_REVIEW),
];

/// Bytes of a list query.
pub const MAX_QUERY_BYTES: usize = 512;
/// Whitespace-separated tokens of a list query.
pub const MAX_QUERY_TOKENS: usize = 16;
/// Bytes of a list cursor.
pub const MAX_CURSOR_BYTES: usize = 256;
/// Bytes of a value a commit's trailers declare (`agent_type`, `kind`, `session`, the task key, the
/// plan and step) and of its subject; the model is at most [`MAX_MODEL_BYTES`].
pub const MAX_TRAILER_VALUE_BYTES: usize = 256;
/// The seconds a claim lease lasts at least, at most, and when a claim or renew names none.
pub const MIN_CLAIM_TTL_SECS: i64 = 60;
pub const MAX_CLAIM_TTL_SECS: i64 = 3600;
pub const DEFAULT_CLAIM_TTL_SECS: i64 = 900;
/// Bytes of a claim token: a uuid.
pub const MAX_CLAIM_TOKEN_BYTES: usize = 36;
/// The fields a list query filters on as `field:value`; `owner`, `delegate`, `claimed_for` and
/// `on_behalf_of` take a handle, `area` an area id or name.
pub const QUERY_FIELDS: [&str; 10] =
    ["state", "type", "priority", "flag", "area", "owner", "delegate", "claimed_for", "on_behalf_of", "model"];
/// The fields a list query names in `no:field` and `has:field`.
pub const PRESENCE_FIELDS: [&str; 8] = ["priority", "flag", "area", "owner", "delegate", "claimed_for", "on_behalf_of", "model"];
/// The fields of [`ItemSummary`] a list may select, beside `key`, which is always there.
pub const SUMMARY_FIELDS: [&str; 21] = [
    "id",
    "title",
    "body",
    "item_type",
    "priority",
    "flags",
    "area",
    "state",
    "decision_subject",
    "owner",
    "delegate",
    "version",
    "created_by",
    "on_behalf_of",
    "model",
    "created_at",
    "updated_at",
    "claimed_by",
    "claimed_for",
    "claim_model",
    "claim_expires_at",
];
/// The fields a list that selects none answers.
pub const DEFAULT_SUMMARY_FIELDS: [&str; 7] = ["title", "item_type", "priority", "state", "owner", "delegate", "updated_at"];
/// The fields [`Items::ready`] and [`Items::my_claims`] answer.
pub const CLAIM_SUMMARY_FIELDS: [&str; 12] = [
    "title",
    "item_type",
    "priority",
    "state",
    "owner",
    "delegate",
    "version",
    "updated_at",
    "claimed_by",
    "claimed_for",
    "claim_model",
    "claim_expires_at",
];

/// A link written by [`Items::link`].
pub const SOURCE_MANUAL: &str = "manual";
/// A link written for an item key in an item body or a comment.
pub const SOURCE_MENTION: &str = "mention";
/// A link written by the tracker for what it discovered.
pub const SOURCE_DISCOVERED: &str = "discovered";
/// A link written for an item key in the message of a pushed revision.
pub const SOURCE_COMMIT: &str = "commit";
/// A link written for an item key in a merge request's title or description.
pub const SOURCE_REVIEW: &str = "review";
/// A part-of link written by a document sync.
pub const SOURCE_SYNC: &str = "sync";

/// An item the caller can read. Every user is shown by handle, an empty one being no user. A
/// deleted `owner` or `delegate` is cleared to none; a deleted `created_by` or `on_behalf_of`,
/// and any user the accounts directory no longer knows, is shown as a deleted user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// A uuid.
    pub id: String,
    /// `<project key>-<n>`, `n` counting the project's items from 1 without gaps.
    pub key: String,
    /// The project's id.
    pub project: String,
    pub title: String,
    pub body: String,
    /// A type of the global vocabulary.
    pub item_type: String,
    /// A priority of the global vocabulary; empty for none.
    pub priority: String,
    /// Flags of the global vocabulary, in the order they were given.
    pub flags: Vec<String>,
    /// The id of an area of the project; empty for none.
    pub area: String,
    /// One of [`STATES`].
    pub state: String,
    /// The question to decide while the item is [`STATE_NEEDS_DECISION`]; empty in any other state.
    pub decision_subject: String,
    pub owner: String,
    pub delegate: String,
    /// Counts the item's changes, 1 for a new item.
    pub version: i64,
    pub created_by: String,
    /// The user the creator acted for; empty when none was named, a deleted user when that user
    /// is deleted.
    pub on_behalf_of: String,
    /// The model the creator named; empty when none was.
    pub model: String,
    /// RFC 3339, UTC.
    pub created_at: String,
    /// RFC 3339, UTC.
    pub updated_at: String,
    /// The user holding the item's claim lease; empty when no claim is held, a lapsed lease
    /// included until it is taken over or released. The lease's token is never shown.
    pub claimed_by: String,
    /// The user the claim is held for; empty when none was named.
    pub claimed_for: String,
    /// The model the claim named; empty when none was.
    pub claim_model: String,
    /// When the lease lapses, RFC 3339, UTC; empty without a claim.
    pub claim_expires_at: String,
}

/// What [`Items::claim`] answers: the lease's token, which [`Items::renew`] and [`Items::unclaim`]
/// name, and the claimed item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub token: String,
    pub item: Item,
}

/// The fields of an [`Item`] a list selected, each as there; an unselected one is `None` and left
/// out of the answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemSummary {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_behalf_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_for: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_expires_at: Option<String>,
}

/// A commit of a pushed revision as `tracker.commits` keeps it ([`Items::commits`]). `pushed_by` (a
/// user id; none once the pusher is deleted) is the only verified field: every other one is declared by
/// whoever made the commit. A field the commit did not carry, or whose revision's metadata was not
/// read (`metadata_read` false), is none. Times are UTC RFC 3339 with microseconds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitSummary {
    /// The Lore repository id, 32 lowercase hex digits.
    pub repository: String,
    /// The revision signature, 64 lowercase hex digits.
    pub signature: String,
    /// The first branch the revision was seen on.
    pub branch: Option<String>,
    pub pushed_by: Option<String>,
    pub committed_by: Option<String>,
    pub created_by: Option<String>,
    pub committed_at: Option<String>,
    /// The first line of the message.
    pub subject: Option<String>,
    /// `Model:`, else the name of the first `Co-Authored-By:`.
    pub model: Option<String>,
    /// `Agent:`.
    pub agent_type: Option<String>,
    /// `Claude-Session:`.
    pub session: Option<String>,
    /// `Kind:`.
    pub kind: Option<String>,
    /// `Task:`, an item key.
    pub task_key: Option<String>,
    /// The id of the item `task_key` names in the project, if any.
    pub task_item: Option<String>,
    /// The plan slug and step id of the subject's `(<plan> step <id>)` suffix.
    pub plan: Option<String>,
    pub step: Option<String>,
    /// The trailer block as (key, value) pairs in order.
    pub trailers: Vec<(String, String)>,
    pub metadata_read: bool,
    /// When the tracker first stored the commit.
    pub seen_at: String,
    /// The handle of [`Self::pushed_by`]; empty when none, `"a deleted user"` when deleted.
    #[serde(default)]
    pub pushed_by_handle: String,
}

/// One page of [`Items::commits`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitPage {
    pub commits: Vec<CommitSummary>,
    /// The cursor of the next page; empty on the last.
    pub next: String,
}

/// One page of [`Items::list_items`], [`Items::ready`] or [`Items::my_claims`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemPage {
    pub items: Vec<ItemSummary>,
    /// The cursor of the next page; empty on the last.
    pub next: String,
}

/// A comment on an item. Users are shown as in [`Item`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    /// A uuid.
    pub id: String,
    pub author: String,
    /// Empty when none was named, a deleted user when that user is deleted.
    pub on_behalf_of: String,
    pub model: String,
    pub body: String,
    /// RFC 3339, UTC.
    pub created_at: String,
}

/// A decision recorded on an item or on a document. Users are shown as in [`Item`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    /// A uuid.
    pub id: String,
    /// The key of the item decided on; empty for a decision on a document.
    pub item: String,
    /// The slug of the document decided on; empty for a decision on an item.
    pub document: String,
    pub recorded_by: String,
    pub on_behalf_of: String,
    pub model: String,
    pub decided_by: String,
    /// RFC 3339, UTC.
    pub decided_at: String,
    pub what: String,
    /// Empty when none was given.
    pub quote: String,
}

/// A page of [`Items::decisions`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionPage {
    pub decisions: Vec<Decision>,
    /// The cursor of the next page; empty on the last.
    pub next: String,
}

/// A link of an item, from it or to it. Users are shown as in [`Item`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// The key of the item, or the slug of the document ([`LINK_ADDRESSES`]), the link is from.
    pub from: String,
    /// One of [`LINK_KINDS`].
    pub kind: String,
    /// One of [`OBJECT_KINDS`].
    pub to_kind: String,
    /// An item key for [`OBJECT_ITEM`], a document's slug for [`OBJECT_DOCUMENT`], else the external value.
    pub to: String,
    /// [`SOURCE_MANUAL`], [`SOURCE_MENTION`], [`SOURCE_DISCOVERED`], [`SOURCE_COMMIT`], [`SOURCE_REVIEW`] or
    /// [`SOURCE_SYNC`].
    pub source: String,
    /// For a mention in a comment, the comment's id; else empty.
    pub source_ref: String,
    pub created_by: String,
    pub on_behalf_of: String,
    pub model: String,
    /// RFC 3339, UTC.
    pub created_at: String,
}

/// One page of [`Items::item_comments`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentPage {
    pub comments: Vec<Comment>,
    /// The cursor of the next (older) page; empty on the last.
    pub next: String,
}

/// One page of [`Items::item_links`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPage {
    pub links: Vec<Link>,
    /// The cursor of the next (newer) page; empty on the last.
    pub next: String,
}

/// One history row of an item ([`Items::item_history`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemHistoryEntry {
    pub version: i64,
    pub actor: String,
    pub on_behalf_of: String,
    pub model: String,
    /// RFC 3339, UTC.
    pub at: String,
    pub reason: String,
    /// Field changes as `[old, new]`, with user, area and readable link targets hydrated.
    pub changes: BTreeMap<String, Vec<serde_json::Value>>,
}

/// One page of [`Items::item_history`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemHistoryPage {
    pub entries: Vec<ItemHistoryEntry>,
    /// The cursor of the next (older) page; empty on the last.
    pub next: String,
}

/// What [`Items::get_item`] answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemDetail {
    pub item: Item,
    /// The newest [`MAX_SHOWN`] comments, oldest first.
    pub comments: Vec<Comment>,
    /// Older comments exist.
    pub more_comments: bool,
    /// The item's links both ways whose other end the caller can read, oldest first, at most
    /// [`MAX_SHOWN`]: from the item, and from another item to it.
    pub links: Vec<Link>,
    /// More such links exist.
    pub more_links: bool,
    /// The newest [`MAX_SHOWN`] decisions, oldest first.
    pub decisions: Vec<Decision>,
    /// Older decisions exist.
    pub more_decisions: bool,
    /// Cursor for the next (older) page of comments via [`Items::item_comments`]; empty when
    /// [`Self::more_comments`] is false.
    #[serde(default)]
    pub next_comments: String,
    /// Cursor for the next (newer) page of links via [`Items::item_links`]; empty when
    /// [`Self::more_links`] is false.
    #[serde(default)]
    pub next_links: String,
}

/// An open item (not in [`CLOSED_STATES`]) of the project whose title is close to a new item's title
/// (similarity at least [`SIMILARITY_THRESHOLD`]), or whose title and body hold every word of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub key: String,
    pub title: String,
    /// One of [`STATES`], never one of [`CLOSED_STATES`].
    pub state: String,
    /// The trigram similarity of the two titles, 0 to 1.
    pub score: f32,
}

/// What [`Items::create_item`] answers: the item it created, or none and the open items the new one
/// may duplicate, most similar first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateResult {
    pub created: Option<Item>,
    /// At most [`MAX_CANDIDATES`]; empty when `created` is some.
    pub candidates: Vec<Candidate>,
}

/// The client-facing item capability, under the rules of [`crate::User`]: every op is `POST` with
/// its arguments in the body, needs a user identity, and is Unavailable while authz or the accounts
/// directory is unreachable; the `public_*` reads need no identity and never ask authz, only the
/// directory. An empty argument is one not given. A write names the user it acts for
/// in `on_behalf_of` and the model in `model` (at most [`MAX_MODEL_BYTES`]); every user it names
/// by handle must hold a role on the project, and a handle no user has, or a user who does not or
/// is deleted, is Invalid. A deleted caller is Forbidden once the write passes its other checks
/// and reaches the store.
#[rpc(prefix = "tracker")]
#[async_trait]
pub trait Items: Send + Sync {
    /// Creates an item in `project`, [`STATE_OPEN`] at version 1; the caller needs
    /// [`crate::WRITE`] there (else Forbidden), and a project the caller cannot read is NotFound.
    /// `item_type` must name a live type, `priority` (or none) a live priority, `flags` (at most
    /// [`MAX_FLAGS`], no repeats, a set stored sorted) live flags and `area` (or none) a live area of the project; an
    /// unknown or archived one is Invalid, the message naming the live ones. A `title` empty or
    /// over [`MAX_TITLE_BYTES`] or a `body` over [`MAX_BODY_BYTES`] is Invalid. An empty `owner`
    /// is the `on_behalf_of` user, else the caller.
    ///
    /// Without `distinct_because`, a project with an open item whose title is close to `title`, or
    /// whose title and body hold every word of `title`, answers those items as candidates and
    /// creates nothing. With it (at most [`MAX_REASON_BYTES`], else Invalid) the item is created
    /// and the reason is recorded as `distinct_because` in its first history entry.
    ///
    /// A `claim_token` (empty, or a canonical lowercase uuid of [`MAX_CLAIM_TOKEN_BYTES`], else
    /// Invalid) names an unlapsed claim the caller holds
    /// on an item they read, and the new item gets a [`LINK_DISCOVERED_FROM`] link to that item with
    /// source [`SOURCE_DISCOVERED`]; a token naming no such claim is Invalid.
    #[http(verb = "POST", path = "/tracker/projects/{id}/items", auth = "user", success = 200,
           path_args(project = "id"))]
    async fn create_item(
        &self,
        identity: Identity,
        project: String,
        title: String,
        body: String,
        item_type: String,
        priority: String,
        flags: Vec<String>,
        area: String,
        owner: String,
        delegate: String,
        on_behalf_of: String,
        model: String,
        distinct_because: String,
        claim_token: String,
    ) -> Result<CreateResult, Error>;

    /// The item `key` (`SWG-12`) with its comments and links; one the caller cannot read, or no
    /// item, is NotFound. A link whose other end is an item the caller cannot read is left out and
    /// never counted.
    #[http(verb = "POST", path = "/tracker/items/{key}/get", auth = "user", success = 200,
           path_args(key = "key"))]
    #[retry_safe]
    async fn get_item(&self, identity: Identity, key: String) -> Result<ItemDetail, Error>;

    /// The item `key` as [`Self::get_item`] answers it to a caller holding no grant: an item of a
    /// private or pending project is NotFound, and a link whose other end is an item of such a
    /// project is left out and never counted.
    #[http(verb = "POST", path = "/tracker/public/items/{key}/get", auth = "none", success = 200,
           path_args(key = "key"))]
    #[retry_safe]
    async fn public_item(&self, key: String) -> Result<ItemDetail, Error>;

    /// The history entries of item `key`, newest version first; one the caller cannot read is NotFound.
    /// Paged as at [`Self::list_items`].
    #[http(verb = "POST", path = "/tracker/items/{key}/history", auth = "user", success = 200,
           path_args(key = "key"))]
    #[retry_safe]
    async fn item_history(&self, identity: Identity, key: String, cursor: String, limit: i64) -> Result<ItemHistoryPage, Error>;

    /// Comments on item `key`, oldest first within each page while paging from newest to older
    /// (matching [`ItemDetail::comments`] and [`ItemDetail::next_comments`]). One the caller cannot
    /// read is NotFound. Paged as at [`Self::list_items`].
    #[http(verb = "POST", path = "/tracker/items/{key}/comments/list", auth = "user", success = 200,
           path_args(key = "key"))]
    #[retry_safe]
    async fn item_comments(&self, identity: Identity, key: String, cursor: String, limit: i64) -> Result<CommentPage, Error>;

    /// Links of item `key` both ways whose other end the caller can read, oldest first (matching
    /// [`ItemDetail::links`] and [`ItemDetail::next_links`]); one the caller cannot read is NotFound.
    /// Paged as at [`Self::list_items`].
    #[http(verb = "POST", path = "/tracker/items/{key}/links/list", auth = "user", success = 200,
           path_args(key = "key"))]
    #[retry_safe]
    async fn item_links(&self, identity: Identity, key: String, cursor: String, limit: i64) -> Result<LinkPage, Error>;

    /// The items of `project` matching `query`, newest first; a project the caller cannot read is
    /// NotFound. `query` (at most [`MAX_QUERY_BYTES`] and [`MAX_QUERY_TOKENS`] whitespace-separated
    /// tokens) holds `field:value` for a field of [`QUERY_FIELDS`] (`state` one of [`STATES`]),
    /// `no:field` and `has:field` for one of [`PRESENCE_FIELDS`], `linked:KEY-n` for an item
    /// linked either way to that item when the caller reads it, and words, matched as at
    /// [`Self::create_item`] (a close title, or every word in the title and body); every token must
    /// hold. An unknown field, a state not in [`STATES`] or a handle no user has is Invalid naming it.
    /// `fields` selects the fields of [`ItemSummary`] answered ([`SUMMARY_FIELDS`], else Invalid;
    /// none is [`DEFAULT_SUMMARY_FIELDS`]). A page holds `limit` items (0 for
    /// [`crate::DEFAULT_PAGE_LIMIT`], at most [`crate::MAX_PAGE_LIMIT`], negative Invalid) and
    /// `cursor` (at most [`MAX_CURSOR_BYTES`]) is the `next` of the page before; one malformed or of
    /// another project is Invalid.
    #[http(verb = "POST", path = "/tracker/projects/{id}/items/list", auth = "user", success = 200,
           path_args(project = "id"))]
    #[retry_safe]
    async fn list_items(
        &self,
        identity: Identity,
        project: String,
        query: String,
        fields: Vec<String>,
        cursor: String,
        limit: i64,
    ) -> Result<ItemPage, Error>;

    /// The items of `project` as [`Self::list_items`] answers them to a caller holding no grant,
    /// the same `query`, `fields`, `cursor` and `limit`: a private or pending project is NotFound,
    /// and `linked:` never matches through an item of such a project.
    #[http(verb = "POST", path = "/tracker/public/projects/{id}/items/list", auth = "none", success = 200,
           path_args(project = "id"))]
    #[retry_safe]
    async fn public_items(
        &self,
        project: String,
        query: String,
        fields: Vec<String>,
        cursor: String,
        limit: i64,
    ) -> Result<ItemPage, Error>;

    /// Adds a comment (1 to [`MAX_COMMENT_BYTES`]) to the item `key`; access is as at
    /// [`Self::set_fields`]. Every item key in `body` (`SWG-12`, at most [`MAX_MENTIONS`]) of an item the
    /// caller can read gets a [`LINK_MENTIONS`] link with source [`SOURCE_MENTION`] and the comment as its
    /// source ref, unless the item already links to it; a new link bumps the item's version and writes
    /// one history entry. [`Self::create_item`] and [`Self::set_fields`] link the keys of a body given
    /// the same way, in their own history entry.
    #[http(verb = "POST", path = "/tracker/items/{key}/comment", auth = "user", success = 200,
           path_args(key = "key"))]
    async fn comment(
        &self,
        identity: Identity,
        key: String,
        body: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Comment, Error>;

    /// Records on the item `key` the decision `what` (1 to [`MAX_DECISION_BYTES`]) made by the
    /// `decided_by` user (a handle, checked as an `on_behalf_of` is; empty for the caller), with the
    /// `quote` it was given in (at most [`MAX_DECISION_BYTES`]). The item's state, version and history
    /// are unchanged. Access is as at [`Self::set_fields`].
    #[http(verb = "POST", path = "/tracker/items/{key}/decision", auth = "user", success = 200,
           path_args(key = "key"))]
    async fn record_decision(
        &self,
        identity: Identity,
        key: String,
        decided_by: String,
        what: String,
        quote: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Decision, Error>;

    /// Records on the document `slug` of `project` (its id or its key; one the caller cannot read, or no such
    /// document, is NotFound) the decision `what`, with `decided_by`, `quote`, `on_behalf_of` and `model` as at
    /// [`Self::record_decision`]; the answer carries the slug in `document` and no `item`. The document's version
    /// and revisions are unchanged. The caller needs [`crate::WRITE`] on the project (else Forbidden). A `slug`
    /// outside its grammar ([`crate::MAX_SLUG_BYTES`]) is Invalid before any I/O.
    #[http(verb = "POST", path = "/tracker/projects/{id}/documents/decision", auth = "user", success = 200,
           path_args(project = "id"))]
    async fn document_decision(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        decided_by: String,
        what: String,
        quote: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Decision, Error>;

    /// The decisions on the items and documents of `project` (its id or its key), newest first; a project the caller cannot read is
    /// NotFound. `query` (at most [`MAX_QUERY_BYTES`] and [`MAX_QUERY_TOKENS`] whitespace-separated
    /// tokens) holds `item:KEY-n` for an item of the project, `doc:slug` for a document of the project,
    /// and `decided_by:` a user's handle; every
    /// token must hold. Any other token, a key of another project or a handle no user has is Invalid
    /// naming it. `limit` is as at [`Self::list_items`] and `cursor` (at most [`MAX_CURSOR_BYTES`]) is
    /// the `next` of the page before; one malformed, of another op or of another project is Invalid.
    #[http(verb = "POST", path = "/tracker/projects/{id}/decisions", auth = "user", success = 200,
           path_args(project = "id"))]
    #[retry_safe]
    async fn decisions(
        &self,
        identity: Identity,
        project: String,
        query: String,
        cursor: String,
        limit: i64,
    ) -> Result<DecisionPage, Error>;

    /// Links the item `key` to `to`: an item key when `to_kind` is [`OBJECT_ITEM`] or empty, else a
    /// value of 1 to [`MAX_REF_BYTES`]. `kind` and `to_kind` must be one of [`LINK_PAIRS`], else Invalid
    /// naming them; [`LINK_IMPLEMENTED_BY`] and the kinds of [`DOC_LINK_PAIRS`] are Invalid here. The caller needs [`crate::WRITE`] on the item's project (else Forbidden) and must
    /// read both items (else NotFound); a link to the item itself, or one already there, is Invalid.
    /// It bumps the item's version and writes one history entry.
    #[http(verb = "POST", path = "/tracker/items/{key}/link", auth = "user", success = 200,
           path_args(key = "key"))]
    async fn link(
        &self,
        identity: Identity,
        key: String,
        kind: String,
        to_kind: String,
        to: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Link, Error>;

    /// Removes the link [`Self::link`] names, whatever wrote it; no such link is NotFound, a kind of
    /// [`DOC_LINK_PAIRS`] Invalid. Access,
    /// the version and the history are as there. A removed mention returns at the next save of its text.
    #[http(verb = "POST", path = "/tracker/items/{key}/unlink", auth = "user", success = 200,
           path_args(key = "key"))]
    async fn unlink(
        &self,
        identity: Identity,
        key: String,
        kind: String,
        to_kind: String,
        to: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<(), Error>;

    /// Changes the fields of the item `key` and bumps its version, writing one history entry. An
    /// empty field is unchanged; a field named in `clear` (one of [`CLEARABLE`], no repeats, not
    /// also given) is cleared. Each value given is checked as at [`Self::create_item`], save that a
    /// flag the item already has may stay after it is archived. The
    /// caller needs [`crate::WRITE`] on the item's project (else Forbidden) and an item it cannot
    /// read is NotFound. An `expected_version` other than the item's is Conflict, and a write
    /// that changes nothing is Invalid.
    #[http(verb = "POST", path = "/tracker/items/{key}/fields", auth = "user", success = 200,
           path_args(key = "key"))]
    async fn set_fields(
        &self,
        identity: Identity,
        key: String,
        expected_version: i64,
        title: String,
        body: String,
        item_type: String,
        priority: String,
        flags: Vec<String>,
        area: String,
        owner: String,
        delegate: String,
        clear: Vec<String>,
        on_behalf_of: String,
        model: String,
    ) -> Result<Item, Error>;

    /// Moves the item `key` to `state` (one of [`STATES`], else Invalid) and bumps its version,
    /// writing one history entry; its current state is Invalid, save [`STATE_NEEDS_DECISION`] with
    /// another `subject`, which replaces the question. Entering [`STATE_NEEDS_DECISION`]
    /// needs the question in `subject` (1 to [`MAX_SUBJECT_BYTES`]) and makes the `on_behalf_of`
    /// user, when named, the owner; a `subject` with any other state is Invalid. Leaving it needs
    /// [`crate::DECIDE`] held by the caller, whatever the `on_behalf_of` user holds (else
    /// Forbidden), and the decision in `what`, `decided_by` and `quote` as at
    /// [`Self::record_decision`] (Invalid without), recorded with the move or not at all; a decision with any
    /// other move is Invalid. [`STATE_DUPLICATE`] needs an outgoing `duplicates` link and
    /// [`STATE_BLOCKED`] an incoming `blocks` link from an item, Invalid without. Access, `expected_version`
    /// and the named users are as at [`Self::set_fields`].
    #[http(verb = "POST", path = "/tracker/items/{key}/state", auth = "user", success = 200,
           path_args(key = "key"))]
    async fn set_state(
        &self,
        identity: Identity,
        key: String,
        expected_version: i64,
        state: String,
        subject: String,
        decided_by: String,
        what: String,
        quote: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Item, Error>;

    /// The items of `project` an agent may claim: [`STATE_OPEN`], or [`STATE_IN_PROGRESS`] with
    /// no claim or a lapsed one, by the position of their priority in the vocabulary (none last)
    /// then by key number, with the fields of [`CLAIM_SUMMARY_FIELDS`]. At most `limit` items as at
    /// [`Self::list_items`]; `next` is always empty. A project the caller cannot read is NotFound.
    #[http(verb = "POST", path = "/tracker/projects/{id}/items/ready", auth = "user", success = 200,
           path_args(project = "id"))]
    #[retry_safe]
    async fn ready(&self, identity: Identity, project: String, limit: i64) -> Result<ItemPage, Error>;

    /// Takes a lease on the item `key` for `ttl_secs` (0 for [`DEFAULT_CLAIM_TTL_SECS`], else
    /// [`MIN_CLAIM_TTL_SECS`] to [`MAX_CLAIM_TTL_SECS`]), moving it to [`STATE_IN_PROGRESS`] and
    /// bumping its version with one history entry; the caller holds it, for the `claimed_for` user
    /// when named (a handle, checked as an `on_behalf_of` is), and names its `model`. Access is as at
    /// [`Self::set_fields`]. An item in another state than [`STATE_OPEN`] or [`STATE_IN_PROGRESS`] is
    /// Invalid; one with an unlapsed lease is Conflict, so of two claims one wins. A claim over a
    /// lapsed lease takes it over with a new token.
    #[http(verb = "POST", path = "/tracker/items/{key}/claim", auth = "user", success = 200,
           path_args(key = "key"))]
    async fn claim(
        &self,
        identity: Identity,
        key: String,
        claimed_for: String,
        model: String,
        ttl_secs: i64,
    ) -> Result<Claim, Error>;

    /// Extends the lease `token` (a canonical lowercase uuid, else Invalid) on the item `key` to `ttl_secs`
    /// from now, as at [`Self::claim`]; a lapsed lease renews until it is taken over. Another token
    /// is Conflict. It changes neither the version nor the history. Access is as at [`Self::set_fields`].
    #[http(verb = "POST", path = "/tracker/items/{key}/renew", auth = "user", success = 200,
           path_args(key = "key"))]
    async fn renew(&self, identity: Identity, key: String, token: String, ttl_secs: i64) -> Result<Item, Error>;

    /// Releases the claim on the item `key`, moving it to [`STATE_OPEN`] and bumping its version with
    /// one history entry. With `token` (a canonical lowercase uuid, else Invalid) the caller needs
    /// [`crate::WRITE`] and the lease's token (else
    /// Conflict); without, the caller must be the `claimed_for` user or a project admin (else
    /// Forbidden). An item without a claim is Invalid; one the caller cannot read NotFound.
    #[http(verb = "POST", path = "/tracker/items/{key}/unclaim", auth = "user", success = 200,
           path_args(key = "key"))]
    async fn unclaim(&self, identity: Identity, key: String, token: String) -> Result<Item, Error>;

    /// The claimed items, lapsed leases included, that the caller holds or that are held for them,
    /// across the projects they read, by project then key number, with the fields of
    /// [`CLAIM_SUMMARY_FIELDS`]. Paged as at [`Self::list_items`].
    #[http(verb = "POST", path = "/tracker/my-claims", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_claims(&self, identity: Identity, cursor: String, limit: i64) -> Result<ItemPage, Error>;

    /// The commits of `project` (its id or its key; one the caller cannot read is NotFound), newest
    /// `seen_at` first. Each non-empty filter must hold: `pushed_by` (a canonical lowercase uuid),
    /// `model` (at most [`MAX_MODEL_BYTES`]), `agent_type` and `kind` (at most
    /// [`MAX_TRAILER_VALUE_BYTES`]) and `repository` (32 lowercase hex digits) equal the column;
    /// `task` (an item key) is the item the commit's `Task:` names, and `item` (an item key) an item
    /// whose [`LINK_IMPLEMENTED_BY`] links name the commit; `plan` (a document slug, at most
    /// [`crate::MAX_SLUG_BYTES`]) matches commits whose subject names `plan` or whose `Task:` is one of
    /// that document's steps' tasks. A key of another
    /// project, or of no item, matches nothing; a value over its cap or malformed is Invalid. Paged as at
    /// [`Self::list_items`].
    #[http(verb = "POST", path = "/tracker/commits", auth = "user", success = 200)]
    #[retry_safe]
    async fn commits(
        &self,
        identity: Identity,
        project: String,
        pushed_by: String,
        model: String,
        agent_type: String,
        kind: String,
        task: String,
        item: String,
        repository: String,
        plan: String,
        cursor: String,
        limit: i64,
    ) -> Result<CommitPage, Error>;

    /// Stores a plan file as the document `slug` of `project` (its id or its key; one the caller cannot read is
    /// NotFound): the next revision when `title`, `body`, `doc_type` or `status` changed, and one
    /// [`crate::LINK_PART_OF`] `task` item per step. The caller needs [`crate::WRITE`] (else Forbidden), as at
    /// [`Self::create_item`]. `expected_version` is the version the file was synced at, 0 for a new document; any
    /// other is Conflict naming the stored one. A step naming no key gets a new task; a keyed step's task (the key
    /// must be that step's) follows its title (`<id>: <title>`) and text; a step gone from the file makes its open
    /// task obsolete, or keeps it in needs-decision. A keyless step whose id already has a task is Conflict (the
    /// file is behind), and Invalid when that task is obsolete. The item keys the body names outside its
    /// `### Step` headings are linked as [`crate::LINK_ADDRESSES`], at most [`crate::MAX_DOC_MENTIONS`].
    ///
    /// Invalid before any I/O: a `slug` outside its grammar ([`crate::MAX_SLUG_BYTES`]), a `status` not one of
    /// [`crate::DOC_STATUSES`], a `title` empty or over [`MAX_TITLE_BYTES`], a `body` over
    /// [`crate::MAX_DOC_BODY_BYTES`], more than [`crate::MAX_DOC_STEPS`] steps, step ids malformed (a leading zero
    /// included), repeated or not ascending, a step key that is no item
    /// key, a step title empty or over [`MAX_TITLE_BYTES`] with its id prefix, a step range outside the body, off
    /// a character boundary, over [`MAX_BODY_BYTES`] or overlapping another, and `on_behalf_of` and `model` as
    /// at [`Self::create_item`]. A `doc_type` that is no live type is Invalid naming the live ones.
    #[http(verb = "POST", path = "/tracker/projects/{id}/documents", auth = "user", success = 200,
           path_args(project = "id"))]
    async fn sync_document(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        doc_type: String,
        status: String,
        title: String,
        body: String,
        steps: Vec<DocStep>,
        expected_version: i64,
        on_behalf_of: String,
        model: String,
    ) -> Result<DocumentSynced, Error>;

    /// The document `slug` of `project` (its id or its key; one the caller cannot read, or no such document,
    /// is NotFound): its current body, version, type, status and provenance, every step with its task's key,
    /// title, state and `claimed_for`, and the commits of the project whose subject names the slug as its plan
    /// or whose `Task:` is one of the steps' tasks, each once, newest first, at most [`crate::MAX_DOC_COMMITS`]
    /// (`more_commits` when there are more; [`Self::commits`] with `plan` reads the rest). A `slug`
    /// outside its grammar ([`crate::MAX_SLUG_BYTES`]) is Invalid before any I/O.
    #[http(verb = "POST", path = "/tracker/projects/{id}/documents/get", auth = "user", success = 200,
           path_args(project = "id"))]
    #[retry_safe]
    async fn get_document(&self, identity: Identity, project: String, slug: String) -> Result<DocumentDetail, Error>;

    /// The documents of `project` (its id or its key; one the caller cannot read is NotFound) by slug. A
    /// non-empty `doc_type` (at most [`crate::MAX_DOC_TYPE_BYTES`]) keeps that type; `query` (at most
    /// [`MAX_QUERY_BYTES`] and [`MAX_QUERY_TOKENS`] whitespace-separated words) keeps the documents whose title
    /// and the first 262144 characters of whose body hold every word; a query with no word (punctuation only) matches
    /// nothing. Paged as at [`Self::list_items`]; a cursor malformed, of another op or of another project is
    /// Invalid.
    #[http(verb = "POST", path = "/tracker/projects/{id}/documents/list", auth = "user", success = 200,
           path_args(project = "id"))]
    #[retry_safe]
    async fn list_documents(
        &self,
        identity: Identity,
        project: String,
        doc_type: String,
        query: String,
        cursor: String,
        limit: i64,
    ) -> Result<DocumentPage, Error>;

    /// The stored revisions of the document `slug` of `project`, newest version first, each with its whole
    /// title and body; NotFound and Invalid as at [`Self::get_document`]. A page holds `limit` revisions (0
    /// or over [`crate::MAX_REVISION_PAGE`] is that cap, negative Invalid); a cursor malformed or of another
    /// document is Invalid.
    #[http(verb = "POST", path = "/tracker/projects/{id}/documents/revisions", auth = "user", success = 200,
           path_args(project = "id"))]
    #[retry_safe]
    async fn document_revisions(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        cursor: String,
        limit: i64,
    ) -> Result<RevisionPage, Error>;
}
