//! `lorehubapi` — the lorehub module's PURE, transport-free contract under the `lorehub` prefix: the
//! wire-only [`Revisions`] capability, which reads a Lore repository's branches and history from
//! loreserver and archives a branch there for a trusted peer, the wire-only [`Merges`] capability, which
//! builds and pushes a merge there with a person's own token, and the client-facing [`User`] capability, which lists,
//! creates and deletes the caller's repositories, searches the public ones, edits their description and topics, manages their members, names who may review, protects their branches, sets their visibility, reads their locks and names the users in their history. `#[rpc]` generates their transport-free surface
//! into the child `revisions_rpc`, `merges_rpc` and `user_rpc` modules; the edge-dependent glue lives in the
//! sibling `lorehubrpc`.
//!
//! Every id is lowercase hex, as in `lorehubevents`: a repository and a branch are 32 characters,
//! a revision is its signature. Errors are `opsapi::Error`; a domain NotFound carries a message
//! constant below, so a caller tells it from the edge's unknown-method NotFound by its `msg`.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

mod history;
mod merges;
pub mod reasons;

pub use history::{
    ArchiveOutcome, ArchiveRefusal, BranchHead, DefaultBranch, MergedHeads, MergedMatch, PatternTouch, TouchedPatterns,
};
pub use merges::{
    BuildMerge, BuildOutcome, BuildRefusal, BuiltMerge, ClashKind, MergeClash, MergeLock, PushMerge, PushOutcome,
    PushRefusal, MAX_MERGE_LISTED, MAX_MERGE_MESSAGE_BYTES, MAX_REPOSITORY_TOKEN_BYTES, MERGE_BUILD_SECS,
    MERGE_PUSH_ANSWER_SECS, MERGE_PUSH_SETTLED_SECS,
};

/// The authz kind lorehub declares: a repository is a resource of it, named by its 32-character id.
pub const AUTHZ_KIND: &str = "lorehub";

/// The `resource_id` of one repository in a Lore token and in the scope of a personal access token,
/// with `{id}` in place of its id.
pub const RESOURCE_ID_TEMPLATE: &str = "urc-{id}";

/// Bytes of every [`repository_resource_id`].
pub const RESOURCE_ID_BYTES: usize = RESOURCE_ID_TEMPLATE.len() - "{id}".len() + REPOSITORY_ID_CHARS;

const REPOSITORY_ID_CHARS: usize = 32;

/// [`RESOURCE_ID_TEMPLATE`] for `repository`; `None` unless it is 32 lowercase hex characters.
pub fn repository_resource_id(repository: &str) -> Option<String> {
    let hex = repository.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    (hex && repository.len() == REPOSITORY_ID_CHARS).then(|| RESOURCE_ID_TEMPLATE.replace("{id}", repository))
}

/// Whether `resource_id` is the [`repository_resource_id`] of some repository; a server's wildcard
/// is not.
pub fn is_repository_resource_id(resource_id: &str) -> bool {
    RESOURCE_ID_TEMPLATE
        .split_once("{id}")
        .and_then(|(before, after)| resource_id.strip_prefix(before)?.strip_suffix(after))
        .and_then(repository_resource_id)
        .is_some()
}

/// The action on an [`AUTHZ_KIND`] resource that allows reading the repository.
pub const READ_ACTION: &str = "read";

/// The action on an [`AUTHZ_KIND`] resource that allows writing to the repository.
pub const WRITE_ACTION: &str = "write";

/// The action on an [`AUTHZ_KIND`] resource that allows reviewing its merge requests without writing.
pub const REVIEW_ACTION: &str = "review";

/// The action that allows unregistering or renaming a repository, and managing its members.
pub const OWNER_ACTION: &str = "owner";

/// The action that, like [`OWNER_ACTION`], allows managing a repository's members.
pub const ADMIN_ACTION: &str = "admin";

/// The most candidates one [`Revisions::merged_heads`] call takes; more is Invalid.
pub const MAX_CANDIDATES: usize = 100;

/// The most patterns one [`Revisions::touched_patterns`] call takes; more, or none, is Invalid.
pub const MAX_PATH_PATTERNS: usize = 50;

/// Bytes of one path pattern; an empty or longer one is Invalid.
pub const MAX_PATH_PATTERN_BYTES: usize = 256;

/// loreserver knows no live branch of that id in that repository.
pub const UNKNOWN_BRANCH: &str = "lorehub: unknown branch";

/// The branch is live but holds no revision yet, so it has no head.
pub const NO_HEAD: &str = "lorehub: the branch has no revision";

/// Bytes of a repository name, and of a delete's `confirm_name`.
pub const MAX_NAME_BYTES: usize = 255;

/// Bytes of a repository description.
pub const MAX_DESCRIPTION_BYTES: usize = 4096;

/// Bytes of a [`User::list`] cursor; a longer one is Invalid.
pub const MAX_CURSOR_BYTES: usize = 514;

/// Bytes of a user's `Name#1234` handle, as accounts caps it; a longer one is Invalid.
pub const MAX_HANDLE_BYTES: usize = 133;

/// Bytes of a role name, as authz caps a name; a longer one is Invalid.
pub const MAX_ROLE_BYTES: usize = 64;

/// Bytes of a user id, as authz caps a principal id; an empty or longer one is Invalid.
pub const MAX_USER_ID_BYTES: usize = 64;

/// Days after which a held [`Lock`] is stale, as the admin Locks pages count it.
pub const STALE_LOCK_DAYS: u32 = 14;

/// The most ids one [`User::users`] call takes; more is Invalid [`reasons::TOO_MANY_IDS`].
pub const MAX_USER_IDS: usize = 256;
/// The most handles one [`User::reviewer_candidates`] answers.
pub const MAX_REVIEWER_CANDIDATES: usize = 100;

/// The most repositories one user pins; a further [`User::pin`] is Invalid [`reasons::PIN_LIMIT`].
pub const MAX_PINS: usize = 20;

/// The most topics a repository has; more is Invalid [`reasons::TOO_MANY_TOPICS`].
pub const MAX_TOPICS: usize = 10;

/// Bytes of a topic, all ASCII; an empty or longer one is Invalid [`reasons::MALFORMED_TOPIC`].
pub const MAX_TOPIC_BYTES: usize = 32;

/// Bytes of a [`User::public_search`] query; a longer one is Invalid [`reasons::MALFORMED_QUERY`].
pub const MAX_QUERY_BYTES: usize = 256;

/// The most rows one [`User::activity`] page holds; a larger `limit` is clamped to it.
pub const MAX_ACTIVITY_LIMIT: u32 = 50;

/// [`ActivityEvent::kind`] of a head change on a known branch.
pub const ACTIVITY_PUSHED: &str = "pushed";
/// [`ActivityEvent::kind`] of a branch seen for the first time.
pub const ACTIVITY_BRANCH_CREATED: &str = "branch_created";
/// [`ActivityEvent::kind`] of a branch that is gone.
pub const ACTIVITY_BRANCH_DELETED: &str = "branch_deleted";

/// [`ActivityEvent::actor_kind`] of an actor accounts names as an agent.
pub const ACTOR_AGENT: &str = "agent";
/// [`ActivityEvent::actor_kind`] of an actor accounts names as a user that is not an agent.
pub const ACTOR_PERSON: &str = "person";
/// [`ActivityEvent::actor_kind`] when there is no actor, it is a service client, it is no longer a
/// user, or an accounts lookup failed.
pub const ACTOR_UNKNOWN: &str = "unknown";

/// Bytes of a branch name, as loreserver caps one (`branch::MAX_NAME_LEN` of `lore-revision`); an
/// empty or longer one is Invalid.
pub const MAX_BRANCH_NAME_BYTES: usize = 1000;

/// A repository the caller can read, with the lorehub actions it holds there and what lorehub keeps
/// about it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    /// 32 lowercase hex characters.
    pub id: String,
    pub name: String,
    /// The caller's lorehub actions on the repository, global and on it, in catalog order.
    pub actions: Vec<String>,
    /// The description given to [`User::create`] or last set by [`User::update_details`], empty when
    /// cleared; `None` when neither ever set one (a repository created by Lore's CLI or the admin
    /// page).
    pub description: Option<String>,
    /// The default branch's name as [`User::create`] made it; `None` for a repository created
    /// another way.
    pub default_branch: Option<String>,
    /// When lorehub's event bridge last heard a push on Lore's notification stream, RFC3339 in UTC;
    /// `None` before the first push it heard, and always without the bridge. A push made while
    /// the bridge's stream was down is not counted.
    pub last_push_at: Option<String>,
    /// The user id that push event named; `None` when `last_push_at` is, and always in a
    /// [`User::public_list`] row.
    pub last_push_by: Option<String>,
    /// That user's handle as accounts knows it, or the deleted-user name; `None` when
    /// `last_push_at` is, and when the accounts lookup failed.
    pub last_push_handle: Option<String>,
    /// The locks held in the repository as the bridge last saw them; `None` without the bridge.
    pub locks: Option<u32>,
    /// The topics [`User::update_details`] set, in the order given.
    #[serde(default)]
    pub topics: Vec<String>,
    /// When lorehub registered the repository, RFC3339 in UTC; `None` only from a peer older than
    /// the field.
    #[serde(default)]
    pub registered_at: Option<String>,
    /// How many users starred the repository ([`User::set_star`]), one who lost `read` since included.
    #[serde(default)]
    pub stars: u32,
    /// How many users watch the repository ([`User::set_watch`]), counted as `stars`.
    #[serde(default)]
    pub watchers: u32,
}

/// The answer of [`User::marks`]: the caller's own marks on one repository.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marks {
    pub starred: bool,
    pub watching: bool,
}

/// One page of [`User::list`]. `next` is opaque and EMPTY when the page is the last one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryPage {
    pub repositories: Vec<Repository>,
    pub next: String,
}

/// One branch event of [`User::activity`].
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

/// One page of [`User::activity`], newest first. `next` is opaque and EMPTY when the page is the
/// last one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityPage {
    pub items: Vec<ActivityEvent>,
    pub next: String,
}

/// The answer of [`User::create`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    /// 32 lowercase hex characters.
    pub id: String,
    pub name: String,
    pub visibility: Visibility,
}

/// The visibility a [`User::create`] left the repository with.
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

/// The answer of [`User::members`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Members {
    /// Ordered by handle.
    pub members: Vec<Member>,
    /// The roles the caller may give a member (those whose every action the caller holds there),
    /// presets first in catalog order, then the others by name.
    pub grantable: Vec<String>,
}

/// The answer of [`User::reviewer_candidates`]: handles only, no user id and no role.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewerCandidates {
    /// `Name#1234` handles, each once, by name ignoring case, at most [`MAX_REVIEWER_CANDIDATES`].
    pub handles: Vec<String>,
    /// True when somebody who may review could be missing: more than the cap qualify, or the
    /// repository has more role holders than one read answers.
    pub more: bool,
}

/// A user [`User::users`] found.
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

/// The answer of [`User::users`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProfiles {
    /// The users found, in no particular order; an id naming no user is left out.
    pub users: Vec<UserProfile>,
}

/// The answer of [`User::public_users`]: handles only, no user id.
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

/// One page of [`User::locks`] or [`User::my_locks`], oldest lock first, those with no
/// `locked_at` last. `next` is opaque and EMPTY when the page is the last one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockPage {
    pub locks: Vec<Lock>,
    pub next: String,
}

/// A Lore repository's branches and history, read from loreserver with lorehub's service token, and
/// the one write a peer asks for, [`Revisions::archive_branch`].
/// Wire-only: no `Identity`, no `#[http]`. Without a configured loreserver every method but
/// `public_read` is Unavailable, and so is a loreserver that cannot be reached or refuses lorehub's token.
#[rpc(prefix = "lorehub")]
#[async_trait]
pub trait Revisions: Send + Sync {
    /// The name and head of `branch` in `repository`. A malformed id is Invalid; a branch
    /// loreserver does not know or answers deleted is NotFound [`UNKNOWN_BRANCH`], one with no
    /// revision NotFound [`NO_HEAD`].
    #[retry_safe]
    async fn branch_head(&self, repository: String, branch: String) -> Result<BranchHead, Error>;

    /// Which `candidates` the history from `head` back to `stop_at` contains, as a revision or
    /// as a parent of one, merge parents included. At most [`MAX_CANDIDATES`] candidates. Every
    /// revision is 64 lowercase hex characters; an all-zero `stop_at` walks to the first revision,
    /// an all-zero `head` holds nothing. A revision loreserver does not know, or whose state does
    /// not check out, is Internal naming it, never an answer without that candidate. The walk
    /// ends once every candidate is reached, so a call whose candidates are all `head` reads no
    /// revision and answers them merged. An ancestor of `stop_at` is outside the asked range: it
    /// may be reported (reached through a merge parent) or not. With an all-zero `stop_at` and one
    /// candidate the walk reads only revisions numbered above the candidate's, so asking whether an
    /// old history holds a recent revision is cheap; that walk goes ten times as far before it answers truncated. A walk that runs past its deadline
    /// (a slow loreserver) is Unavailable, never a truncated answer.
    #[retry_safe]
    async fn merged_heads(
        &self,
        repository: String,
        head: String,
        stop_at: String,
        candidates: Vec<String>,
    ) -> Result<MergedHeads, Error>;

    /// The default branch of `repository` as loreserver's `RepositoryGet` answers it; `None` when
    /// loreserver knows no such repository or names no default branch (an empty or all-zero id). A
    /// malformed id is Invalid; a default branch id that is not 16 bytes is Internal.
    #[retry_safe]
    async fn default_branch(&self, repository: String) -> Result<Option<DefaultBranch>, Error>;

    /// Whether lorehub's anonymous client (`LOREHUB_PUBLIC_CLIENT_ID`) holds `read` on the granted
    /// repository `repository`: `false` with no anonymous client configured, for an id with no
    /// granted row, or without that action. A malformed id is Invalid; an unreachable authz is
    /// Unavailable, never `true`. Needs no loreserver.
    #[retry_safe]
    async fn public_read(&self, repository: String) -> Result<bool, Error>;

    /// Which `patterns` a merge of `source_head` into `target_head` touches: per pattern, whether a
    /// path the source changed matches it. When both moved since their merge base, the source's
    /// changes are read from that base; otherwise they are the difference between the two heads,
    /// which for a source the target already holds can name too much, never too little.
    ///
    /// The patterns are repository paths in the syntax of `shared/path-patterns`, matched ignoring case;
    /// none, more than [`MAX_PATH_PATTERNS`], one over [`MAX_PATH_PATTERN_BYTES`] or one that is no
    /// pattern is Invalid, as is a malformed id or an all-zero head. Both paths of a move count. A
    /// renamed or deleted folder touches every pattern that could match something below it. So
    /// does a changed link for what lies below its mount, besides its mount path; links and
    /// entries below a mount do not count by themselves.
    ///
    /// The whole diff is read or the call fails: a stream that breaks, or one that takes over 45
    /// seconds, is Unavailable; a head loreserver does not know and an answer lorehub cannot read are
    /// Internal. It is **never NotFound**, so a NotFound here is a lorehub without this method
    /// and says nothing about the patterns.
    #[retry_safe]
    async fn touched_patterns(
        &self,
        repository: String,
        target_head: String,
        source_head: String,
        patterns: Vec<String>,
    ) -> Result<TouchedPatterns, Error>;

    /// Archives `branch` of `repository` on loreserver, Lore's branch delete: the revisions stay and
    /// `lore branch create --id` brings it back under its id. It runs as lorehub's service client.
    ///
    /// **Checks no permission.** The caller owes the check that whoever asks holds `write` on the
    /// repository, and any rule of its own; lorehub names no user in the branch's deletion, so
    /// the caller records who asked too.
    ///
    /// lorehub reads the branch, the default branch and the branch's locks from loreserver, then
    /// deletes: loreserver itself refuses only a protected and the default branch. A push or a lock
    /// between the read and the delete is not refused; [`ArchiveOutcome::Archived`] shows the push.
    ///
    /// Invalid is a malformed id or `expected_head` (64 lowercase hex characters, not all zero) and
    /// Internal a head or a default branch id of loreserver's that is none: both archived nothing. **Unavailable
    /// leaves it open**: loreserver may have been asked and its answer lost, and loreserver ends a
    /// delete it started, so never tell anyone that nothing was deleted. Asking again with the same
    /// arguments is safe: it answers `AlreadyArchived` when the first call went through.
    async fn archive_branch(
        &self,
        repository: String,
        branch: String,
        expected_head: String,
    ) -> Result<ArchiveOutcome, Error>;
}

/// Makes merge revisions on loreserver with the repository token of the person who asked, never
/// with lorehub's service token, so loreserver decides what that person may do.
/// Wire-only: no `Identity`, no `#[http]`. Neither method is repeated by the edge.
///
/// The token has to be a user token of `person` for Lore's audience; it is used for the call alone,
/// never stored and in no error or log line. A malformed or oversized field is Invalid, before
/// anything is read. Neither method asks authz or knows of merge requests: the caller owes every rule
/// of its own.
#[rpc(prefix = "lorehub")]
#[async_trait]
pub trait Merges: Send + Sync {
    /// Builds the merge of a source branch into the head its target branch has now and uploads it to
    /// loreserver, where no branch holds it: nobody sees it until [`Merges::push_merge`]. It ends within
    /// [`MERGE_BUILD_SECS`]. Building again is safe and makes another revision.
    async fn build_merge(&self, merge: BuildMerge) -> Result<BuildOutcome, Error>;

    /// Moves the target branch to exactly the revision a build answered, never forced. It looks for
    /// foreign locks right before; one taken after that is not seen.
    ///
    /// An error is Invalid when nothing was sent, and NotFound only from a lorehub without the
    /// method; **any other error leaves it open** whether the push lands, like
    /// [`PushOutcome::Unanswered`].
    async fn push_merge(&self, push: PushMerge) -> Result<PushOutcome, Error>;
}

/// The client-facing repository capability. Every op is `POST` with its arguments in the body,
/// and every op but `public_list`, `public_search`, `public_locks` and `public_users` needs a user identity. Without a configured
/// loreserver, `create`, `delete`, `protect`, `locks`, `public_locks` and `my_locks` are Unavailable; `list`, `public_list`, `public_search`,
/// the member ops, `update_details`, `set_visibility`, `users` and `public_users` need none.
#[rpc(prefix = "lorehub")]
#[async_trait]
pub trait User: Send + Sync {
    /// One page of the granted repositories the caller can read, each with the caller's actions
    /// there and the fields of [`Repository`] lorehub keeps in its own tables, read in one query; the
    /// last pusher's handle comes from one accounts lookup per page; when that lookup fails the
    /// page still answers, every `last_push_handle` `None`.
    /// An empty `cursor` starts at the first page; `limit` 0 is Invalid, a larger one is clamped
    /// to 100.
    #[http(verb = "POST", path = "/lorehub/repositories/list", auth = "user", success = 200)]
    #[retry_safe]
    async fn list(&self, identity: Identity, cursor: String, limit: u32) -> Result<RepositoryPage, Error>;

    /// One page of the granted repositories anyone may read without signing in: those on which
    /// lorehub's anonymous client (`LOREHUB_PUBLIC_CLIENT_ID`) holds `read`, with the fields and the
    /// paging of [`User::list`]; `actions` is empty and `last_push_by` `None` in every row, so a
    /// visitor sees the pusher's handle, never the user id. Needs no identity, only the gateway's
    /// API key. With no anonymous client configured the page is empty.
    #[http(
        verb = "POST",
        path = "/lorehub/public/repositories/list",
        auth = "none",
        success = 200
    )]
    #[retry_safe]
    async fn public_list(&self, cursor: String, limit: u32) -> Result<RepositoryPage, Error>;

    /// One page of the repositories [`User::public_list`] lists that match, asked from authz on
    /// every call, with its fields: the latest push first, those never pushed last. `query` matches a
    /// part of the name, the stored description or a topic, ignoring case, every character taken
    /// literally; `topic` is one whole topic. A repository matches both; an empty one matches all.
    /// A `query` over [`MAX_QUERY_BYTES`] or holding a NUL is Invalid [`reasons::MALFORMED_QUERY`],
    /// a `topic` [`User::update_details`] would refuse Invalid [`reasons::MALFORMED_TOPIC`]. An
    /// empty `cursor` starts at the first page; a `next` belongs to the `query` and `topic` that
    /// answered it. `limit` 0 is Invalid, a larger one is clamped to 100. Needs no identity, only the
    /// gateway's API key. With no anonymous client configured the page is empty.
    #[http(
        verb = "POST",
        path = "/lorehub/public/repositories/search",
        auth = "none",
        success = 200
    )]
    #[retry_safe]
    async fn public_search(
        &self,
        query: String,
        topic: String,
        cursor: String,
        limit: u32,
    ) -> Result<RepositoryPage, Error>;

    /// Creates a repository on loreserver with a default branch `main`; the caller needs lorehub's
    /// global `create-repo` (else Forbidden) and becomes its creator. `public` also makes it
    /// readable without signing in; with no anonymous client configured `public` is Invalid and
    /// nothing is created. A name loreserver already holds is Conflict, one it refuses Invalid
    /// [`reasons::MALFORMED_NAME`]. The repository exists once this answers, whatever its
    /// [`Visibility`].
    #[http(verb = "POST", path = "/lorehub/repositories", auth = "user", success = 201)]
    async fn create(
        &self,
        identity: Identity,
        name: String,
        description: String,
        public: bool,
    ) -> Result<Created, Error>;

    /// Deletes `repository` on loreserver; the caller needs `owner` there (else Forbidden) and
    /// `confirm_name` must be its name (else Invalid). A repository the caller cannot read is
    /// NotFound; an id loreserver refuses is Invalid [`reasons::MALFORMED_ID`].
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/delete",
        auth = "user",
        success = 204,
        path_args(repository = "id")
    )]
    async fn delete(&self, identity: Identity, repository: String, confirm_name: String) -> Result<(), Error>;

    /// The users holding a role on `repository`, and the roles the caller may give. The caller
    /// needs `admin` or `owner` there (else Forbidden); a repository the caller cannot read is
    /// NotFound. A role is given, changed or removed only by a caller holding every action of it
    /// there, global actions included.
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/members/list",
        auth = "user",
        success = 200,
        path_args(repository = "id")
    )]
    #[retry_safe]
    async fn members(&self, identity: Identity, repository: String) -> Result<Members, Error>;

    /// The other users who may review a merge request in `repository`: those holding `write` or
    /// `review` there through a role on it. A user with a global role alone is not listed, though
    /// they may review too, nor is one accounts no longer knows. The caller needs `write` (else
    /// Forbidden); a repository the caller cannot read is NotFound. Reads one page of role holders,
    /// so [`ReviewerCandidates::more`] may be set with few handles. Needs no loreserver.
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/reviewer-candidates/list",
        auth = "user",
        success = 200,
        path_args(repository = "id")
    )]
    #[retry_safe]
    async fn reviewer_candidates(&self, identity: Identity, repository: String) -> Result<ReviewerCandidates, Error>;

    /// Gives the user whose handle is `handle` the role `role` on `repository`, under the
    /// rules of [`User::members`]. A role with an action the caller does not hold there is
    /// Forbidden; an unknown handle, or a role that cannot be given on a repository, is Invalid; a
    /// user who already holds a role there is Conflict.
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/members",
        auth = "user",
        success = 201,
        path_args(repository = "id")
    )]
    async fn add_member(
        &self,
        identity: Identity,
        repository: String,
        handle: String,
        role: String,
    ) -> Result<Member, Error>;

    /// Changes the role of `user` (a user id [`User::members`] answered) on `repository`
    /// from `shown_role` to `role`, under the rules of [`User::add_member`] for `role`. The
    /// caller also needs every action of the member's current role (else Forbidden). A member
    /// whose role is no longer `shown_role`, or a user holding no role there, is Conflict asking
    /// for a reload; taking `owner` from the repository's last user holding it is Conflict
    /// (service clients holding `owner` do not count). `role` equal to `shown_role` writes
    /// nothing.
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/members/change",
        auth = "user",
        success = 200,
        path_args(repository = "id")
    )]
    async fn change_member(
        &self,
        identity: Identity,
        repository: String,
        user: String,
        role: String,
        shown_role: String,
    ) -> Result<Member, Error>;

    /// Takes the role `shown_role` of `user` on `repository` away, under the member rules of
    /// [`User::change_member`]; removing the repository's last user holding `owner` is
    /// Conflict (the repository is deleted instead).
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/members/remove",
        auth = "user",
        success = 204,
        path_args(repository = "id")
    )]
    async fn remove_member(
        &self,
        identity: Identity,
        repository: String,
        user: String,
        shown_role: String,
    ) -> Result<(), Error>;

    /// Sets the description and the topics of `repository` together. The caller needs `admin` or
    /// `owner` there, global actions included (else Forbidden [`reasons::MAY_NOT_EDIT_DETAILS`]); a
    /// repository the caller cannot read is NotFound. `shown_description` and `shown_topics` are
    /// the [`Repository`] fields the edit was made over, `None` for a description never set: when
    /// the stored ones differ the answer is Conflict [`reasons::DETAILS_CHANGED`] and nothing is
    /// written. Line endings become LF, in the description written and in the comparison. A
    /// description over [`MAX_DESCRIPTION_BYTES`] after that, or holding a NUL, is Invalid
    /// [`reasons::MALFORMED_DESCRIPTION`]. A topic is 1 to [`MAX_TOPIC_BYTES`] letters `a` to `z`,
    /// digits and `-`, no `-` first or last, else Invalid [`reasons::MALFORMED_TOPIC`]; upper case is
    /// lowered and a repeat dropped, and more than [`MAX_TOPICS`] left is Invalid
    /// [`reasons::TOO_MANY_TOPICS`]. The shown values meet the same limits. Needs no loreserver, and
    /// loreserver's own description is not changed.
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/details",
        auth = "user",
        success = 204,
        path_args(repository = "id")
    )]
    async fn update_details(
        &self,
        identity: Identity,
        repository: String,
        description: String,
        topics: Vec<String>,
        shown_description: Option<String>,
        shown_topics: Vec<String>,
    ) -> Result<(), Error>;

    /// Protects (`protected`) or unprotects the branch named `branch` of `repository` on
    /// loreserver; the caller needs `set-protected` there, global actions included (else
    /// Forbidden). A repository the caller cannot read is NotFound; a name no branch has, or
    /// several branches have, is Invalid ([`reasons::NO_SUCH_BRANCH`], [`reasons::SEVERAL_BRANCHES`]),
    /// and an id loreserver refuses is Invalid [`reasons::MALFORMED_ID`]. loreserver reports no
    /// state back, so the answer is bare success.
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/protect",
        auth = "user",
        success = 204,
        path_args(repository = "id")
    )]
    async fn protect(
        &self,
        identity: Identity,
        repository: String,
        branch: String,
        protected: bool,
    ) -> Result<(), Error>;

    /// Makes `repository` public (`public`) or private: the anonymous client of
    /// `LOREHUB_PUBLIC_CLIENT_ID` gains or loses the `public-viewer` role there. The caller needs
    /// `owner` there, global actions included (else Forbidden); a repository the caller cannot
    /// read is NotFound. `shown_public` is the visibility the caller saw: `public` equal to it is
    /// Invalid, and a visibility changed since is Conflict. Making public is Invalid while
    /// `public-viewer` is missing ([`reasons::PUBLIC_ROLE_MISSING`]) or holds more than read and
    /// presign ([`reasons::PUBLIC_ROLE_TOO_BROAD`]), and both are Invalid with no anonymous client
    /// configured. Needs no loreserver.
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/visibility",
        auth = "user",
        success = 204,
        path_args(repository = "id")
    )]
    async fn set_visibility(
        &self,
        identity: Identity,
        repository: String,
        public: bool,
        shown_public: bool,
    ) -> Result<(), Error>;

    /// One page of the locks held in `repository`, as lorehub's event bridge last saw them; `branch`
    /// empty is every branch, else the live branches of that name only. A repository the caller
    /// cannot read is NotFound; a `branch` over [`MAX_BRANCH_NAME_BYTES`] or holding a NUL is
    /// Invalid [`reasons::MALFORMED_BRANCH`]. Each owner's handle comes from one accounts lookup
    /// per page; when it fails the page still answers, every `owner_handle` empty. Without the
    /// bridge (`LORE_GRPC_URL` unset) lorehub holds no locks, so the op answers Unavailable rather
    /// than an empty page. An empty `cursor` starts at the first page; `limit` 0 is Invalid, a
    /// larger one is clamped to 100.
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/locks/list",
        auth = "user",
        success = 200,
        path_args(repository = "id")
    )]
    #[retry_safe]
    async fn locks(
        &self,
        identity: Identity,
        repository: String,
        branch: String,
        cursor: String,
        limit: u32,
    ) -> Result<LockPage, Error>;

    /// One page of the locks the caller holds, in the repositories the caller can read, with the
    /// fields, order, paging and Unavailable of [`User::locks`].
    #[http(verb = "POST", path = "/lorehub/my-locks/list", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_locks(&self, identity: Identity, cursor: String, limit: u32) -> Result<LockPage, Error>;

    /// [`User::locks`] for anyone who may read `repository` without signing in: lorehub's anonymous
    /// client (`LOREHUB_PUBLIC_CLIENT_ID`) must hold `read` there, else NotFound, as it is with no
    /// anonymous client configured. Needs no identity, only the gateway's API key. Each lock's
    /// `owner_id` is empty: a signed-out reader gets the owner's handle, never the user id.
    #[http(
        verb = "POST",
        path = "/lorehub/public/repositories/{id}/locks/list",
        auth = "none",
        success = 200,
        path_args(repository = "id")
    )]
    #[retry_safe]
    async fn public_locks(
        &self,
        repository: String,
        branch: String,
        cursor: String,
        limit: u32,
    ) -> Result<LockPage, Error>;

    /// The users `ids` names, from one accounts lookup: a reader of `repository` names the
    /// people in its history. An id naming no user is left out. A repository the caller cannot
    /// read is NotFound; more than [`MAX_USER_IDS`] ids is Invalid [`reasons::TOO_MANY_IDS`], an
    /// empty id or one over [`MAX_USER_ID_BYTES`] Invalid [`reasons::MALFORMED_USER`]. A failed
    /// accounts lookup is its error (Unavailable for an unreachable accounts). Needs no loreserver.
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/users",
        auth = "user",
        success = 200,
        path_args(repository = "id")
    )]
    #[retry_safe]
    async fn users(&self, identity: Identity, repository: String, ids: Vec<String>) -> Result<UserProfiles, Error>;

    /// [`User::users`] for anyone who may read `repository` without signing in, as
    /// [`User::public_locks`]: else NotFound, as with no anonymous client configured. Answers one
    /// handle per id in the order sent, "" for an id naming no user, and never a user id; the
    /// same id checks, reasons and accounts lookup as `users`. Needs no identity and no loreserver.
    #[http(
        verb = "POST",
        path = "/lorehub/public/repositories/{id}/users",
        auth = "none",
        success = 200,
        path_args(repository = "id")
    )]
    #[retry_safe]
    async fn public_users(&self, repository: String, ids: Vec<String>) -> Result<PublicUserHandles, Error>;

    /// Pins `repository` for the caller, who must read it, else NotFound; a deleted user is
    /// NotFound too. Pinning a pinned repository is Ok. A pin beyond [`MAX_PINS`] is Invalid
    /// [`reasons::PIN_LIMIT`]; pins on repositories the caller no longer reads do not count. Needs
    /// no loreserver.
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/pin",
        auth = "user",
        success = 204,
        path_args(repository = "id")
    )]
    #[retry_safe]
    async fn pin(&self, identity: Identity, repository: String) -> Result<(), Error>;

    /// Unpins `repository` for the caller; Ok when it was not pinned. Needs no loreserver.
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/unpin",
        auth = "user",
        success = 204,
        path_args(repository = "id")
    )]
    #[retry_safe]
    async fn unpin(&self, identity: Identity, repository: String) -> Result<(), Error>;

    /// The caller's pinned repositories that it still reads, newest pin first, at most
    /// [`MAX_PINS`], with the fields of [`User::list`] but `actions` empty; `next` is always
    /// empty. Needs no loreserver.
    #[http(verb = "POST", path = "/lorehub/pins/list", auth = "user", success = 200)]
    #[retry_safe]
    async fn pinned(&self, identity: Identity) -> Result<RepositoryPage, Error>;

    /// Stars (`starred`) `repository` for the caller or takes the star back; Ok when it already is as
    /// asked. Starring needs `read` there, the caller's own or that of lorehub's anonymous client
    /// (a public repository), else NotFound, as for a deleted user; taking it back never does.
    /// Needs no loreserver.
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/star",
        auth = "user",
        success = 204,
        path_args(repository = "id")
    )]
    #[retry_safe]
    async fn set_star(&self, identity: Identity, repository: String, starred: bool) -> Result<(), Error>;

    /// Watches (`watching`) `repository` for the caller or stops, under the rules of
    /// [`User::set_star`].
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/watch",
        auth = "user",
        success = 204,
        path_args(repository = "id")
    )]
    #[retry_safe]
    async fn set_watch(&self, identity: Identity, repository: String, watching: bool) -> Result<(), Error>;

    /// Whether the caller starred and watches `repository`, which the caller must read as for
    /// [`User::set_star`], else NotFound. Needs no loreserver.
    #[http(
        verb = "POST",
        path = "/lorehub/repositories/{id}/marks",
        auth = "user",
        success = 200,
        path_args(repository = "id")
    )]
    #[retry_safe]
    async fn marks(&self, identity: Identity, repository: String) -> Result<Marks, Error>;

    /// The branch events (pushes, created and deleted branches) of the registered repositories the
    /// caller reads now, newest first, from `cursor` (empty for the first page). `limit` 0 is
    /// Invalid, over [`MAX_ACTIVITY_LIMIT`] is clamped; a malformed cursor is Invalid. Each actor
    /// is labelled from accounts once per page; a failed lookup labels it [`ACTOR_UNKNOWN`] and
    /// never fails the page. Needs no loreserver.
    #[http(verb = "POST", path = "/lorehub/activity", auth = "user", success = 200)]
    #[retry_safe]
    async fn activity(&self, identity: Identity, cursor: String, limit: u32) -> Result<ActivityPage, Error>;
}

#[cfg(test)]
mod tests {
    use super::*;

    // Callers match on these exact values; a change is a contract break.
    #[test]
    fn contract_constants_are_pinned() {
        assert_eq!(NO_HEAD, "lorehub: the branch has no revision");
        assert_eq!(UNKNOWN_BRANCH, "lorehub: unknown branch");
        assert_eq!(MAX_CANDIDATES, 100);
        assert_eq!((MAX_PATH_PATTERNS, MAX_PATH_PATTERN_BYTES), (50, 256));
        assert_eq!(AUTHZ_KIND, "lorehub");
        assert_eq!(READ_ACTION, "read");
        assert_eq!(OWNER_ACTION, "owner");
        assert_eq!(ADMIN_ACTION, "admin");
        assert_eq!(MAX_NAME_BYTES, 255);
        assert_eq!(MAX_DESCRIPTION_BYTES, 4096);
        assert_eq!(MAX_CURSOR_BYTES, 514);
        assert_eq!(MAX_HANDLE_BYTES, 133);
        assert_eq!(MAX_ROLE_BYTES, 64);
        assert_eq!(MAX_USER_ID_BYTES, 64);
        assert_eq!(MAX_BRANCH_NAME_BYTES, 1000);
        assert_eq!(STALE_LOCK_DAYS, 14);
        assert_eq!(MAX_USER_IDS, 256);
        assert_eq!(MAX_REVIEWER_CANDIDATES, 100);
        assert_eq!(MAX_PINS, 20);
        assert_eq!((MAX_TOPICS, MAX_TOPIC_BYTES, MAX_QUERY_BYTES), (10, 32, 256));
        assert!(reasons::TOO_MANY_TOPICS.contains(&MAX_TOPICS.to_string()));
        assert_eq!(MAX_ACTIVITY_LIMIT, 50);
        assert_eq!(
            [ACTIVITY_PUSHED, ACTIVITY_BRANCH_CREATED, ACTIVITY_BRANCH_DELETED],
            ["pushed", "branch_created", "branch_deleted"]
        );
        assert_eq!(
            [ACTOR_AGENT, ACTOR_PERSON, ACTOR_UNKNOWN],
            ["agent", "person", "unknown"]
        );
        assert!(reasons::PIN_LIMIT.contains(&MAX_PINS.to_string()));
    }

    /// A peer older than `topics`, `registered_at`, `stars` and `watchers` sends a row without them.
    #[test]
    fn a_repository_row_parses_without_the_added_fields() {
        let old = serde_json::json!({
            "id": "a", "name": "games/old", "actions": ["read"], "description": "d", "default_branch": "main",
            "last_push_at": null, "last_push_by": null, "last_push_handle": null, "locks": 1
        });
        let row: Repository = serde_json::from_value(old).unwrap();
        assert_eq!((row.topics, row.registered_at), (Vec::<String>::new(), None));
        assert_eq!((row.stars, row.watchers), (0, 0));
        assert_eq!((row.name.as_str(), row.locks), ("games/old", Some(1)));
    }

    #[test]
    fn a_resource_id_names_exactly_one_repository() {
        let id = "0123456789abcdef0123456789abcdef";
        let resource = repository_resource_id(id).unwrap();
        assert_eq!(resource, format!("urc-{id}"));
        assert_eq!(resource.len(), RESOURCE_ID_BYTES);
        assert!(is_repository_resource_id(&resource));
        for bad in [
            "",
            "*",
            &id[1..],
            &id.to_uppercase(),
            &format!("{id}0"),
            &format!("é{}", &id[2..]),
        ] {
            assert_eq!(repository_resource_id(bad), None, "{bad}");
            assert!(!is_repository_resource_id(&format!("urc-{bad}")), "{bad}");
        }
        for bad in [id, &format!(" {resource}"), &format!("URC-{id}")] {
            assert!(!is_repository_resource_id(bad), "{bad}");
        }
    }

    #[test]
    fn an_archive_outcome_is_pinned_on_the_wire() {
        let refused = |refusal| serde_json::to_value(ArchiveOutcome::Refused(refusal)).unwrap();
        assert_eq!(
            serde_json::to_value(ArchiveOutcome::Archived {
                name: "topic".into(),
                head: Some("ab".into())
            })
            .unwrap(),
            serde_json::json!({"archived": {"name": "topic", "head": "ab"}})
        );
        assert_eq!(
            serde_json::to_value(ArchiveOutcome::AlreadyArchived {
                name: "topic".into(),
                head: None
            })
            .unwrap(),
            serde_json::json!({"already_archived": {"name": "topic", "head": null}})
        );
        assert_eq!(
            refused(ArchiveRefusal::HeadMoved { head: "cd".into() }),
            serde_json::json!({"refused": {"head_moved": {"head": "cd"}}})
        );
        for (refusal, wire) in [
            (ArchiveRefusal::UnknownBranch, "unknown_branch"),
            (ArchiveRefusal::DefaultBranch, "default_branch"),
            (ArchiveRefusal::NoHead, "no_head"),
            (ArchiveRefusal::Locked, "locked"),
            (ArchiveRefusal::Protected, "protected"),
            (ArchiveRefusal::NotSetUp, "not_set_up"),
            (ArchiveRefusal::ByServer, "by_server"),
        ] {
            assert_eq!(refused(refusal), serde_json::json!({ "refused": wire }));
        }
    }

    #[test]
    fn a_created_visibility_is_snake_case_on_the_wire() {
        let wire =
            [Visibility::Public, Visibility::Private, Visibility::Unknown].map(|v| serde_json::to_value(v).unwrap());
        assert_eq!(wire, ["public", "private", "unknown"]);
    }
}
