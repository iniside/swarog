//! The item half of `trackerapi`: the state codes, the caps an item write checks, [`Item`] and
//! the [`Items`] capability. An item lives in one project and is readable exactly when its project
//! is ([`crate::User::get`]); one in a project the caller cannot read is
//! [`opsapi::Status::NotFound`].

// A create names every field of an item, each one a body argument of the op.
#![allow(clippy::too_many_arguments)]

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;

use crate::{
    Claim, Comment, CommentPage, CommitPage, CreateResult, Decision, DecisionPage, DocSection, DocStep, DocumentDetail,
    DocumentPage, DocumentStatusChange, DocumentSynced, DuplicatePair, DuplicatePairs, Item, ItemDetail,
    ItemHistoryPage, ItemPage, Link, LinkPage, LinkedItems, Merged, RevisionPage,
};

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
/// A link from an item to the milestone it is on ([`OBJECT_MILESTONE`]), at most one per item, written only by
/// [`Items::set_item_milestone`] and [`Items::merge_items`].
pub const LINK_MILESTONE: &str = "milestone";
/// Every link kind.
pub const LINK_KINDS: [&str; 9] = [
    LINK_DUPLICATES,
    LINK_BLOCKS,
    LINK_MENTIONS,
    LINK_DISCOVERED_FROM,
    LINK_ORIGINATES_FROM,
    LINK_IMPLEMENTED_BY,
    LINK_PART_OF,
    LINK_ADDRESSES,
    LINK_MILESTONE,
];

/// An item of the tracker, named by its key.
pub const OBJECT_ITEM: &str = "item";
pub const OBJECT_LORE_REVISION: &str = "lore-revision";
pub const OBJECT_LORE_REVIEW: &str = "lore-review";
pub const OBJECT_GIT_COMMIT: &str = "git-commit";
/// A document of the tracker, stored by id and shown by its slug.
pub const OBJECT_DOCUMENT: &str = "document";
/// A milestone of the item's project, stored by id ([`crate::Milestone`]).
pub const OBJECT_MILESTONE: &str = "milestone";
/// Every kind a link end may be: an item, a document, a milestone, or an external value stored as given and
/// never resolved.
pub const OBJECT_KINDS: [&str; 6] = [
    OBJECT_ITEM,
    OBJECT_LORE_REVISION,
    OBJECT_LORE_REVIEW,
    OBJECT_GIT_COMMIT,
    OBJECT_DOCUMENT,
    OBJECT_MILESTONE,
];
/// Every (from kind, link kind, to kind) a link with a document end takes. A document sync writes them;
/// [`Items::link`] and [`Items::unlink`] refuse their kinds, which no pair of [`LINK_PAIRS`] names.
pub const DOC_LINK_PAIRS: [(&str, &str, &str); 2] = [
    (OBJECT_ITEM, LINK_PART_OF, OBJECT_DOCUMENT),
    (OBJECT_DOCUMENT, LINK_ADDRESSES, OBJECT_ITEM),
];
/// Every (link kind, `to` kind) a link from an item may take.
pub const LINK_PAIRS: [(&str, &str); 13] = [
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
    (LINK_MILESTONE, OBJECT_MILESTONE),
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
/// `on_behalf_of` take a handle, `area` an area id or name, `milestone` a milestone title, `plan` the slug
/// of a plan document.
pub const QUERY_FIELDS: [&str; 12] = [
    "state",
    "type",
    "priority",
    "flag",
    "area",
    "owner",
    "delegate",
    "claimed_for",
    "on_behalf_of",
    "model",
    "milestone",
    "plan",
];
/// The fields a list query excludes a value of as `-field:value`.
pub const NEGATABLE_FIELDS: [&str; 12] = QUERY_FIELDS;
/// The orders a list query names in `sort:`: newest first (the default), last updated first, and by priority
/// position with the items of no priority last. Ties run newest first.
pub const SORTS: [&str; 3] = ["new", "updated", "priority"];
/// The fields a list query names in `no:field` and `has:field`.
pub const PRESENCE_FIELDS: [&str; 10] = [
    "priority",
    "flag",
    "area",
    "owner",
    "delegate",
    "claimed_for",
    "on_behalf_of",
    "model",
    "milestone",
    "plan",
];
/// The fields of [`ItemSummary`] a list may select, beside `key`, which is always there.
pub const SUMMARY_FIELDS: [&str; 23] = [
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
    "milestone",
    "plan",
];
/// The fields a list that selects none answers.
pub const DEFAULT_SUMMARY_FIELDS: [&str; 7] = [
    "title",
    "item_type",
    "priority",
    "state",
    "owner",
    "delegate",
    "updated_at",
];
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

/// The client-facing item capability, under the rules of [`crate::User`]: every op is `POST` with
/// its arguments in the body, needs a user identity, and is Unavailable while authz or the accounts
/// directory is unreachable; the `public_*` reads need no identity and never ask authz, only the
/// directory. An empty argument is one not given. A write names the user it acts for
/// in `on_behalf_of` and the model in `model` (at most [`MAX_MODEL_BYTES`]); every user it names
/// by handle must hold a role on the project (an agent named as `delegate` counts its parent's
/// role instead), and a handle no user has, or a user who does not or is deleted, is Invalid. A deleted caller is Forbidden once the write passes its other checks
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
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/items",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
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
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/get",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
    #[retry_safe]
    async fn get_item(&self, identity: Identity, key: String) -> Result<ItemDetail, Error>;

    /// The item `key` as [`Self::get_item`] answers it to a caller holding no grant: an item of a
    /// private or pending project is NotFound, and a link whose other end is an item of such a
    /// project is left out and never counted.
    #[http(
        verb = "POST",
        path = "/tracker/public/items/{key}/get",
        auth = "none",
        success = 200,
        path_args(key = "key")
    )]
    #[retry_safe]
    async fn public_item(&self, key: String) -> Result<ItemDetail, Error>;

    /// The history entries of item `key`, newest version first; one the caller cannot read is NotFound.
    /// Paged as at [`Self::list_items`].
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/history",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
    #[retry_safe]
    async fn item_history(
        &self,
        identity: Identity,
        key: String,
        cursor: String,
        limit: i64,
    ) -> Result<ItemHistoryPage, Error>;

    /// The history entries of item `key` as [`Self::item_history`] answers them to a caller holding
    /// no grant; an item of a private or pending project is NotFound, and `"links"` entries to
    /// items or documents of such projects are left out.
    #[http(
        verb = "POST",
        path = "/tracker/public/items/{key}/history",
        auth = "none",
        success = 200,
        path_args(key = "key")
    )]
    #[retry_safe]
    async fn public_item_history(&self, key: String, cursor: String, limit: i64) -> Result<ItemHistoryPage, Error>;

    /// Comments on item `key`, oldest first within each page while paging from newest to older
    /// (matching [`ItemDetail::comments`] and [`ItemDetail::next_comments`]). One the caller cannot
    /// read is NotFound. Paged as at [`Self::list_items`].
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/comments/list",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
    #[retry_safe]
    async fn item_comments(
        &self,
        identity: Identity,
        key: String,
        cursor: String,
        limit: i64,
    ) -> Result<CommentPage, Error>;

    /// Comments on item `key` as [`Self::item_comments`] answers them to a caller holding no grant;
    /// an item of a private or pending project is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/public/items/{key}/comments/list",
        auth = "none",
        success = 200,
        path_args(key = "key")
    )]
    #[retry_safe]
    async fn public_item_comments(&self, key: String, cursor: String, limit: i64) -> Result<CommentPage, Error>;

    /// Links of item `key` both ways whose other end the caller can read, oldest first (matching
    /// [`ItemDetail::links`] and [`ItemDetail::next_links`]); one the caller cannot read is NotFound.
    /// Paged as at [`Self::list_items`].
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/links/list",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
    #[retry_safe]
    async fn item_links(&self, identity: Identity, key: String, cursor: String, limit: i64) -> Result<LinkPage, Error>;

    /// Links of item `key` both ways whose other end is public or external, oldest first, as
    /// [`Self::item_links`] answers them to a caller holding no grant; an item of a private or
    /// pending project is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/public/items/{key}/links/list",
        auth = "none",
        success = 200,
        path_args(key = "key")
    )]
    #[retry_safe]
    async fn public_item_links(&self, key: String, cursor: String, limit: i64) -> Result<LinkPage, Error>;

    /// The items with an [`LINK_IMPLEMENTED_BY`] link to `to` of kind `to_kind` ([`OBJECT_LORE_REVIEW`], a merge
    /// request id, or [`OBJECT_LORE_REVISION`], `<repository>:<signature>`), each with its key, title and state and,
    /// for a document's step task, that document's slug and the step id. `project` (its id or its key) is the project
    /// the caller reads, else NotFound; the items answered are those of the projects the caller reads, as
    /// [`Self::item_links`] keeps a link's other end. Another `to_kind`, a `to` empty or over [`MAX_REF_BYTES`], or a
    /// `lore-revision` value of another shape is Invalid before any I/O.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/items/linked",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn items_linked_to(
        &self,
        identity: Identity,
        project: String,
        to_kind: String,
        to: String,
    ) -> Result<LinkedItems, Error>;

    /// [`Self::items_linked_to`] as a caller holding no grant gets it: a private or pending `project` is NotFound,
    /// and only items of public projects are answered.
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/{id}/items/linked",
        auth = "none",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn public_items_linked_to(&self, project: String, to_kind: String, to: String) -> Result<LinkedItems, Error>;

    /// The items of `project` matching `query`, in the order its `sort:` names; a project the caller cannot read is
    /// NotFound. `query` (at most [`MAX_QUERY_BYTES`] and [`MAX_QUERY_TOKENS`] whitespace-separated
    /// tokens) holds `field:value` for a field of [`QUERY_FIELDS`] (`state` one of [`STATES`]),
    /// `no:field` and `has:field` for one of [`PRESENCE_FIELDS`] (`milestone:` takes a milestone title of the project, case-insensitively, double-quoted when it holds a space; one the project lacks is Invalid naming its titles), `linked:KEY-n` for an item
    /// linked either way to that item when the caller reads it, and words, matched as at
    /// [`Self::create_item`] (a close title, or every word in the title and body); every token must
    /// hold. An unknown field, a state not in [`STATES`] or a handle no user has is Invalid naming it.
    /// `plan:` takes the slug of a plan document of the project and keeps the tasks of its steps, a removed
    /// step's no longer (an item is in at most one plan, so two slugs match nothing); a slug
    /// that is no plan of the project is Invalid naming plans it has.
    /// `-field:value` for a field of [`NEGATABLE_FIELDS`] leaves out the items `field:value` keeps, its value checked
    /// the same way, so an item with no value in the field stays; any other field after `-` is Invalid, and a `-`
    /// token naming no field is a word. At most one `sort:` names one of [`SORTS`], else Invalid.
    /// `fields` selects the fields of [`ItemSummary`] answered ([`SUMMARY_FIELDS`], else Invalid;
    /// none is [`DEFAULT_SUMMARY_FIELDS`]). A page holds `limit` items (0 for
    /// [`crate::DEFAULT_PAGE_LIMIT`], at most [`crate::MAX_PAGE_LIMIT`], negative Invalid) and
    /// `cursor` (at most [`MAX_CURSOR_BYTES`]) is the `next` of the page before; one malformed, of
    /// another sort or of another project is Invalid. Under `sort:updated` an item updated between two pages is
    /// skipped by the later one, never repeated.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/items/list",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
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
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/{id}/items/list",
        auth = "none",
        success = 200,
        path_args(project = "id")
    )]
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
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/comment",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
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
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/decision",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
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
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/documents/decision",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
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

    /// Sets the status of the document `slug` of `project` (its id or its key; one the caller cannot read, or no such
    /// document, is NotFound) from `from_status` to `status`, recording the caller, `on_behalf_of` and `model` as at
    /// [`Self::record_decision`]. `from_status` and `status` are each one of [`crate::DOC_STATUSES`] and differ, else
    /// Invalid before any I/O. A document whose status is not `from_status` is a Conflict naming its status, and
    /// nothing is written. The document's version and revisions are unchanged. The caller needs [`crate::WRITE`] on
    /// the project (else Forbidden), and [`crate::ADMIN`] for a move to `in progress` or from `in progress` or `done` (else
    /// Forbidden): approval is the project admin's. A `slug` outside its grammar ([`crate::MAX_SLUG_BYTES`]) is Invalid
    /// before any I/O.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/documents/status",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    async fn set_document_status(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        from_status: String,
        status: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<DocumentStatusChange, Error>;

    /// The decisions on the items and documents of `project` (its id or its key), newest first; a project the caller cannot read is
    /// NotFound. `query` (at most [`MAX_QUERY_BYTES`] and [`MAX_QUERY_TOKENS`] whitespace-separated
    /// tokens) holds `item:KEY-n` for an item of the project, `doc:slug` for a document of the project,
    /// and `decided_by:` a user's handle; every
    /// token must hold. Any other token, a key of another project or a handle no user has is Invalid
    /// naming it. `limit` is as at [`Self::list_items`] and `cursor` (at most [`MAX_CURSOR_BYTES`]) is
    /// the `next` of the page before; one malformed, of another op or of another project is Invalid.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/decisions",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn decisions(
        &self,
        identity: Identity,
        project: String,
        query: String,
        cursor: String,
        limit: i64,
    ) -> Result<DecisionPage, Error>;

    /// The decisions on the items and documents of `project` (its id or its key), newest first, as
    /// [`Self::decisions`] answers them to a caller holding no grant; a private or pending project
    /// is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/{id}/decisions",
        auth = "none",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn public_decisions(
        &self,
        project: String,
        query: String,
        cursor: String,
        limit: i64,
    ) -> Result<DecisionPage, Error>;

    /// Links the item `key` to `to`: an item key when `to_kind` is [`OBJECT_ITEM`] or empty, else a
    /// value of 1 to [`MAX_REF_BYTES`]. `kind` and `to_kind` must be one of [`LINK_PAIRS`], else Invalid
    /// naming them; [`LINK_IMPLEMENTED_BY`], [`LINK_MILESTONE`] and the kinds of [`DOC_LINK_PAIRS`] are Invalid here. The caller needs [`crate::WRITE`] on the item's project (else Forbidden) and must
    /// read both items (else NotFound); a link to the item itself, or one already there, is Invalid.
    /// It bumps the item's version and writes one history entry.
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/link",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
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
    /// [`DOC_LINK_PAIRS`] or [`LINK_MILESTONE`] Invalid. Access,
    /// the version and the history are as there. A removed mention returns at the next save of its text.
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/unlink",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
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
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/fields",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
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
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/state",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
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

    /// Puts the item `key` on `milestone` (a milestone id of the item's project, a canonical lowercase uuid, else Invalid before any I/O), or on none when
    /// `milestone` is empty, replacing the milestone it was on: the item keeps at most one [`LINK_MILESTONE`] link. It bumps the
    /// item's version and writes one history entry `{"milestone": [old, new]}`, each side `{"id", "title"}` or null. Access, `expected_version`
    /// and the named users are as at [`Self::set_fields`]. A milestone the item's project lacks is NotFound, a
    /// closed one Invalid, and the milestone the item is already on (or none while it is on none) Invalid.
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/milestone",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
    async fn set_item_milestone(
        &self,
        identity: Identity,
        key: String,
        expected_version: i64,
        milestone: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Item, Error>;

    /// The pending duplicate pairs of `project` the hourly scan job found (it rescans a project 7 days after its
    /// last scan), by similarity (highest first), with both items' summaries and the project's last and next scan. The caller needs [`crate::ADMIN`] there (else
    /// Forbidden), and a project the caller cannot read is NotFound. Paged as at [`Self::list_items`].
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/duplicates/list",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn duplicate_pairs(
        &self,
        identity: Identity,
        project: String,
        cursor: String,
        limit: i64,
    ) -> Result<DuplicatePairs, Error>;

    /// Resolves the pending pair `pair` of `project` by `action`: [`crate::RESOLVE_DISMISS`] makes it
    /// [`crate::PAIR_DISMISSED`] (never listed again), [`crate::RESOLVE_LATER`] makes it [`crate::PAIR_LATER`]
    /// (pending again after the project's next scan). Access is as at [`Self::duplicate_pairs`]. An `action`
    /// outside [`crate::RESOLVE_ACTIONS`] and a `pair` that is not a canonical lowercase uuid are Invalid before
    /// any I/O; a pair the project lacks is NotFound and one
    /// not pending Conflict. The named users are as at [`Self::set_fields`].
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/duplicates/resolve",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    async fn resolve_pair(
        &self,
        identity: Identity,
        project: String,
        pair: String,
        action: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<DuplicatePair, Error>;

    /// Merges the item `from` into the item `into` of the same project in one transaction: the item-to-item
    /// links a user wrote with [`Self::link`] move to `into` (both directions, without repeats or a self-link),
    /// and so do the comments and the milestone link when `into` is on none; links written by a sync, a commit or a
    /// review stay, and so does the history. `from` then gets a [`LINK_DUPLICATES`] link to `into` and moves to
    /// [`STATE_DUPLICATE`] as at [`Self::set_state`]; both items get a history entry naming the merge and a pair
    /// of the two becomes [`crate::PAIR_MERGED`]. The caller needs [`crate::ADMIN`] on the project (else
    /// Forbidden) and must read both items (else NotFound). Items of two projects, `from` equal to `into`, a
    /// closed `from` and a `from` that is a plan step's task (a [`LINK_PART_OF`] link) are Invalid; an
    /// `expected_from_version` or `expected_into_version` other than the item's is Conflict. The named users are as
    /// at [`Self::set_fields`].
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/merge",
        auth = "user",
        success = 200,
        path_args(from = "key")
    )]
    async fn merge_items(
        &self,
        identity: Identity,
        from: String,
        into: String,
        expected_from_version: i64,
        expected_into_version: i64,
        on_behalf_of: String,
        model: String,
    ) -> Result<Merged, Error>;

    /// The items of `project` an agent may claim: [`STATE_OPEN`], or [`STATE_IN_PROGRESS`] with
    /// no claim or a lapsed one, by the position of their priority in the vocabulary (none last)
    /// then by key number, with the fields of [`CLAIM_SUMMARY_FIELDS`]. At most `limit` items as at
    /// [`Self::list_items`]; `next` is always empty. A project the caller cannot read is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/items/ready",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn ready(&self, identity: Identity, project: String, limit: i64) -> Result<ItemPage, Error>;

    /// Takes a lease on the item `key` for `ttl_secs` (0 for [`DEFAULT_CLAIM_TTL_SECS`], else
    /// [`MIN_CLAIM_TTL_SECS`] to [`MAX_CLAIM_TTL_SECS`]), moving it to [`STATE_IN_PROGRESS`] and
    /// bumping its version with one history entry; the caller holds it, for the `claimed_for` user
    /// when named (a handle, checked as an `on_behalf_of` is), and names its `model`. An agent's claim
    /// (a caller with a parent) also sets the item's `delegate` to the agent in the same write,
    /// replacing any delegate; a person's claim leaves `delegate` as it is. Access is as at
    /// [`Self::set_fields`]. An item in another state than [`STATE_OPEN`] or [`STATE_IN_PROGRESS`] is
    /// Invalid; one with an unlapsed lease is Conflict, so of two claims one wins. A claim over a
    /// lapsed lease takes it over with a new token.
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/claim",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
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
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/renew",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
    async fn renew(&self, identity: Identity, key: String, token: String, ttl_secs: i64) -> Result<Item, Error>;

    /// Releases the claim on the item `key`, moving it to [`STATE_OPEN`] and bumping its version with
    /// one history entry. With `token` (a canonical lowercase uuid, else Invalid) the caller needs
    /// [`crate::WRITE`] and the lease's token (else
    /// Conflict); without, the caller must be the `claimed_for` user or a project admin (else
    /// Forbidden). An item without a claim is Invalid; one the caller cannot read NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/unclaim",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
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

    /// The commits of `project` (its id or its key) as [`Self::commits`] answers them to a caller
    /// holding no grant; a private or pending project is NotFound.
    #[http(verb = "POST", path = "/tracker/public/commits", auth = "none", success = 200)]
    #[retry_safe]
    async fn public_commits(
        &self,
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
    /// NotFound): the next revision when `title`, the stored body or `doc_type` changed, and one
    /// [`crate::LINK_PART_OF`] `task` item per step. The caller needs [`crate::WRITE`] (else Forbidden), as at
    /// [`Self::create_item`]. `expected_version` is the version the file was synced at, 0 for a new document; any
    /// other is Conflict naming the stored one. A step naming no key gets a new task; a keyed step's task (the key
    /// must be that step's) follows its title (`<id>: <title>`) and text; a step gone from the file makes its open
    /// task obsolete, or keeps it in needs-decision. A keyless step whose id already has a task is Conflict (the
    /// file is behind), and Invalid when that task is obsolete. The item keys the body names outside its
    /// `### Step` headings are linked as [`crate::LINK_ADDRESSES`], at most [`crate::MAX_DOC_MENTIONS`].
    ///
    /// `status` is ignored, whatever it holds: a new document is `draft` and a sync never writes the status of a stored
    /// one, so a status alone makes no revision.
    ///
    /// A `plan` is stored as its structure: the header (`title`, `priority`, `area`), `sections` ([`DocSection`]
    /// in file order) and the steps in request order with their `tags`. The stored body is the plan rendered from that
    /// structure with `Version: <the new version>` and every step's key; a sync whose render (but the `Version:` line)
    /// is the stored body makes no revision. Invalid before any I/O: empty `sections` (an older CLI), more than
    /// [`crate::MAX_DOC_SECTIONS`] sections, a section title empty, repeated or over [`MAX_TITLE_BYTES`], sections over
    /// [`crate::MAX_DOC_BODY_BYTES`] together, a step without tags, a structure that does not read back as itself (a
    /// heading line in a section or step text), and a `body` other than the render beyond whitespace and the header
    /// `Version:` and `Status:` lines. A plan stored with its structure whose status is `in progress` or `done` is
    /// Conflict (it changes through the plan ops after approval); a plan stored before structure is accepted in any
    /// status and stored structured. Other types ignore `sections`, but their caps still apply, as do the step tag caps.
    ///
    /// Invalid before any I/O: a `slug` outside its grammar ([`crate::MAX_SLUG_BYTES`]), a `title` empty or over
    /// [`MAX_TITLE_BYTES`], a `body` over
    /// [`crate::MAX_DOC_BODY_BYTES`], more than [`crate::MAX_DOC_STEPS`] steps, step ids malformed (a leading zero
    /// included) or repeated, a step key that is no item
    /// key, a step title empty or over [`MAX_TITLE_BYTES`] with its id prefix, a step range outside the body, off
    /// a character boundary, over [`MAX_BODY_BYTES`] or overlapping another, and `on_behalf_of` and `model` as
    /// at [`Self::create_item`]. A `doc_type` that is no live type is Invalid naming the live ones.
    ///
    /// Every new step task gets the owner [`Self::create_item`] gives (`on_behalf_of`, else the caller), and an
    /// existing one without an owner gets it, a change with its history row; an owner is never replaced. `priority`
    /// and `area` (an area name of the project, matched exactly; both empty for none, the default when the request
    /// leaves them out) go only into the step tasks this sync creates, and only then are they checked: a priority or
    /// area that is unknown or archived (an area of another project is unknown) is Invalid naming the live ones and
    /// nothing is written. A `priority` over [`MAX_TITLE_BYTES`] or an `area` over [`crate::MAX_AREA_NAME_BYTES`]
    /// is Invalid before any I/O.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/documents",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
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
        priority: String,
        area: String,
        sections: Vec<DocSection>,
    ) -> Result<DocumentSynced, Error>;

    /// The document `slug` of `project` (its id or its key; one the caller cannot read, or no such document,
    /// is NotFound): its current body, version, type, status and provenance, every step with its task's key,
    /// title, state and `claimed_for`, and the commits of the project whose subject names the slug as its plan
    /// or whose `Task:` is one of the steps' tasks, each once, newest first, at most [`crate::MAX_DOC_COMMITS`]
    /// (`more_commits` when there are more; [`Self::commits`] with `plan` reads the rest). A `slug`
    /// outside its grammar ([`crate::MAX_SLUG_BYTES`]) is Invalid before any I/O.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/documents/get",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn get_document(&self, identity: Identity, project: String, slug: String) -> Result<DocumentDetail, Error>;

    /// The document `slug` of `project` (its id or its key) as [`Self::get_document`] answers it
    /// to a caller holding no grant; a private or pending project, or unknown document, is NotFound,
    /// and `addresses` entries in private or pending projects are left out.
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/{id}/documents/get",
        auth = "none",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn public_document(&self, project: String, slug: String) -> Result<DocumentDetail, Error>;

    /// The documents of `project` (its id or its key; one the caller cannot read is NotFound) by slug. A
    /// non-empty `doc_type` (at most [`crate::MAX_DOC_TYPE_BYTES`]) keeps that type; `query` (at most
    /// [`MAX_QUERY_BYTES`] and [`MAX_QUERY_TOKENS`] whitespace-separated words) keeps the documents whose title
    /// and the first 262144 characters of whose body hold every word; a query with no word (punctuation only) matches
    /// nothing. Paged as at [`Self::list_items`]; a cursor malformed, of another op or of another project is
    /// Invalid.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/documents/list",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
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

    /// The documents of `project` (its id or its key) as [`Self::list_documents`] answers them to
    /// a caller holding no grant; a private or pending project is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/{id}/documents/list",
        auth = "none",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn public_documents(
        &self,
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
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/documents/revisions",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn document_revisions(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        cursor: String,
        limit: i64,
    ) -> Result<RevisionPage, Error>;

    /// The stored revisions of the document `slug` of `project` as [`Self::document_revisions`]
    /// answers them to a caller holding no grant; a private or pending project, or unknown
    /// document, is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/{id}/documents/revisions",
        auth = "none",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn public_document_revisions(
        &self,
        project: String,
        slug: String,
        cursor: String,
        limit: i64,
    ) -> Result<RevisionPage, Error>;
}
