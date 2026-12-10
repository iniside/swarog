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
//! A module that serves its resources from a resource server of its own declares it on its
//! kind ([`AuthzCatalog::declare_resource_server`]); a token issuer asks
//! [`AuthzQuery::resource_access`] which server takes a resource and what a token for it carries,
//! or [`AuthzQuery::audience_access`] what a token for every resource of an audience carries.
//!
//! Errors are `opsapi::Error`. Each domain NotFound or Conflict carries one of the message
//! constants below, so a caller tells it apart from the edge's unknown-method NotFound by
//! comparing `msg`. A Directory outage while checking a player is Unavailable, never
//! [`UNKNOWN_PLAYER`].

use std::collections::BTreeSet;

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
/// Roles in one [`AuthzCatalog::declare_roles`], which may not repeat a name.
pub const MAX_ROLE_DECLS: usize = 64;
/// The recommended `limit` for a paged query.
pub const DEFAULT_PAGE_LIMIT: u32 = 100;
/// The largest page a paged query answers; a larger `limit` is clamped to it, 0 is Invalid.
pub const MAX_PAGE_LIMIT: u32 = 500;
/// Bytes of a paging cursor.
pub const MAX_CURSOR_BYTES: usize = 512;

/// Stands for the resource id in a [`ResourceServer`]'s `resource_template` and
/// `resource_id_template`.
pub const RESOURCE_ID_PLACEHOLDER: &str = "{id}";
/// Bytes of a resource id a [`ResourceServer`] serves: lowercase hex, at least one digit. Also the
/// bound of [`ResourceServer::resource_wildcard`], which stands in for any such id.
pub const MAX_RESOURCE_ID_BYTES: usize = 64;

/// A resource id is 1 to [`MAX_RESOURCE_ID_BYTES`] of the bytes this accepts: `0-9` and `a-f`.
pub fn is_resource_id_digit(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'a'..=b'f')
}

/// Bytes of [`ResourceServer::audience`].
pub const MAX_RESOURCE_AUDIENCE_BYTES: usize = 256;
/// Bytes of [`ResourceServer::resource_template`].
pub const MAX_RESOURCE_TEMPLATE_BYTES: usize = 256;
/// Bytes of [`ResourceServer::resource_id_template`].
pub const MAX_RESOURCE_ID_TEMPLATE_BYTES: usize = 128;
/// Bytes of the `resource` [`AuthzQuery::resource_access`] takes: the longest template with the
/// longest id in place of its placeholder.
pub const MAX_RESOURCE_URL_BYTES: usize =
    MAX_RESOURCE_TEMPLATE_BYTES - RESOURCE_ID_PLACEHOLDER.len() + MAX_RESOURCE_ID_BYTES;
/// Bytes of the `serde_json` form of one [`ResourceGrant`]. A [`ResourceServer`] whose longest
/// grant (an id of [`MAX_RESOURCE_ID_BYTES`] and every action) is longer is Invalid; lore's
/// longest grant (`urc-{id}`, eight actions) is 182 bytes.
pub const MAX_RESOURCE_GRANT_BYTES: usize = 1024;
/// Bytes of one root domain: a DNS name, [`root_domain_refusal`].
pub const MAX_ROOT_DOMAIN_BYTES: usize = 253;
/// Entries of [`ResourceServer::root_domains`].
pub const MAX_RESOURCE_ROOT_DOMAINS: usize = 4;
/// Bytes of every [`ResourceServer::root_domains`] entry together.
pub const MAX_RESOURCE_ROOT_DOMAINS_BYTES: usize = 256;
/// Bytes of the `serde_json` form of the longest [`ResourceServer::root_domains`]: every domain
/// between two quotes, a comma between two domains and the brackets.
pub const MAX_RESOURCE_ROOT_DOMAINS_JSON_BYTES: usize =
    MAX_RESOURCE_ROOT_DOMAINS_BYTES + 3 * MAX_RESOURCE_ROOT_DOMAINS + 1;
/// The most bytes the `serde_json` forms of a [`ResourceAccess::Granted`] answer's `audience`,
/// `root_domains` and `grant` take together: the audience, which JSON writes as its own bytes
/// between two quotes, the longest root domains and the longest grant, for any [`ResourceServer`]
/// that [`ResourceServer::validate`] accepts.
pub const MAX_RESOURCE_ANSWER_JSON_BYTES: usize =
    MAX_RESOURCE_AUDIENCE_BYTES + 2 + MAX_RESOURCE_ROOT_DOMAINS_JSON_BYTES + MAX_RESOURCE_GRANT_BYTES;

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
/// Conflict: [`AuthzWrite::grant_checked`] or [`AuthzWrite::grant_global_checked`] expected no
/// role, and the principal holds one on the resource, or a global one on the kind.
pub const ALREADY_GRANTED: &str = "authz: already granted";
/// Conflict: the principal's role on the resource (or its global role on the kind) is not the one
/// a checked write expected, or it holds none there.
pub const GRANT_CHANGED: &str = "authz: grant changed";
/// Conflict: a checked write given `keep` would leave no player holding that action on the
/// resource where one held it.
pub const LAST_HOLDER: &str = "authz: last holder";
/// Invalid: an edit of a `full_catalog` role, whose actions are the kind's whole current catalog.
pub const FULL_CATALOG_ROLE: &str = "authz: full catalog role";
/// Invalid: the action is outside the kind's current catalog.
pub const UNKNOWN_ACTION: &str = "authz: unknown action";
/// NotFound: the Directory knows no player with that id.
pub const UNKNOWN_PLAYER: &str = "authz: unknown player";
/// NotFound: the ClientDirectory knows no client with that id, or the client was deleted.
pub const UNKNOWN_CLIENT: &str = "authz: unknown client";
/// Conflict: the player was deleted.
pub const PLAYER_DELETED: &str = "authz: player deleted";
/// Conflict: the client was deleted.
pub const CLIENT_DELETED: &str = "authz: client deleted";
/// Conflict: another kind's resource server declares the same audience.
pub const AUDIENCE_TAKEN: &str = "authz: audience taken";
/// Conflict: another kind's resource server admits a resource this template admits.
pub const RESOURCE_TEMPLATE_OVERLAPS: &str = "authz: resource template overlaps";

/// A kind, owner, action or role name: 1 to [`MAX_NAME_BYTES`] of ASCII `[a-z0-9][a-z0-9._-]*`.
/// Anything else is Invalid, the message led by `field`.
pub fn check_name(field: &str, v: &str) -> Result<(), Error> {
    let b = v.as_bytes();
    if b.is_empty() || b.len() > MAX_NAME_BYTES {
        return Err(Error::invalid(format!("{field}: 1 to {MAX_NAME_BYTES} bytes")));
    }
    let first_ok = b[0].is_ascii_lowercase() || b[0].is_ascii_digit();
    let rest_ok = b
        .iter()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-'));
    if !first_ok || !rest_ok {
        return Err(Error::invalid(format!("{field}: not [a-z0-9][a-z0-9._-]*")));
    }
    Ok(())
}

/// An action list: at most [`MAX_ACTIONS`] names under [`check_name`], none repeated. Anything
/// else is Invalid, the message led by `field`. An empty list passes.
pub fn check_actions(field: &str, actions: &[String]) -> Result<(), Error> {
    if actions.len() > MAX_ACTIONS {
        return Err(Error::invalid(format!("{field}: at most {MAX_ACTIONS}")));
    }
    let mut seen = BTreeSet::new();
    for action in actions {
        check_name(field, action)?;
        if !seen.insert(action.as_str()) {
            return Err(Error::invalid(format!("{field}: repeated action")));
        }
    }
    Ok(())
}

/// Whether `audience` starts with `http://` or `https://`, in any ASCII case: a web audience.
/// Every [`ResourceServer::audience`] is one, so a token issuer that keeps its clients' audiences
/// outside this set never gives a client's token a resource server's audience.
pub fn is_web_audience(audience: &str) -> bool {
    ["http://", "https://"]
        .iter()
        .any(|scheme| audience.get(..scheme.len()).is_some_and(|head| head.eq_ignore_ascii_case(scheme)))
}

/// Why `domain` cannot be a root domain: it must be a lowercase DNS name within
/// [`MAX_ROOT_DOMAIN_BYTES`], each label 1-63 bytes of `a-z`, `0-9` and inner `-`.
pub fn root_domain_refusal(domain: &str) -> Option<String> {
    if domain.len() > MAX_ROOT_DOMAIN_BYTES {
        return Some(format!("{domain:?} is over {MAX_ROOT_DOMAIN_BYTES} bytes"));
    }
    let label_ok = |l: &str| {
        (1..=63).contains(&l.len())
            && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    if domain.split('.').all(label_ok) {
        None
    } else {
        Some(format!("{domain:?} is not a lowercase DNS name"))
    }
}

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

/// One role a principal holds on one resource of a kind, as [`AuthzQuery::grants_of`] lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub resource: String,
    pub role: String,
}

/// One page of a principal's grants; `next` is the cursor of the following page, `None` on the
/// last one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantsPage {
    pub grants: Vec<Grant>,
    pub next: Option<String>,
}

/// The resource server of one kind: the service that serves the kind's resources and takes the
/// tokens issued for them. A resource is `resource_template` with a resource id (1 to
/// [`MAX_RESOURCE_ID_BYTES`] of lowercase hex) in place of [`RESOURCE_ID_PLACEHOLDER`]; a token
/// for it has `aud` `audience` and names the resource as `resource_id_template` with the same
/// id in place of the placeholder; a token for every resource of the kind names them as
/// `resource_wildcard`. A principal gets a token only while it holds `required_action` on the
/// resource, and the token carries those of its actions that are in `actions`. `root_domains` are
/// the DNS domains under which a client may send a token for the server. Field rules:
/// [`ResourceServer::validate`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceServer {
    pub audience: String,
    pub resource_template: String,
    pub resource_id_template: String,
    pub resource_wildcard: String,
    pub required_action: String,
    pub actions: Vec<String>,
    pub root_domains: Vec<String>,
}

/// One resource of a token: its id in the resource server's form and the actions the token
/// carries on it, in the kind's catalog order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceGrant {
    pub resource_id: String,
    pub permission: Vec<String>,
}

/// What a principal may get for a resource, or for every resource of an audience.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceAccess {
    /// No declared resource server's `resource_template` admits the resource, or no declared
    /// server has the audience.
    NotAResource,
    /// The principal does not hold the server's `required_action` where the question asks.
    Denied,
    /// [`AuthzQuery::audience_access`] only: the principal holds the server's `required_action`
    /// on at least one resource of its kind, not on every one. A token for it has `aud` `audience`
    /// and `root_domains` and carries no resource: it may list, never read.
    Listing { audience: String, root_domains: Vec<String> },
    /// A token for the resource or audience has `aud` `audience` and carries `grant`;
    /// `root_domains` are the server's.
    Granted { audience: String, root_domains: Vec<String>, grant: ResourceGrant },
}

/// A role [`AuthzCatalog::declare_roles`] adds to a kind: its name and its actions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleDecl {
    pub name: String,
    pub actions: Vec<String>,
}

/// A role of a kind as [`AuthzQuery::roles`] lists it: its name and the actions it answers,
/// those of its stored actions the kind's current catalog lists (the whole catalog for
/// [`CREATOR_ROLE`]), in catalog order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleInfo {
    pub name: String,
    pub actions: Vec<String>,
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

    /// Declares the resource server of `kind` for `owner`, replacing the kind's earlier one
    /// whatever its audience or template. A `kind` or `owner` failing [`check_name`], then a
    /// `server` breaking a rule of [`ResourceServer::validate`], is Invalid, checked first. An
    /// undeclared kind is NotFound [`UNKNOWN_KIND`], a kind of another owner Conflict
    /// [`KIND_OWNED_ELSEWHERE`], and an action outside the kind's current catalog Invalid
    /// [`UNKNOWN_ACTION`]. Another kind's server with the same audience, compared in the form the
    /// URL parser writes it (`https://H.example` and `https://h.example/` are one), is Conflict
    /// [`AUDIENCE_TAKEN`]; one with a template admitting a resource this one admits is Conflict
    /// [`RESOURCE_TEMPLATE_OVERLAPS`]. Declarations queue on one lock; a wait over five seconds
    /// is Unavailable. A later `declare_kind` that narrows the catalog leaves the server as
    /// declared.
    #[retry_safe]
    async fn declare_resource_server(
        &self,
        kind: String,
        owner: String,
        server: ResourceServer,
    ) -> Result<(), Error>;

    /// Adds to `kind`, for its `owner`, each role of `roles` the kind does not have, holding its
    /// `actions`, in one transaction. A role the kind already has keeps its stored actions
    /// whatever the declaration says, so a consumer declares on every boot and an operator's
    /// later edit survives it. A `kind`, `owner` or role name failing [`check_name`], a role's
    /// actions failing [`check_actions`], more than [`MAX_ROLE_DECLS`] roles or a repeated name
    /// are Invalid, checked first. Then an undeclared kind is NotFound [`UNKNOWN_KIND`], a kind
    /// of another owner Conflict [`KIND_OWNED_ELSEWHERE`], and an action outside the kind's
    /// current catalog, in any declared role, Invalid [`UNKNOWN_ACTION`]. A declared role an
    /// operator deleted is absent, so the next declaration adds it again.
    #[retry_safe]
    async fn declare_roles(&self, kind: String, owner: String, roles: Vec<RoleDecl>) -> Result<(), Error>;
}

/// Grant writes. Each op but the four checked ones is idempotent: a replay after the write
/// landed answers Ok and leaves the same state. The checked ones refuse a replay of a landed
/// write as they refuse any other mismatch, so they are not retry-safe. An undeclared kind is
/// NotFound [`UNKNOWN_KIND`]. `grant` and `grant_creator` ask accounts for the principal
/// first, before the kind is checked: the Directory for a `User`, the ClientDirectory for a
/// `Client`. A player it does not know is NotFound [`UNKNOWN_PLAYER`], a client it does not
/// know (or a deleted one) NotFound [`UNKNOWN_CLIENT`], and an outage is Unavailable, even when
/// the kind is undeclared. A player authz has recorded as deleted is Conflict
/// [`PLAYER_DELETED`] and such a client Conflict [`CLIENT_DELETED`], checked inside the
/// write's transaction.
#[rpc(prefix = "authz")]
#[async_trait]
pub trait AuthzWrite: Send + Sync {
    /// Gives `principal` the role `role` on `resource`, replacing the role it held there. A
    /// principal accounts does not know is NotFound [`UNKNOWN_PLAYER`] or [`UNKNOWN_CLIENT`] (an
    /// outage is Unavailable), checked before the kind; then an undeclared kind is NotFound
    /// [`UNKNOWN_KIND`] and a role the kind lacks is NotFound [`UNKNOWN_ROLE`]. A deleted player
    /// is Conflict [`PLAYER_DELETED`] and a deleted client Conflict [`CLIENT_DELETED`]. A
    /// dropped resource is Conflict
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
    /// kind is NotFound [`UNKNOWN_KIND`]. It asks accounts nothing.
    #[retry_safe]
    async fn revoke(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
    ) -> Result<(), Error>;

    /// As [`AuthzWrite::grant`], with its checks and answers in the same order, but the write is
    /// checked against the role `principal` holds on `resource`, in the same transaction: with
    /// `expected` None it writes only when the principal holds no role there; with `Some(r)` it
    /// replaces the role only while it is `r`. None meeting any held role, `role` itself
    /// included, is Conflict [`ALREADY_GRANTED`]; `Some(r)` meeting a role other than `r`, or
    /// no grant, is Conflict [`GRANT_CHANGED`], even when the role held is now `role`; a refused
    /// call writes nothing. An `expected` failing [`check_name`] is Invalid, checked with
    /// `role`.
    ///
    /// With `keep` Some(action), the write is also refused with Conflict [`LAST_HOLDER`] when,
    /// after it, no player (a [`PrincipalKind::User`] authz has not recorded as deleted) would
    /// hold on the resource a role answering that action, while one did before; clients and
    /// global roles never count, and a write that leaves at least one such player, or meets none
    /// before it, is never refused by it. The count and the write run in one transaction under
    /// the resource's lock, which every write that can change who holds the action on the
    /// resource takes, except an operator's role edit and a kind redeclare that drops the
    /// action: either can leave no holder. The purge sweep removes only a deleted player's rows,
    /// which never counted. A `keep` failing [`check_name`] is Invalid, checked with `role`;
    /// `None` guards nothing.
    ///
    /// Not retry-safe: authz cannot tell a replay of a landed call from a real mismatch, so a
    /// lost answer reaches the caller as Unavailable, never replayed.
    async fn grant_checked(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        expected: Option<String>,
        role: String,
        keep: Option<String>,
    ) -> Result<(), Error>;

    /// As [`AuthzWrite::revoke`], but only while `principal`'s role on `resource` is `shown`, in
    /// the one statement: another role is Conflict [`GRANT_CHANGED`] and keeps it, and no grant
    /// is Conflict [`GRANT_CHANGED`] too. A `shown` failing [`check_name`] is Invalid, checked
    /// before the kind. It asks accounts nothing. `keep` guards the revoke as it guards
    /// [`AuthzWrite::grant_checked`] (Conflict [`LAST_HOLDER`], nothing written), and a `keep`
    /// failing [`check_name`] is Invalid, checked with `shown`. Not retry-safe, as
    /// [`AuthzWrite::grant_checked`]: a lost answer reaches the caller as Unavailable.
    async fn revoke_checked(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        shown: String,
        keep: Option<String>,
    ) -> Result<(), Error>;

    /// Gives `principal` the global role `role` on `kind`, checked against the global role it
    /// holds there, in the one transaction: with `expected` None it writes only when the principal
    /// holds no global role on the kind; with `Some(r)` it replaces the global role only while it
    /// is `r`. None meeting any global role, `role` itself included, is Conflict
    /// [`ALREADY_GRANTED`]; `Some(r)` meeting another global role, or none, is Conflict
    /// [`GRANT_CHANGED`], even when the role held is now `role`; a refused call writes nothing.
    /// Its checks run as [`AuthzWrite::grant`]'s, in the same order, without a resource: an
    /// `expected` failing [`check_name`] is Invalid, checked with `role`; a principal accounts
    /// does not know is NotFound [`UNKNOWN_PLAYER`] or [`UNKNOWN_CLIENT`] (an outage is
    /// Unavailable) before an undeclared kind is NotFound [`UNKNOWN_KIND`] and a role the kind
    /// lacks NotFound [`UNKNOWN_ROLE`]; a deleted player is Conflict [`PLAYER_DELETED`] and a
    /// deleted client Conflict [`CLIENT_DELETED`]. Not retry-safe, as
    /// [`AuthzWrite::grant_checked`]: a lost answer reaches the caller as Unavailable.
    async fn grant_global_checked(
        &self,
        kind: String,
        principal: Principal,
        expected: Option<String>,
        role: String,
    ) -> Result<(), Error>;

    /// Removes `principal`'s global role on `kind` only while it is `shown`, in the one
    /// statement: another global role is Conflict [`GRANT_CHANGED`] and keeps it, and none is
    /// Conflict [`GRANT_CHANGED`] too. A `shown` failing [`check_name`] is Invalid, checked
    /// before the kind; an undeclared kind is NotFound [`UNKNOWN_KIND`]. It asks accounts
    /// nothing. Not retry-safe, as [`AuthzWrite::grant_checked`].
    async fn revoke_global_checked(
        &self,
        kind: String,
        principal: Principal,
        shown: String,
    ) -> Result<(), Error>;

    /// Gives `principal` the kind's creator role on `resource`, as [`AuthzWrite::grant`] does
    /// with that role, with the same answers: the principal check runs first, so an unknown
    /// player is NotFound [`UNKNOWN_PLAYER`] and an unknown client NotFound [`UNKNOWN_CLIENT`]
    /// (an outage Unavailable) before an undeclared kind is NotFound [`UNKNOWN_KIND`].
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

/// Questions about grants. A paged query takes a `limit` (0 is Invalid, over
/// [`MAX_PAGE_LIMIT`] is clamped) and the `next` cursor of the previous page; a malformed
/// cursor or one over [`MAX_CURSOR_BYTES`] is Invalid.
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
    /// catalog is Invalid [`UNKNOWN_ACTION`]. A deleted principal's answer stands until the purge sweep.
    #[retry_safe]
    async fn resources_for(
        &self,
        principal: Principal,
        kind: String,
        action: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<Resources, Error>;

    /// The roles of `kind` by name, bytewise, each with the actions it answers ([`RoleInfo`]). A
    /// `kind` failing [`check_name`] is Invalid; an undeclared kind is NotFound [`UNKNOWN_KIND`].
    #[retry_safe]
    async fn roles(&self, kind: String) -> Result<Vec<RoleInfo>, Error>;

    /// One page of the grants on `resource`, ordered by principal kind, then id. A deleted
    /// player or client is left out.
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
    /// player or client is left out.
    #[retry_safe]
    async fn holders_of_kind(
        &self,
        kind: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<HoldersPage, Error>;

    /// One page of the grants `principal` holds on resources of `kind`, ordered by resource,
    /// bytewise; its global role is not among them. A dropped resource has no grants left, and a
    /// player or client authz has recorded as deleted answers an empty page. Checked first: a
    /// `principal.id` over [`MAX_PRINCIPAL_ID_BYTES`] or a `User` id that is not a player uuid
    /// ([`MALFORMED_PLAYER_ID`]) is Invalid; an undeclared kind is NotFound [`UNKNOWN_KIND`].
    #[retry_safe]
    async fn grants_of(
        &self,
        principal: Principal,
        kind: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<GrantsPage, Error>;

    /// The global role `principal` holds on `kind`, if any; a player or client authz has recorded
    /// as deleted answers None. Checked first, as [`AuthzQuery::grants_of`] checks it: a
    /// `principal.id` over [`MAX_PRINCIPAL_ID_BYTES`] or a `User` id that is not a player uuid
    /// ([`MALFORMED_PLAYER_ID`]) is Invalid; an undeclared kind is NotFound [`UNKNOWN_KIND`].
    #[retry_safe]
    async fn global_role(&self, principal: Principal, kind: String) -> Result<Option<String>, Error>;

    /// What `principal` may get for `resource`: [`ResourceAccess::NotAResource`] when no
    /// declared server's template admits it. Else the actions `principal` holds on the id's
    /// resource of that server's kind, through its global role and its role there, that are in
    /// the server's `actions` and the kind's current catalog, in catalog order: Granted when they
    /// hold `required_action`, else [`ResourceAccess::Denied`]; a Granted answer's `audience`,
    /// `root_domains` and `grant` are within [`MAX_RESOURCE_ANSWER_JSON_BYTES`]. Checked first: a `principal.id` over
    /// [`MAX_PRINCIPAL_ID_BYTES`] or a `User` id that is not a player uuid
    /// ([`MALFORMED_PLAYER_ID`]) is Invalid. No rule refuses a `resource`: one over
    /// [`MAX_RESOURCE_URL_BYTES`], which no template can produce, and one no template admits,
    /// empty or holding a control character among them, are NotAResource.
    #[retry_safe]
    async fn resource_access(
        &self,
        principal: Principal,
        resource: String,
    ) -> Result<ResourceAccess, Error>;

    /// What `principal` may get for every resource of the server whose `audience` is
    /// `audience`, compared in the form the URL parser writes it, as declarations compare
    /// audiences: [`ResourceAccess::NotAResource`] when no declared server has it. Else the
    /// actions `principal`'s global role holds on that server's kind that are in the server's
    /// `actions` and the kind's current catalog, in catalog order: Granted when they hold
    /// `required_action`. Else [`ResourceAccess::Listing`] when the principal's role on at least
    /// one resource of the kind holds `required_action` there, within the server's `actions`
    /// and the current catalog; a deleted player or client authz has recorded holds none. Else
    /// [`ResourceAccess::Denied`]. A Granted answer carries the server's declared `audience` and
    /// `root_domains` and a grant on its `resource_wildcard`, a Listing answer the same audience
    /// and root domains. Checked first: `principal` as [`AuthzQuery::resource_access`]
    /// checks it, then an `audience` over [`MAX_RESOURCE_AUDIENCE_BYTES`] is Invalid.
    #[retry_safe]
    async fn audience_access(
        &self,
        principal: Principal,
        audience: String,
    ) -> Result<ResourceAccess, Error>;
}

mod resource_server;

#[cfg(test)]
mod resource_server_tests;
#[cfg(test)]
mod tests;
