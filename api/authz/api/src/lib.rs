//! `authzapi` — the authz module's PURE, transport-free contract: the principal and answer
//! types, the input caps, the error message constants and three wire-only capabilities under
//! the `authz` prefix. `#[rpc]` generates each trait's transport-free surface into a child
//! `<snake>_rpc` module; the edge-dependent glue lives in the sibling `authzrpc`, so THIS
//! crate never depends on `edge`.
//!
//! The three traits share the `authz` prefix, so their method names are distinct: a wire
//! method is `authz.<lowerCamel>` and `edge::Server` panics on a duplicate registration.
//!
//! Every op is wire-only (no `Identity`, no `#[http]`): authz answers trusted peers, never a
//! player. A consumer declares its resource kinds, writes grants as its own resources come and
//! go, and asks what a principal may do.
//!
//! Errors are `opsapi::Error`. Each domain NotFound or Conflict carries one of the message
//! constants below, so a caller tells it apart from the edge's unknown-method NotFound by
//! comparing `msg`. A Directory outage while checking a player is Unavailable, never
//! [`UNKNOWN_PLAYER`].

use async_trait::async_trait;
use opsapi::Error;
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// Bytes of a kind, owner, action or role name: ASCII `[a-z0-9][a-z0-9._-]*`.
pub const MAX_NAME_BYTES: usize = 64;
/// Bytes of a resource id: any non-empty UTF-8 without control characters.
pub const MAX_RESOURCE_BYTES: usize = 256;
/// Bytes of a [`Principal::id`].
pub const MAX_PRINCIPAL_ID_BYTES: usize = 64;
/// Actions in one `declare_kind`, which may not repeat an action.
pub const MAX_ACTIONS: usize = 64;
/// The recommended `limit` for a paged query.
pub const DEFAULT_PAGE_LIMIT: u32 = 100;
/// The largest page a paged query answers; a larger `limit` is clamped to it, 0 is Invalid.
pub const MAX_PAGE_LIMIT: u32 = 500;
/// Bytes of a paging cursor.
pub const MAX_CURSOR_BYTES: usize = 512;

/// The role the first `declare_kind` creates for the kind and sets as its creator role. It is
/// a `full_catalog` role: it holds every action of the kind's current catalog.
pub const CREATOR_ROLE: &str = "creator";

/// NotFound: the kind was never declared.
pub const UNKNOWN_KIND: &str = "authz: unknown kind";
/// Conflict: the kind is declared by another owner.
pub const KIND_OWNED_ELSEWHERE: &str = "authz: kind owned elsewhere";
/// NotFound: the kind has no role of that name.
pub const UNKNOWN_ROLE: &str = "authz: unknown role";
/// Invalid: a `User` principal's id is not a player uuid.
pub const MALFORMED_PLAYER_ID: &str = "authz: malformed player id";
/// Conflict: the resource was dropped; its id is never reusable.
pub const RESOURCE_DROPPED: &str = "authz: resource dropped";
/// Invalid: an edit of a `full_catalog` role, whose actions are the kind's whole current catalog.
pub const FULL_CATALOG_ROLE: &str = "authz: full catalog role";
/// Invalid: the action is outside the kind's current catalog.
pub const UNKNOWN_ACTION: &str = "authz: unknown action";
/// NotFound: the Directory knows no player with that id.
pub const UNKNOWN_PLAYER: &str = "authz: unknown player";
/// Conflict: the player was deleted.
pub const PLAYER_DELETED: &str = "authz: player deleted";
/// Invalid: a write names a `Client` principal; service-client principals are not accepted yet.
pub const CLIENT_PRINCIPALS_NOT_YET: &str = "authz: client principals not yet";

/// What a principal is: a player or a service client.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PrincipalKind {
    User,
    Client,
}

/// Who holds a role. A `User` id is a player uuid, parsed and stored in canonical form
/// (lowercase, hyphenated), so two spellings of one uuid are one principal; anything else is
/// Invalid [`MALFORMED_PLAYER_ID`]. A `Client` id is stored as given.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Principal {
    pub kind: PrincipalKind,
    pub id: String,
}

/// The actions a principal holds on a kind: through its global role, and through its role on
/// the asked resource (empty when no resource was asked). Each list holds only actions of the
/// kind's current catalog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actions {
    pub global: Vec<String>,
    pub resource: Vec<String>,
}

/// The resources of a kind on which a principal holds an action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Resources {
    /// Every resource of the kind: the principal's global role holds the action.
    All,
    /// These resources, ordered by resource id; `next` is the cursor of the following page, `None` on
    /// the last one.
    Only {
        resources: Vec<String>,
        next: Option<String>,
    },
}

/// One role a principal holds: on a resource (`global` false) or on the whole kind (`global`
/// true).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    pub principal: Principal,
    pub role: String,
    pub global: bool,
}

/// One page of holders; `next` is the cursor of the following page, `None` on the last one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldersPage {
    pub holders: Vec<Holder>,
    pub next: Option<String>,
}

/// The catalog of resource kinds: each kind has one owner and a set of actions.
#[rpc(prefix = "authz")]
#[async_trait]
pub trait AuthzCatalog: Send + Sync {
    /// Declares `kind` for `owner` with the action set `actions`. The first declaration
    /// creates the kind, its [`CREATOR_ROLE`] and makes that its creator role, in one
    /// transaction. A later declaration by the same owner replaces the action set: roles keep
    /// their stored actions and every answer is filtered by the current catalog. An unchanged
    /// set changes nothing, so a consumer redeclares on every boot. Another owner gets
    /// Conflict [`KIND_OWNED_ELSEWHERE`]. Names over [`MAX_NAME_BYTES`] or outside the name
    /// vocabulary, more than [`MAX_ACTIONS`] actions or a repeated action are Invalid.
    #[retry_safe]
    async fn declare_kind(
        &self,
        kind: String,
        owner: String,
        actions: Vec<String>,
    ) -> Result<(), Error>;
}

/// Grant writes. Each op is an idempotent upsert or delete: a replay gives the same answer and
/// leaves the same state. A write naming a `Client` principal is Invalid
/// [`CLIENT_PRINCIPALS_NOT_YET`]. An undeclared kind is NotFound [`UNKNOWN_KIND`]. `grant` and
/// `grant_creator` on a `User` principal ask the Directory for the player first, before the
/// kind is checked: a player it does not know is NotFound [`UNKNOWN_PLAYER`] and an outage is
/// Unavailable, even when the kind is undeclared. A player authz has
/// recorded as deleted is Conflict [`PLAYER_DELETED`], checked inside the write's transaction.
#[rpc(prefix = "authz")]
#[async_trait]
pub trait AuthzWrite: Send + Sync {
    /// Gives `principal` the role `role` on `resource`, replacing the role it held there. A
    /// player the Directory does not know is NotFound [`UNKNOWN_PLAYER`] (an outage is
    /// Unavailable), checked before the kind; then an undeclared kind is NotFound
    /// [`UNKNOWN_KIND`] and a role the kind lacks is NotFound [`UNKNOWN_ROLE`]. A deleted player
    /// is Conflict [`PLAYER_DELETED`]. A dropped resource is Conflict
    /// [`RESOURCE_DROPPED`]: a resource id is never reusable, so a consumer that re-creates a
    /// resource gives it a new id.
    #[retry_safe]
    async fn grant(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        role: String,
    ) -> Result<(), Error>;

    /// Removes `principal`'s role on `resource`; removing an absent grant is Ok. An undeclared
    /// kind is NotFound [`UNKNOWN_KIND`]. It asks the Directory nothing.
    #[retry_safe]
    async fn revoke(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
    ) -> Result<(), Error>;

    /// Gives `principal` the kind's creator role on `resource`, as [`AuthzWrite::grant`] does
    /// with that role, with the same answers: the Directory check runs first, so an unknown
    /// player is NotFound [`UNKNOWN_PLAYER`] (an outage Unavailable) before an undeclared kind is
    /// NotFound [`UNKNOWN_KIND`].
    #[retry_safe]
    async fn grant_creator(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
    ) -> Result<(), Error>;

    /// Deletes every grant on `resource` and marks it dropped, in one transaction, under the
    /// lock a grant on it takes, so no grant on it survives or follows the drop. The id is
    /// never reusable: a later grant on it is Conflict [`RESOURCE_DROPPED`]. Dropping it again
    /// is Ok. An undeclared kind is NotFound [`UNKNOWN_KIND`].
    #[retry_safe]
    async fn drop_resource(&self, kind: String, resource: String) -> Result<(), Error>;
}

/// Questions about grants. A `Client` principal holds nothing yet, so a query for one answers
/// empty. A paged query takes a
/// `limit` (0 is Invalid, over [`MAX_PAGE_LIMIT`] is clamped) and the `next` cursor of the
/// previous page; a malformed cursor or one over [`MAX_CURSOR_BYTES`] is Invalid.
#[rpc(prefix = "authz")]
#[async_trait]
pub trait AuthzQuery: Send + Sync {
    /// The actions `principal` holds on `kind` through its global role and, with a
    /// `resource`, through its role on that resource. An undeclared kind is NotFound
    /// [`UNKNOWN_KIND`].
    #[retry_safe]
    async fn actions(
        &self,
        principal: Principal,
        kind: String,
        resource: Option<String>,
    ) -> Result<Actions, Error>;

    /// The resources of `kind` on which `principal` holds `action`: [`Resources::All`] when
    /// its global role holds it, else one page of resources. An action outside the kind's
    /// catalog is Invalid [`UNKNOWN_ACTION`].
    #[retry_safe]
    async fn resources_for(
        &self,
        principal: Principal,
        kind: String,
        action: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<Resources, Error>;

    /// One page of the grants on `resource`, ordered by principal kind, then id. A deleted
    /// player is left out.
    #[retry_safe]
    async fn holders(
        &self,
        kind: String,
        resource: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<HoldersPage, Error>;

    /// One page of every role held on `kind`: one row per principal, role and scope, so a
    /// principal holding a role globally and on some resources gets a `global` row and one
    /// resource row. Ordered by principal kind, id, global rows first, then role. A deleted
    /// player is left out.
    #[retry_safe]
    async fn holders_of_kind(
        &self,
        kind: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<HoldersPage, Error>;
}

#[cfg(test)]
mod tests;
