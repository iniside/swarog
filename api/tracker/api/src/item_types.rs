use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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
    /// One of [`crate::STATES`].
    pub state: String,
    /// The question to decide while the item is [`crate::STATE_NEEDS_DECISION`]; empty in any other state.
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
    /// The milestone the item is on ([`crate::LINK_MILESTONE`]); `None` for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<crate::ItemMilestone>,
}

/// What [`crate::Items::claim`] answers: the lease's token, which [`crate::Items::renew`] and
/// [`crate::Items::unclaim`] name, and the claimed item.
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
    /// Selected, an item on no milestone answers an [`crate::ItemMilestone`] with an empty id and title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<crate::ItemMilestone>,
    /// Selected, an item that is no plan step's task answers an [`ItemPlan`] with an empty slug and title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<ItemPlan>,
}

/// The document an item is a step's task of ([`crate::LINK_PART_OF`]), as a list shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemPlan {
    pub slug: String,
    pub title: String,
}

/// A commit of a pushed revision as `tracker.commits` keeps it ([`crate::Items::commits`]). `pushed_by` (a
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

/// One page of [`crate::Items::commits`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitPage {
    pub commits: Vec<CommitSummary>,
    /// The cursor of the next page; empty on the last.
    pub next: String,
}

/// One page of [`crate::Items::list_items`], [`crate::Items::ready`] or [`crate::Items::my_claims`].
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

/// A page of [`crate::Items::decisions`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionPage {
    pub decisions: Vec<Decision>,
    /// The cursor of the next page; empty on the last.
    pub next: String,
}

/// A link of an item, from it or to it. Users are shown as in [`Item`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// The key of the item, or the slug of the document ([`crate::LINK_ADDRESSES`]), the link is from.
    pub from: String,
    /// One of [`crate::LINK_KINDS`].
    pub kind: String,
    /// One of [`crate::OBJECT_KINDS`].
    pub to_kind: String,
    /// An item key for [`crate::OBJECT_ITEM`], a document's slug for [`crate::OBJECT_DOCUMENT`], else the external value.
    pub to: String,
    /// [`crate::SOURCE_MANUAL`], [`crate::SOURCE_MENTION`], [`crate::SOURCE_DISCOVERED`],
    /// [`crate::SOURCE_COMMIT`], [`crate::SOURCE_REVIEW`] or [`crate::SOURCE_SYNC`].
    pub source: String,
    /// For a mention in a comment, the comment's id; else empty.
    pub source_ref: String,
    pub created_by: String,
    pub on_behalf_of: String,
    pub model: String,
    /// RFC 3339, UTC.
    pub created_at: String,
}

/// One page of [`crate::Items::item_comments`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentPage {
    pub comments: Vec<Comment>,
    /// The cursor of the next (older) page; empty on the last.
    pub next: String,
}

/// One page of [`crate::Items::item_links`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPage {
    pub links: Vec<Link>,
    /// The cursor of the next (newer) page; empty on the last.
    pub next: String,
}

/// An item with an `implemented-by` link to the target [`crate::Items::items_linked_to`] names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedItem {
    /// `<project key>-<n>`.
    pub key: String,
    pub title: String,
    pub state: String,
    /// The slug of the document the item is a step task of; empty for none.
    pub plan: String,
    /// The step id (`3`, `3a`) of that document; empty for none.
    pub step: String,
}

/// What [`crate::Items::items_linked_to`] answers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedItems {
    /// At most [`crate::MAX_SHOWN`], by project key and item number.
    pub items: Vec<LinkedItem>,
    /// Whether more such items exist.
    pub more: bool,
}

/// One history row of an item ([`crate::Items::item_history`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemHistoryEntry {
    pub version: i64,
    pub actor: String,
    pub on_behalf_of: String,
    pub model: String,
    /// RFC 3339, UTC.
    pub at: String,
    pub reason: String,
    /// Field changes as `[old, new]`, with user, area and readable link targets hydrated; a `milestone` side shows as its
    /// title (null for none), still readable once the milestone is deleted.
    pub changes: BTreeMap<String, Vec<serde_json::Value>>,
}

/// One page of [`crate::Items::item_history`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemHistoryPage {
    pub entries: Vec<ItemHistoryEntry>,
    /// The cursor of the next (older) page; empty on the last.
    pub next: String,
}

/// What [`crate::Items::get_item`] answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemDetail {
    pub item: Item,
    /// The newest [`crate::MAX_SHOWN`] comments, oldest first.
    pub comments: Vec<Comment>,
    /// Older comments exist.
    pub more_comments: bool,
    /// The item's links both ways whose other end the caller can read, oldest first, at most
    /// [`crate::MAX_SHOWN`]: from the item, and from another item to it.
    pub links: Vec<Link>,
    /// More such links exist.
    pub more_links: bool,
    /// The newest [`crate::MAX_SHOWN`] decisions, oldest first.
    pub decisions: Vec<Decision>,
    /// Older decisions exist.
    pub more_decisions: bool,
    /// Cursor for the next (older) page of comments via [`crate::Items::item_comments`]; empty when
    /// [`Self::more_comments`] is false.
    #[serde(default)]
    pub next_comments: String,
    /// Cursor for the next (newer) page of links via [`crate::Items::item_links`]; empty when
    /// [`Self::more_links`] is false.
    #[serde(default)]
    pub next_links: String,
    /// The item's place in its plan; present for a plan step's task only.
    #[serde(default)]
    pub plan_step: Option<crate::ItemPlanStep>,
}

/// An open item (not in [`crate::CLOSED_STATES`]) of the project whose title is close to a new item's title
/// (similarity at least [`crate::SIMILARITY_THRESHOLD`]), or whose title and body hold every word of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub key: String,
    pub title: String,
    /// One of [`crate::STATES`], never one of [`crate::CLOSED_STATES`].
    pub state: String,
    /// The trigram similarity of the two titles, 0 to 1.
    pub score: f32,
}

/// What [`crate::Items::create_item`] answers: the item it created, or none and the open items the new one
/// may duplicate, most similar first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CreateResult {
    pub created: Option<Item>,
    /// At most [`crate::MAX_CANDIDATES`]; empty when `created` is some.
    pub candidates: Vec<Candidate>,
}
