//! What [`crate::User`] answers.

use serde::{Deserialize, Serialize};

/// A repository the caller can read, with the lorehub actions it holds there and what lorehub keeps
/// about it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    /// 32 lowercase hex characters.
    pub id: String,
    pub name: String,
    /// The caller's lorehub actions on the repository, global and on it, in catalog order.
    pub actions: Vec<String>,
    /// The description given to [`crate::User::create`] or last set by [`crate::User::update_details`], empty when
    /// cleared; `None` when neither ever set one (a repository created by Lore's CLI or the admin
    /// page).
    pub description: Option<String>,
    /// The default branch's name as [`crate::User::create`] made it; `None` for a repository created
    /// another way.
    pub default_branch: Option<String>,
    /// When lorehub's event bridge last heard a push on Lore's notification stream, RFC3339 in UTC;
    /// `None` before the first push it heard, and always without the bridge. A push made while
    /// the bridge's stream was down is not counted.
    pub last_push_at: Option<String>,
    /// The user id that push event named; `None` when `last_push_at` is, and always in a
    /// [`crate::User::public_list`] row.
    pub last_push_by: Option<String>,
    /// That user's handle as accounts knows it, or the deleted-user name; `None` when
    /// `last_push_at` is, and when the accounts lookup failed.
    pub last_push_handle: Option<String>,
    /// The locks held in the repository as the bridge last saw them; `None` without the bridge.
    pub locks: Option<u32>,
    /// The topics [`crate::User::update_details`] set, in the order given.
    #[serde(default)]
    pub topics: Vec<String>,
    /// When lorehub registered the repository, RFC3339 in UTC; `None` only from a peer older than
    /// the field.
    #[serde(default)]
    pub registered_at: Option<String>,
    /// How many users starred the repository ([`crate::User::set_star`]), one who lost `read` since included.
    #[serde(default)]
    pub stars: u32,
    /// How many users watch the repository ([`crate::User::set_watch`]), counted as `stars`.
    #[serde(default)]
    pub watchers: u32,
}

/// The answer of [`crate::User::marks`]: the caller's own marks on one repository.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marks {
    pub starred: bool,
    pub watching: bool,
}

/// One page of [`crate::User::list`]. `next` is opaque and EMPTY when the page is the last one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryPage {
    pub repositories: Vec<Repository>,
    pub next: String,
}

/// One branch event of [`crate::User::activity`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityEvent {
    /// 32 lowercase hex characters.
    pub repository: String,
    pub repository_name: String,
    /// [`ACTIVITY_PUSHED`], [`ACTIVITY_BRANCH_CREATED`] or [`ACTIVITY_BRANCH_DELETED`].
    pub kind: String,
    pub branch_name: String,
    /// When lorehub recorded the event, RFC3339 in UTC, to the microsecond.
    pub at: String,
    /// The user id loreserver's push event named, or `client:<id>`; `None` for a deleted branch and
    /// a branch first seen without a pusher.
    pub actor_id: Option<String>,
    /// The actor's handle as accounts knows it; `None` without an actor, for a client, a user
    /// accounts no longer knows, and when the lookup failed.
    pub actor_handle: Option<String>,
    /// [`ACTOR_AGENT`], [`ACTOR_PERSON`] or [`ACTOR_UNKNOWN`]; a person only after both accounts
    /// lookups answered.
    pub actor_kind: String,
    /// The handle of the user who owns the agent; `None` unless `actor_kind` is [`ACTOR_AGENT`],
    /// and when accounts no longer knows that user.
    pub agent_of_handle: Option<String>,
    /// Lore's number of the new head; `None` when the push hint did not name it, and for a
    /// created or deleted branch.
    pub revision_number: Option<u64>,
    /// The revisions the event carries, newest first; 0 for a deleted branch.
    pub revision_count: u32,
    /// True when those revisions may not be all the event put on the branch.
    pub revisions_truncated: bool,
    /// The first line of the newest revision's message; `None` without revisions.
    pub message: Option<String>,
}

/// One page of [`crate::User::activity`], newest first. `next` is opaque and EMPTY when the page is the
/// last one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityPage {
    pub items: Vec<ActivityEvent>,
    pub next: String,
}

/// The answer of [`crate::User::create`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    /// 32 lowercase hex characters.
    pub id: String,
    pub name: String,
    pub visibility: Visibility,
}

/// The visibility a [`crate::User::create`] left the repository with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    /// Anyone can browse it.
    Public,
    /// Only its members can: `public` was not asked, or making it public failed (lorehub logs why).
    Private,
    /// Making it public lost its answer and reading the grant back failed, so it may be either
    /// (lorehub logs why).
    Unknown,
}

/// A user holding a role on a repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// The user's id, which names the member in a later member write.
    pub user: String,
    /// The user's `Name#1234` handle.
    pub handle: String,
    pub role: String,
}

/// The answer of [`crate::User::members`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Members {
    /// Ordered by handle.
    pub members: Vec<Member>,
    /// The roles the caller may give a member (those whose every action the caller holds there),
    /// presets first in catalog order, then the others by name.
    pub grantable: Vec<String>,
}

/// The answer of [`crate::User::reviewer_candidates`]: handles only, no user id and no role.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewerCandidates {
    /// `Name#1234` handles, each once, by name ignoring case, at most [`MAX_REVIEWER_CANDIDATES`].
    pub handles: Vec<String>,
    /// True when somebody who may review could be missing: more than the cap qualify, or the
    /// repository has more role holders than one read answers.
    pub more: bool,
}

/// A user [`crate::User::users`] found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProfile {
    /// The user id asked for.
    pub id: String,
    /// The user's `Name#1234` handle.
    pub handle: String,
    /// The user's display name, which is not unique.
    pub display_name: String,
    #[serde(default)]
    pub profile_name: Option<String>,
    #[serde(default)]
    pub show_profile_name: bool,
}

/// The answer of [`crate::User::users`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProfiles {
    /// The users found, in no particular order; an id naming no user is left out.
    pub users: Vec<UserProfile>,
}

/// The answer of [`crate::User::public_users`]: handles only, no user id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicUserHandles {
    /// One `Name#1234` handle per id asked, in the order sent; "" for an id naming no user.
    pub handles: Vec<String>,
}

/// A file lock Lore holds, as lorehub's event bridge last saw it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    /// The repository's id, 32 lowercase hex characters.
    pub repository: String,
    pub repository_name: String,
    /// The locked branch's name; empty when lorehub knows no live branch of the lock's branch id.
    pub branch: String,
    pub path: String,
    /// The user id Lore names as the holder: the user id for a lock a user took, any string
    /// for one an operator took through Lore's admin call.
    pub owner_id: String,
    /// That user's handle as accounts knows it; empty when `owner_id` names no user accounts
    /// knows, and when the accounts lookup failed.
    pub owner_handle: String,
    /// When Lore took the lock, RFC3339 in UTC; `None` when Lore sent no time.
    pub locked_at: Option<String>,
    /// Held longer than [`STALE_LOCK_DAYS`]; never for a lock with no `locked_at`.
    pub stale: bool,
}

/// One page of [`crate::User::locks`] or [`crate::User::my_locks`], oldest lock first, those with no
/// `locked_at` last. `next` is opaque and EMPTY when the page is the last one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockPage {
    pub locks: Vec<Lock>,
    pub next: String,
}
