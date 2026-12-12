//! The item half of `trackerapi`: the state codes, the caps an item write checks, [`Item`] and
//! the [`Items`] capability. An item lives in one project and is readable exactly when its project
//! is ([`crate::User::get`]); one in a project the caller cannot read is
//! [`opsapi::Status::NotFound`].

// A create names every field of an item, each one a body argument of the op.
#![allow(clippy::too_many_arguments)]

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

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
/// directory is unreachable. An empty argument is one not given. A write names the user it acts for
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
    ) -> Result<CreateResult, Error>;

    /// The item `key` (`SWG-12`); one the caller cannot read, or no item, is NotFound.
    #[http(verb = "POST", path = "/tracker/items/{key}/get", auth = "user", success = 200,
           path_args(key = "key"))]
    #[retry_safe]
    async fn get_item(&self, identity: Identity, key: String) -> Result<Item, Error>;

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
    /// Forbidden). [`STATE_DUPLICATE`] needs an outgoing `duplicates` link and
    /// [`STATE_BLOCKED`] an incoming `blocks` link, Invalid without. Access, `expected_version`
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
        on_behalf_of: String,
        model: String,
    ) -> Result<Item, Error>;
}
