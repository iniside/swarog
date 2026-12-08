//! The authz rules over [`crate::store`]: input validation at the contract caps, the principal
//! existence check through accounts' `Directory` (a player) or `ClientDirectory` (a client),
//! and the lock order every write takes.
//!
//! Lock order: the resource advisory lock, then the principal's advisory lock (a player's or a
//! client's, two distinct key spaces), then row locks on
//! `kinds` before `roles`. A grant reads its role `FOR KEY SHARE`, which a role edit or delete
//! (`FOR UPDATE`) waits for, so a role cannot vanish under a grant that names it.

use std::collections::BTreeSet;
use std::fmt::Display;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use accountsapi::{ClientDirectory, ClientSummary, Directory};
use async_trait::async_trait;
use authzapi::{
    check_actions, check_name, Actions, AuthzCatalog, AuthzQuery, AuthzWrite, Holder, HoldersPage, Principal,
    PrincipalKind, ResourceAccess, ResourceGrant, ResourceServer, Resources, AUDIENCE_TAKEN, CLIENT_DELETED,
    CREATOR_ROLE, FULL_CATALOG_ROLE, KIND_OWNED_ELSEWHERE, MALFORMED_PLAYER_ID,
    MAX_CURSOR_BYTES, MAX_PAGE_LIMIT, MAX_PRINCIPAL_ID_BYTES, MAX_RESOURCE_AUDIENCE_BYTES, MAX_RESOURCE_BYTES,
    MAX_RESOURCE_URL_BYTES, PLAYER_DELETED, RESOURCE_DROPPED, RESOURCE_TEMPLATE_OVERLAPS, UNKNOWN_ACTION,
    UNKNOWN_CLIENT, UNKNOWN_KIND, UNKNOWN_PLAYER, UNKNOWN_ROLE,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine as _;
use opsapi::{Error, Status};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use crate::resource_servers::{canonical_audience, matching, render, resource_templates_overlap};
use crate::store::{
    client_lock_key, player_lock_key, resource_lock_key, resource_servers_lock_key, HeldRole, KindEntry, KindRow, Lock,
    ResourceServerRow, RoleEntry, Store,
};

/// Conflict: the kind already has a role of that name.
pub const ROLE_EXISTS: &str = "authz: role exists";
/// Conflict: a grant or a global role holds the role, or it is the kind's creator role.
pub const ROLE_IN_USE: &str = "authz: role in use";
/// Conflict: the edit names a revision that is no longer current.
pub const STALE_REVISION: &str = "authz: stale revision";
/// Conflict: a row write conditioned on the role the row showed found it holding another
/// role, or gone.
pub(crate) const ROW_CHANGED: &str = "This row changed since you opened it; reload the tab.";

/// Invalid: a cursor this module did not mint for the op it was given to. A cursor over
/// [`MAX_CURSOR_BYTES`] answers its own message, ahead of the decode.
pub(crate) const MALFORMED_CURSOR: &str = "authz: malformed cursor";

/// The stored `principal_kind` of a [`PrincipalKind::User`].
pub(crate) const USER: &str = "user";
/// The stored `principal_kind` of a [`PrincipalKind::Client`].
pub(crate) const CLIENT: &str = "client";

fn internal(e: impl Display) -> Error {
    Error::internal(e.to_string())
}

fn is_fk_violation(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db) if db.code().as_deref() == Some("23503"))
}

/// How long a resource server declaration waits for a lock before it answers Unavailable.
pub(crate) const RESOURCE_SERVER_LOCK_WAIT: Duration = Duration::from_secs(5);

/// A lock wait cut off by `lock_timeout` (SQLSTATE 55P03) is Unavailable; anything else Internal.
fn busy_or_internal(e: sqlx::Error) -> Error {
    match &e {
        sqlx::Error::Database(db) if db.code().as_deref() == Some("55P03") => {
            Error::unavailable("authz: resource server registry busy")
        }
        _ => internal(e),
    }
}

/// A resource id: non-empty, at most [`MAX_RESOURCE_BYTES`], no control characters.
pub(crate) fn check_resource(v: &str) -> Result<(), Error> {
    if v.is_empty() || v.len() > MAX_RESOURCE_BYTES {
        return Err(Error::invalid(format!("resource: 1 to {MAX_RESOURCE_BYTES} bytes")));
    }
    if v.chars().any(char::is_control) {
        return Err(Error::invalid("resource: control character"));
    }
    Ok(())
}

/// `actions` under [`check_actions`], sorted: the stored form of an action set.
fn action_set(mut actions: Vec<String>) -> Result<Vec<String>, Error> {
    check_actions("actions", &actions)?;
    actions.sort_unstable();
    Ok(actions)
}

/// The kind and stored id of a principal a write names: a `User`'s canonical uuid or a
/// `Client`'s id as given. The byte cap runs first, so no later rule reads an oversized id.
pub(crate) fn write_principal(p: &Principal) -> Result<(PrincipalKind, String), Error> {
    check_principal_id_len(p)?;
    match p.kind {
        PrincipalKind::Client => Ok((PrincipalKind::Client, p.id.clone())),
        PrincipalKind::User => Ok((PrincipalKind::User, player_id(p)?)),
    }
}

/// The checked arguments of a global role write: the kind and role names, and the principal as
/// [`write_principal`] parses it.
fn global_role_args(kind: &str, principal: &Principal, role: &str) -> Result<(PrincipalKind, String), Error> {
    check_name("kind", kind)?;
    let parsed = write_principal(principal)?;
    check_name("role", role)?;
    Ok(parsed)
}

/// The stored (`principal_kind`, `principal_id`) a query names, parsed as a write parses it;
/// a `Client`'s id matches only its own rows. A query asks no directory.
pub(crate) fn query_principal(p: &Principal) -> Result<(&'static str, String), Error> {
    let (kind, id) = write_principal(p)?;
    Ok((stored_kind(kind), id))
}

/// The stored `principal_kind` of `kind`.
fn stored_kind(kind: PrincipalKind) -> &'static str {
    match kind {
        PrincipalKind::User => USER,
        PrincipalKind::Client => CLIENT,
    }
}

/// The advisory lock key of a principal: players and clients lock in distinct key spaces.
fn principal_lock_key(kind: PrincipalKind, id: &str) -> i64 {
    match kind {
        PrincipalKind::User => player_lock_key(id),
        PrincipalKind::Client => client_lock_key(id),
    }
}

// `find_client` maps every `ClientDirectory` error to Unavailable, which is sound only
// while an id within authz's cap is within the directory's cap too.
const _: () = assert!(authzapi::MAX_PRINCIPAL_ID_BYTES <= accountsapi::MAX_CLIENT_ID_BYTES);

fn check_principal_id_len(p: &Principal) -> Result<(), Error> {
    if p.id.len() > MAX_PRINCIPAL_ID_BYTES {
        return Err(Error::invalid(format!("principal.id: at most {MAX_PRINCIPAL_ID_BYTES} bytes")));
    }
    Ok(())
}

fn player_id(p: &Principal) -> Result<String, Error> {
    canonical_player_id(&p.id).ok_or_else(|| Error::invalid(MALFORMED_PLAYER_ID))
}

/// A page size: 0 is Invalid, over [`MAX_PAGE_LIMIT`] is clamped to it.
pub(crate) fn page_limit(limit: u32) -> Result<usize, Error> {
    if limit == 0 {
        return Err(Error::invalid("limit: at least 1"));
    }
    Ok(limit.min(MAX_PAGE_LIMIT) as usize)
}

/// Cursor tags: a cursor names the op that minted it, so a cursor from another op is
/// malformed rather than read as a position in the wrong order.
pub(crate) const RESOURCES_CURSOR: &str = "r";
pub(crate) const HOLDERS_CURSOR: &str = "h";
pub(crate) const HOLDERS_OF_KIND_CURSOR: &str = "k";
pub(crate) const GLOBAL_CURSOR: &str = "g";
pub(crate) const GRANTS_CURSOR: &str = "t";

/// The opaque cursor: base64url-no-pad over `tag|field|...`, the last row of a page. The
/// longest cursor minted here, a [`grants_cursor`] on a [`MAX_RESOURCE_BYTES`] resource for a
/// [`MAX_PRINCIPAL_ID_BYTES`] client id, is 470 bytes, under [`MAX_CURSOR_BYTES`].
pub(crate) fn encode_cursor(tag: &str, fields: &[&str]) -> String {
    let mut text = tag.to_string();
    for f in fields {
        text.push('|');
        text.push_str(f);
    }
    B64.encode(text)
}

/// The fields after `tag` of a cursor minted by [`encode_cursor`] with `tag`; anything else
/// is Invalid [`MALFORMED_CURSOR`], never read as the first page.
fn decode_cursor(tag: &str, cursor: &str) -> Result<String, Error> {
    if cursor.len() > MAX_CURSOR_BYTES {
        return Err(Error::invalid(format!("cursor: at most {MAX_CURSOR_BYTES} bytes")));
    }
    let malformed = || Error::invalid(MALFORMED_CURSOR);
    let text = String::from_utf8(B64.decode(cursor).map_err(|_| malformed())?).map_err(|_| malformed())?;
    let rest = text.strip_prefix(tag).and_then(|r| r.strip_prefix('|')).ok_or_else(malformed)?;
    Ok(rest.to_string())
}

/// A stored principal of a cursor: a known `principal_kind` and a non-empty id within the cap.
fn cursor_principal(kind: &str, id: &str) -> Result<(), Error> {
    if !matches!(kind, USER | CLIENT) || id.is_empty() || id.len() > MAX_PRINCIPAL_ID_BYTES {
        return Err(Error::invalid(MALFORMED_CURSOR));
    }
    Ok(())
}

/// `resources_for`'s cursor: the last resource of the page.
pub(crate) fn decode_resources_cursor(cursor: &str) -> Result<String, Error> {
    let resource = decode_cursor(RESOURCES_CURSOR, cursor)?;
    check_resource(&resource).map_err(|_| Error::invalid(MALFORMED_CURSOR))?;
    Ok(resource)
}

/// A (principal_kind, principal_id) cursor of `tag`. The id goes last, so a client id holding
/// `|` stays one field.
fn decode_principal_cursor(tag: &str, cursor: &str) -> Result<(String, String), Error> {
    let rest = decode_cursor(tag, cursor)?;
    let (kind, id) = rest.split_once('|').ok_or_else(|| Error::invalid(MALFORMED_CURSOR))?;
    cursor_principal(kind, id)?;
    Ok((kind.to_string(), id.to_string()))
}

/// `holders`' cursor: the last (principal_kind, principal_id) of the page.
pub(crate) fn decode_holders_cursor(cursor: &str) -> Result<(String, String), Error> {
    decode_principal_cursor(HOLDERS_CURSOR, cursor)
}

/// `global_holders_page`'s cursor: the last (principal_kind, principal_id) of the page.
pub(crate) fn decode_global_cursor(cursor: &str) -> Result<(String, String), Error> {
    decode_principal_cursor(GLOBAL_CURSOR, cursor)
}

/// `grants_page`'s cursor over the last (resource, principal_kind, principal_id) of the page.
/// A resource and a client id may both hold `|`: the id is base64url-encoded and the resource,
/// the longer of the two, goes last and raw, which keeps the cursor under [`MAX_CURSOR_BYTES`].
pub(crate) fn grants_cursor(resource: &str, principal_kind: &str, principal_id: &str) -> String {
    encode_cursor(GRANTS_CURSOR, &[principal_kind, &B64.encode(principal_id), resource])
}

/// The (resource, principal_kind, principal_id) of a [`grants_cursor`].
pub(crate) fn decode_grants_cursor(cursor: &str) -> Result<(String, String, String), Error> {
    let rest = decode_cursor(GRANTS_CURSOR, cursor)?;
    let malformed = || Error::invalid(MALFORMED_CURSOR);
    let mut parts = rest.splitn(3, '|');
    let (Some(kind), Some(id), Some(resource)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(malformed());
    };
    let id = String::from_utf8(B64.decode(id).map_err(|_| malformed())?).map_err(|_| malformed())?;
    check_resource(resource).map_err(|_| malformed())?;
    cursor_principal(kind, &id)?;
    Ok((resource.to_string(), kind.to_string(), id))
}

/// `holders_of_kind`'s cursor: the last (principal_kind, principal_id, global, role) of the
/// page. The id goes last, so a client id holding `|` stays one field.
pub(crate) fn decode_holders_of_kind_cursor(cursor: &str) -> Result<(String, String, bool, String), Error> {
    let rest = decode_cursor(HOLDERS_OF_KIND_CURSOR, cursor)?;
    let malformed = || Error::invalid(MALFORMED_CURSOR);
    let mut parts = rest.splitn(4, '|');
    let (Some(kind), Some(global), Some(role), Some(id)) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(malformed());
    };
    let global = match global {
        "g" => true,
        "r" => false,
        _ => return Err(malformed()),
    };
    check_name("role", role).map_err(|_| malformed())?;
    cursor_principal(kind, id)?;
    Ok((kind.to_string(), id.to_string(), global, role.to_string()))
}

/// A stored principal as the contract's.
fn principal_of(kind: &str, id: String) -> Result<Principal, Error> {
    let kind = match kind {
        USER => PrincipalKind::User,
        CLIENT => PrincipalKind::Client,
        other => return Err(Error::internal(format!("authz: stored principal kind {other:?}"))),
    };
    Ok(Principal { kind, id })
}

/// Cuts the `limit + 1` rows a page query read to `limit`; the last kept row when a next page
/// exists.
fn cut_page<T>(rows: &mut Vec<T>, limit: usize) -> Option<&T> {
    if rows.len() > limit {
        rows.truncate(limit);
        rows.last()
    } else {
        None
    }
}

/// The lowercase hyphenated spelling of a uuid written hyphenated (36 chars) or as 32 hex
/// digits, in any case. The braced and `urn:uuid:` spellings are `None`, which the callers
/// answer as `MALFORMED_PLAYER_ID`.
pub(crate) fn canonical_player_id(id: &str) -> Option<String> {
    let b = id.as_bytes();
    let hex: String = match b.len() {
        36 => {
            for (i, c) in b.iter().enumerate() {
                let ok = if matches!(i, 8 | 13 | 18 | 23) { *c == b'-' } else { c.is_ascii_hexdigit() };
                if !ok {
                    return None;
                }
            }
            id.chars().filter(|c| *c != '-').collect()
        }
        32 if b.iter().all(u8::is_ascii_hexdigit) => id.to_string(),
        _ => return None,
    };
    let h = hex.to_ascii_lowercase();
    Some(format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
}

/// The answer when every action of `actions` is in the kind's catalog.
fn check_in_catalog(kind: &KindRow, actions: &[String]) -> Result<(), Error> {
    if actions.iter().all(|a| kind.actions.contains(a)) {
        Ok(())
    } else {
        Err(Error::invalid(UNKNOWN_ACTION))
    }
}

/// The held actions `server` carries, in catalog order, when they include its
/// `required_action`.
fn server_permission(server: &ResourceServer, catalog: Vec<String>, held: &[Option<HeldRole>]) -> Option<Vec<String>> {
    let held: BTreeSet<&str> = held.iter().flatten().flat_map(|h| h.actions.iter()).map(String::as_str).collect();
    let permission: Vec<String> =
        catalog.into_iter().filter(|a| held.contains(a.as_str()) && server.actions.contains(a)).collect();
    permission.contains(&server.required_action).then_some(permission)
}

fn unknown_kind() -> Error {
    Error::not_found(UNKNOWN_KIND)
}

/// A grant row as the operator page lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GrantEntry {
    pub(crate) resource: String,
    pub(crate) principal: Principal,
    pub(crate) role: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GrantsPage {
    pub(crate) grants: Vec<GrantEntry>,
    pub(crate) next: Option<String>,
}

/// [`AuthzQuery::actions`]' answer with the role behind each half, and whether the principal
/// is a user authz has recorded as deleted, whose rows answer until the sweep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Explanation {
    pub(crate) global: Option<HeldRole>,
    pub(crate) resource: Option<HeldRole>,
    pub(crate) purged: bool,
}

/// Why [`Service::set_client_global_role_unchecked`] refused.
#[derive(Debug)]
pub enum OperatorGrantError {
    /// The kind is not declared yet, or has no role of that name ([`UNKNOWN_KIND`],
    /// [`UNKNOWN_ROLE`]): the module that declares it has not started; a retry may succeed.
    NotDeclared(Error),
    /// Any other refusal, such as a malformed name or a deleted client, or a database failure.
    Refused(Error),
}

/// The authz rules: [`AuthzCatalog`], [`AuthzWrite`] and [`AuthzQuery`] on the wire, the role
/// edits and the operator page's reads as inherent methods.
pub struct Service {
    pub(crate) store: Store,
    /// Set once by `Authz::init`; every grant on a user reads it.
    pub(crate) directory: OnceLock<Arc<dyn Directory>>,
    /// Set once by `Authz::init`; every grant on a client reads it.
    pub(crate) client_directory: OnceLock<Arc<dyn ClientDirectory>>,
    /// [`RESOURCE_SERVER_LOCK_WAIT`] outside tests.
    pub(crate) lock_wait: Duration,
}

impl Service {
    pub fn new(pool: PgPool) -> Service {
        Service {
            store: Store { pool },
            directory: OnceLock::new(),
            client_directory: OnceLock::new(),
            lock_wait: RESOURCE_SERVER_LOCK_WAIT,
        }
    }

    async fn begin(&self) -> Result<Transaction<'static, Postgres>, Error> {
        self.store.pool.begin().await.map_err(internal)
    }

    /// Unknown is NotFound [`UNKNOWN_PLAYER`]; every directory failure is Unavailable, since
    /// the id was already canonicalised.
    async fn require_player(&self, player_id: &str) -> Result<(), Error> {
        let directory = self
            .directory
            .get()
            .expect("authz.init must resolve the accounts directory before any op");
        let found = directory
            .players_by_id(vec![player_id.to_string()])
            .await
            .map_err(|e| Error::unavailable(format!("player directory unavailable: {}", e.msg)))?;
        if found.is_empty() {
            return Err(Error::not_found(UNKNOWN_PLAYER));
        }
        Ok(())
    }

    /// Unknown, or deleted, is NotFound [`UNKNOWN_CLIENT`].
    async fn require_client(&self, client_id: &str) -> Result<(), Error> {
        match self.find_client(client_id).await? {
            Some(_) => Ok(()),
            None => Err(Error::not_found(UNKNOWN_CLIENT)),
        }
    }

    /// The client `client_id` names, or `None` for one accounts does not know or deleted; every
    /// directory failure is Unavailable, since a caller keeps the id within the directory's cap.
    pub(crate) async fn find_client(&self, client_id: &str) -> Result<Option<ClientSummary>, Error> {
        let clients = self
            .client_directory
            .get()
            .expect("authz.init must resolve the accounts client directory before any op");
        clients
            .find_client(client_id.to_string())
            .await
            .map_err(|e| Error::unavailable(format!("client directory unavailable: {}", e.msg)))
    }

    /// The principal's existence check: a player through the `Directory`, a client through
    /// the `ClientDirectory`.
    async fn require_principal(&self, kind: PrincipalKind, id: &str) -> Result<(), Error> {
        match kind {
            PrincipalKind::User => self.require_player(id).await,
            PrincipalKind::Client => self.require_client(id).await,
        }
    }

    /// The id of the player whose handle is `handle`, or `None`. The directory's Invalid (a
    /// handle over its cap) passes through; any other failure is Unavailable.
    pub(crate) async fn find_player_by_handle(&self, handle: &str) -> Result<Option<String>, Error> {
        let directory = self
            .directory
            .get()
            .expect("authz.init must resolve the accounts directory before any op");
        let found = directory.find_by_handle(handle.to_string()).await.map_err(|e| match e.status {
            Status::Invalid => e,
            _ => Error::unavailable(format!("player directory unavailable: {}", e.msg)),
        })?;
        Ok(found.map(|p| p.player_id))
    }

    /// The kind under `lock`, or NotFound [`UNKNOWN_KIND`].
    async fn kind_in(&self, conn: &mut PgConnection, kind: &str, lock: Lock) -> Result<KindRow, Error> {
        self.store.kind_tx(conn, kind, lock).await.map_err(internal)?.ok_or_else(unknown_kind)
    }

    /// The kind outside a transaction, or NotFound [`UNKNOWN_KIND`].
    pub(crate) async fn kind_now(&self, kind: &str) -> Result<KindRow, Error> {
        self.store.kind(kind).await.map_err(internal)?.ok_or_else(unknown_kind)
    }

    /// Checks the role exists and holds it `FOR KEY SHARE` until commit.
    async fn hold_role(&self, conn: &mut PgConnection, kind: &str, role: &str) -> Result<(), Error> {
        match self.store.role_tx(conn, kind, role, Lock::KeyShare).await.map_err(internal)? {
            Some(_) => Ok(()),
            None => Err(Error::not_found(UNKNOWN_ROLE)),
        }
    }

    /// Fails with Conflict [`PLAYER_DELETED`] for a player, or [`CLIENT_DELETED`] for a client,
    /// authz recorded as deleted; the caller holds the principal lock.
    async fn refuse_purged(&self, conn: &mut PgConnection, kind: PrincipalKind, id: &str) -> Result<(), Error> {
        let (purged, deleted) = match kind {
            PrincipalKind::User => (self.store.is_player_purged_tx(conn, id).await, PLAYER_DELETED),
            PrincipalKind::Client => (self.store.is_client_purged_tx(conn, id).await, CLIENT_DELETED),
        };
        if purged.map_err(internal)? {
            return Err(Error::conflict(deleted));
        }
        Ok(())
    }

    /// `grant` with `role`, or `grant_creator` with `None`: the kind's creator role.
    async fn grant_role(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        role: Option<String>,
    ) -> Result<(), Error> {
        check_name("kind", &kind)?;
        check_resource(&resource)?;
        let (principal_kind, principal_id) = write_principal(&principal)?;
        if let Some(role) = &role {
            check_name("role", role)?;
        }
        self.require_principal(principal_kind, &principal_id).await?;

        let mut tx = self.begin().await?;
        self.store.lock_tx(&mut tx, resource_lock_key(&kind, &resource)).await.map_err(internal)?;
        let principal_lock = principal_lock_key(principal_kind, &principal_id);
        self.store.lock_tx(&mut tx, principal_lock).await.map_err(internal)?;
        let k = self.kind_in(&mut tx, &kind, Lock::None).await?;
        let role = role.unwrap_or(k.creator_role);
        self.hold_role(&mut tx, &kind, &role).await?;
        if self.store.is_dropped_tx(&mut tx, &kind, &resource).await.map_err(internal)? {
            return Err(Error::conflict(RESOURCE_DROPPED));
        }
        self.refuse_purged(&mut tx, principal_kind, &principal_id).await?;
        self.store
            .upsert_grant_tx(&mut tx, &kind, &resource, stored_kind(principal_kind), &principal_id, &role)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }

    /// Creates a role of `kind` holding `actions`; its revision. A name the kind already has is
    /// Conflict [`ROLE_EXISTS`]; an action outside the catalog is Invalid [`UNKNOWN_ACTION`].
    pub async fn create_role(&self, kind: &str, name: &str, actions: Vec<String>) -> Result<i64, Error> {
        check_name("kind", kind)?;
        check_name("role", name)?;
        let actions = action_set(actions)?;
        let mut tx = self.begin().await?;
        // FOR SHARE: the catalog cannot change between the check and the insert.
        let k = self.kind_in(&mut tx, kind, Lock::Share).await?;
        check_in_catalog(&k, &actions)?;
        let Some(revision) = self
            .store
            .insert_role_tx(&mut tx, kind, name, &actions, false)
            .await
            .map_err(internal)?
        else {
            return Err(Error::conflict(ROLE_EXISTS));
        };
        tx.commit().await.map_err(internal)?;
        Ok(revision)
    }

    /// Replaces the role's actions when `revision` is current; the new revision. A stale one is
    /// Conflict [`STALE_REVISION`]; a `full_catalog` role is Invalid [`FULL_CATALOG_ROLE`].
    pub async fn update_role(
        &self,
        kind: &str,
        name: &str,
        actions: Vec<String>,
        revision: i64,
    ) -> Result<i64, Error> {
        check_name("kind", kind)?;
        check_name("role", name)?;
        let actions = action_set(actions)?;
        let mut tx = self.begin().await?;
        let k = self.kind_in(&mut tx, kind, Lock::Share).await?;
        let role = self
            .store
            .role_tx(&mut tx, kind, name, Lock::Update)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::not_found(UNKNOWN_ROLE))?;
        if role.full_catalog {
            return Err(Error::invalid(FULL_CATALOG_ROLE));
        }
        check_in_catalog(&k, &actions)?;
        let Some(next) = self
            .store
            .update_role_tx(&mut tx, kind, name, &actions, revision)
            .await
            .map_err(internal)?
        else {
            return Err(Error::conflict(STALE_REVISION));
        };
        tx.commit().await.map_err(internal)?;
        Ok(next)
    }

    /// Deletes a role nothing holds. A `full_catalog` role, the default creator role among
    /// them, is Invalid [`FULL_CATALOG_ROLE`], checked after the kind and the role are found (NotFound
    /// [`UNKNOWN_KIND`], [`UNKNOWN_ROLE`]). A held role, or a creator role
    /// [`Service::set_creator_role`] set, is Conflict [`ROLE_IN_USE`], checked under the role's
    /// `FOR UPDATE`; the foreign keys back the check, and their violation answers the same.
    pub async fn delete_role(&self, kind: &str, name: &str) -> Result<(), Error> {
        check_name("kind", kind)?;
        check_name("role", name)?;
        let mut tx = self.begin().await?;
        self.kind_in(&mut tx, kind, Lock::None).await?;
        let role = self
            .store
            .role_tx(&mut tx, kind, name, Lock::Update)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::not_found(UNKNOWN_ROLE))?;
        if role.full_catalog {
            return Err(Error::invalid(FULL_CATALOG_ROLE));
        }
        // Re-read after the role lock: a creator-role change that held the role commits first.
        let k = self.kind_in(&mut tx, kind, Lock::None).await?;
        if k.creator_role == name || self.store.role_held_tx(&mut tx, kind, name).await.map_err(internal)? {
            return Err(Error::conflict(ROLE_IN_USE));
        }
        let in_use = |e: sqlx::Error| if is_fk_violation(&e) { Error::conflict(ROLE_IN_USE) } else { internal(e) };
        self.store.delete_role_tx(&mut tx, kind, name).await.map_err(in_use)?;
        tx.commit().await.map_err(in_use)
    }

    /// Gives `principal` the role `role` on the whole kind, replacing its global role; checked
    /// as [`AuthzWrite::grant`] checks a grant, without a resource.
    pub async fn set_global_role(&self, kind: &str, principal: &Principal, role: &str) -> Result<(), Error> {
        self.write_global_role(kind, principal, role, None).await
    }

    /// As [`Self::set_global_role`] for the client `client_id`, without asking accounts'
    /// `ClientDirectory` whether it exists: for an operator tool, which has no accounts peer.
    /// The caller vouches for the client (the installer has just created it); every other check
    /// stands, a deleted client included. Setting the role it already holds is Ok.
    pub async fn set_client_global_role_unchecked(
        &self,
        kind: &str,
        client_id: &str,
        role: &str,
    ) -> Result<(), OperatorGrantError> {
        let principal = Principal { kind: PrincipalKind::Client, id: client_id.to_string() };
        let stored = match global_role_args(kind, &principal, role) {
            Ok((principal_kind, id)) => self.store_global_role(kind, principal_kind, &id, role, None).await,
            Err(e) => Err(e),
        };
        stored.map_err(|e| match (e.status, e.msg.as_str()) {
            (Status::NotFound, UNKNOWN_KIND | UNKNOWN_ROLE) => OperatorGrantError::NotDeclared(e),
            _ => OperatorGrantError::Refused(e),
        })
    }

    /// As [`Self::set_global_role`], but only while `principal`'s global role is `shown`;
    /// one that no longer is answers Conflict [`ROW_CHANGED`] and keeps its role.
    pub(crate) async fn change_global_role(
        &self,
        kind: &str,
        principal: &Principal,
        shown: &str,
        role: &str,
    ) -> Result<(), Error> {
        self.write_global_role(kind, principal, role, Some(shown)).await
    }

    /// Upserts the global role, or with `shown` changes it in the checked transaction only
    /// while it is `shown`.
    async fn write_global_role(
        &self,
        kind: &str,
        principal: &Principal,
        role: &str,
        shown: Option<&str>,
    ) -> Result<(), Error> {
        let (principal_kind, principal_id) = global_role_args(kind, principal, role)?;
        self.require_principal(principal_kind, &principal_id).await?;
        self.store_global_role(kind, principal_kind, &principal_id, role, shown).await
    }

    /// [`Self::write_global_role`] after its argument and principal checks: the locked, checked
    /// transaction.
    async fn store_global_role(
        &self,
        kind: &str,
        principal_kind: PrincipalKind,
        principal_id: &str,
        role: &str,
        shown: Option<&str>,
    ) -> Result<(), Error> {
        let stored = stored_kind(principal_kind);
        let mut tx = self.begin().await?;
        let principal_lock = principal_lock_key(principal_kind, principal_id);
        self.store.lock_tx(&mut tx, principal_lock).await.map_err(internal)?;
        self.kind_in(&mut tx, kind, Lock::None).await?;
        self.hold_role(&mut tx, kind, role).await?;
        self.refuse_purged(&mut tx, principal_kind, principal_id).await?;
        match shown {
            None => self
                .store
                .upsert_global_role_tx(&mut tx, kind, stored, principal_id, role)
                .await
                .map_err(internal)?,
            Some(shown) => {
                if !self
                    .store
                    .change_global_role_tx(&mut tx, kind, stored, principal_id, shown, role)
                    .await
                    .map_err(internal)?
                {
                    return Err(Error::conflict(ROW_CHANGED));
                }
            }
        }
        tx.commit().await.map_err(internal)
    }

    /// Removes `principal`'s global role on `kind`; removing an absent one is Ok.
    pub async fn clear_global_role(&self, kind: &str, principal: &Principal) -> Result<(), Error> {
        self.delete_global_role(kind, principal, None).await.map(drop)
    }

    /// As [`Self::clear_global_role`], but only while `principal`'s global role is `shown`;
    /// one that no longer is, or none, answers Conflict [`ROW_CHANGED`] and keeps its role.
    pub(crate) async fn clear_global_role_shown(
        &self,
        kind: &str,
        principal: &Principal,
        shown: &str,
    ) -> Result<(), Error> {
        if self.delete_global_role(kind, principal, Some(shown)).await? {
            Ok(())
        } else {
            Err(Error::conflict(ROW_CHANGED))
        }
    }

    /// Deletes the global role, with `shown` only while it is `shown`; whether a row went.
    async fn delete_global_role(&self, kind: &str, principal: &Principal, shown: Option<&str>) -> Result<bool, Error> {
        check_name("kind", kind)?;
        let (principal_kind, principal_id) = write_principal(principal)?;
        self.kind_now(kind).await?;
        let stored = stored_kind(principal_kind);
        self.store.delete_global_role(kind, stored, &principal_id, shown).await.map_err(internal)
    }

    /// As [`AuthzWrite::revoke`], but only while the grant's role is `shown`; one that no
    /// longer is, or none, answers Conflict [`ROW_CHANGED`] and keeps its role.
    pub(crate) async fn revoke_shown(
        &self,
        kind: &str,
        resource: &str,
        principal: &Principal,
        shown: &str,
    ) -> Result<(), Error> {
        if self.delete_grant(kind, resource, principal, Some(shown)).await? {
            Ok(())
        } else {
            Err(Error::conflict(ROW_CHANGED))
        }
    }

    /// Deletes the grant, with `shown` only while its role is `shown`; whether a row went.
    async fn delete_grant(
        &self,
        kind: &str,
        resource: &str,
        principal: &Principal,
        shown: Option<&str>,
    ) -> Result<bool, Error> {
        check_name("kind", kind)?;
        check_resource(resource)?;
        let (principal_kind, principal_id) = write_principal(principal)?;
        self.kind_now(kind).await?;
        let stored = stored_kind(principal_kind);
        self.store.delete_grant(kind, resource, stored, &principal_id, shown).await.map_err(internal)
    }

    /// Makes `role` the kind's creator role when `revision` is the kind's current one; the new
    /// revision. A stale one is Conflict [`STALE_REVISION`].
    pub async fn set_creator_role(&self, kind: &str, role: &str, revision: i64) -> Result<i64, Error> {
        check_name("kind", kind)?;
        check_name("role", role)?;
        let mut tx = self.begin().await?;
        self.kind_in(&mut tx, kind, Lock::Update).await?;
        self.hold_role(&mut tx, kind, role).await?;
        let Some(next) = self
            .store
            .set_creator_role_tx(&mut tx, kind, role, revision)
            .await
            .map_err(internal)?
        else {
            return Err(Error::conflict(STALE_REVISION));
        };
        tx.commit().await.map_err(internal)?;
        Ok(next)
    }

    /// Every declared kind with its role count, by name.
    pub(crate) async fn kinds(&self) -> Result<Vec<KindEntry>, Error> {
        self.store.kinds().await.map_err(internal)
    }

    /// The kind's roles by name, or NotFound [`UNKNOWN_KIND`].
    pub(crate) async fn roles_of_kind(&self, kind: &str) -> Result<Vec<RoleEntry>, Error> {
        check_name("kind", kind)?;
        self.kind_now(kind).await?;
        self.store.roles_of_kind(kind).await.map_err(internal)
    }

    /// A page of the kind's global roles, by principal.
    pub(crate) async fn global_holders_page(
        &self,
        kind: &str,
        cursor: Option<&str>,
        limit: u32,
    ) -> Result<HoldersPage, Error> {
        check_name("kind", kind)?;
        let after = cursor.map(decode_global_cursor).transpose()?;
        let limit = page_limit(limit)?;
        self.kind_now(kind).await?;
        let mut rows = self
            .store
            .global_holders_page(kind, after.as_ref().map(|(k, id)| (k.as_str(), id.as_str())), limit as i64 + 1)
            .await
            .map_err(internal)?;
        let next = cut_page(&mut rows, limit).map(|(k, id, _)| encode_cursor(GLOBAL_CURSOR, &[k.as_str(), id.as_str()]));
        let holders = rows
            .into_iter()
            .map(|(k, id, role)| Ok(Holder { principal: principal_of(&k, id)?, role, global: true }))
            .collect::<Result<_, Error>>()?;
        Ok(HoldersPage { holders, next })
    }

    /// A page of the kind's grants, by resource then principal, on `resource` and of
    /// `principal` when given.
    pub(crate) async fn grants_page(
        &self,
        kind: &str,
        resource: Option<&str>,
        principal: Option<&Principal>,
        cursor: Option<&str>,
        limit: u32,
    ) -> Result<GrantsPage, Error> {
        check_name("kind", kind)?;
        if let Some(resource) = resource {
            check_resource(resource)?;
        }
        let principal = principal.map(query_principal).transpose()?;
        let after = cursor.map(decode_grants_cursor).transpose()?;
        let limit = page_limit(limit)?;
        self.kind_now(kind).await?;
        let mut rows = self
            .store
            .grants_page(
                kind,
                resource,
                principal.as_ref().map(|(k, id)| (*k, id.as_str())),
                after.as_ref().map(|(r, k, id)| (r.as_str(), k.as_str(), id.as_str())),
                limit as i64 + 1,
            )
            .await
            .map_err(internal)?;
        let next = cut_page(&mut rows, limit).map(|(r, k, id, _)| grants_cursor(r, k, id));
        let grants = rows
            .into_iter()
            .map(|(resource, k, id, role)| Ok(GrantEntry { resource, principal: principal_of(&k, id)?, role }))
            .collect::<Result<_, Error>>()?;
        Ok(GrantsPage { grants, next })
    }

    /// The principal's global role and its role on `resource`, each with its answer, as the
    /// stored (principal_kind, principal_id); NotFound [`UNKNOWN_KIND`] for an undeclared kind.
    async fn answer(
        &self,
        principal: &Principal,
        kind: &str,
        resource: Option<&str>,
    ) -> Result<((&'static str, String), Option<HeldRole>, Option<HeldRole>), Error> {
        let (principal_kind, principal_id) = query_principal(principal)?;
        check_name("kind", kind)?;
        if let Some(resource) = resource {
            check_resource(resource)?;
        }
        let (_, global, on_resource) = self
            .store
            .actions(kind, principal_kind, &principal_id, resource)
            .await
            .map_err(internal)?
            .ok_or_else(unknown_kind)?;
        Ok(((principal_kind, principal_id), global, on_resource))
    }

    /// The effective preview: [`AuthzQuery::actions`]' answer with the roles behind it.
    pub(crate) async fn explain(
        &self,
        principal: &Principal,
        kind: &str,
        resource: Option<&str>,
    ) -> Result<Explanation, Error> {
        let ((principal_kind, principal_id), global, resource) = self.answer(principal, kind, resource).await?;
        let purged = if principal_kind == USER {
            let mut conn = self.store.pool.acquire().await.map_err(internal)?;
            self.store.is_player_purged_tx(&mut conn, &principal_id).await.map_err(internal)?
        } else {
            false
        };
        Ok(Explanation { global, resource, purged })
    }

    async fn resource_servers(&self) -> Result<Vec<ResourceServerRow>, Error> {
        let mut conn = self.store.pool.acquire().await.map_err(internal)?;
        self.store.resource_servers(&mut conn).await.map_err(internal)
    }

    /// The catalog of a resource server's kind and the principal's global role and its role on
    /// `resource` there.
    async fn held_on_server(
        &self,
        kind: &str,
        principal: (&str, &str),
        resource: Option<&str>,
    ) -> Result<(Vec<String>, Option<HeldRole>, Option<HeldRole>), Error> {
        self.store
            .actions(kind, principal.0, principal.1, resource)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::internal("authz: a resource server of an undeclared kind"))
    }
}

#[async_trait]
impl AuthzCatalog for Service {
    async fn declare_kind(&self, kind: String, owner: String, actions: Vec<String>) -> Result<(), Error> {
        check_name("kind", &kind)?;
        check_name("owner", &owner)?;
        let actions = action_set(actions)?;

        // The boot-time redeclaration: an unchanged set writes nothing. The set is stored sorted.
        if let Some(row) = self.store.kind(&kind).await.map_err(internal)? {
            if row.owner != owner {
                return Err(Error::conflict(KIND_OWNED_ELSEWHERE));
            }
            if row.actions == actions {
                return Ok(());
            }
        }

        // Two rounds: a first declaration that loses the insert race reads the winner's row.
        for _ in 0..2 {
            let mut tx = self.begin().await?;
            let Some(row) = self.store.kind_tx(&mut tx, &kind, Lock::Update).await.map_err(internal)? else {
                if !self
                    .store
                    .insert_kind_tx(&mut tx, &kind, &owner, &actions, CREATOR_ROLE)
                    .await
                    .map_err(internal)?
                {
                    continue;
                }
                // Every role insert checks its kind first, so an undeclared kind has no roles.
                if self
                    .store
                    .insert_role_tx(&mut tx, &kind, CREATOR_ROLE, &[], true)
                    .await
                    .map_err(internal)?
                    .is_none()
                {
                    return Err(Error::internal("authz: creator role exists for an undeclared kind"));
                }
                return tx.commit().await.map_err(internal);
            };
            if row.owner != owner {
                return Err(Error::conflict(KIND_OWNED_ELSEWHERE));
            }
            if row.actions != actions {
                self.store.set_kind_actions_tx(&mut tx, &kind, &actions).await.map_err(internal)?;
            }
            return tx.commit().await.map_err(internal);
        }
        Err(Error::internal("authz: declare_kind found no row after a lost insert"))
    }

    async fn declare_resource_server(&self, kind: String, owner: String, server: ResourceServer) -> Result<(), Error> {
        check_name("kind", &kind)?;
        check_name("owner", &owner)?;
        server.validate()?;

        let mut tx = self.begin().await?;
        self.store
            .lock_wait_tx(&mut tx, resource_servers_lock_key(), self.lock_wait)
            .await
            .map_err(busy_or_internal)?;
        let row = self
            .store
            .kind_tx(&mut tx, &kind, Lock::None)
            .await
            .map_err(busy_or_internal)?
            .ok_or_else(unknown_kind)?;
        if row.owner != owner {
            return Err(Error::conflict(KIND_OWNED_ELSEWHERE));
        }
        check_in_catalog(&row, &server.actions)?;
        let audience = canonical_audience(&server.audience);
        for other in self.store.resource_servers(&mut tx).await.map_err(busy_or_internal)? {
            if other.kind == kind {
                continue;
            }
            if canonical_audience(&other.server.audience) == audience {
                return Err(Error::conflict(AUDIENCE_TAKEN));
            }
            if resource_templates_overlap(&other.server.resource_template, &server.resource_template)? {
                return Err(Error::conflict(RESOURCE_TEMPLATE_OVERLAPS));
            }
        }
        self.store
            .upsert_resource_server_tx(&mut tx, &kind, &server)
            .await
            .map_err(busy_or_internal)?;
        tx.commit().await.map_err(internal)
    }
}

#[async_trait]
impl AuthzWrite for Service {
    async fn grant(&self, kind: String, resource: String, principal: Principal, role: String) -> Result<(), Error> {
        self.grant_role(kind, resource, principal, Some(role)).await
    }

    async fn revoke(&self, kind: String, resource: String, principal: Principal) -> Result<(), Error> {
        self.delete_grant(&kind, &resource, &principal, None).await.map(drop)
    }

    async fn grant_creator(&self, kind: String, resource: String, principal: Principal) -> Result<(), Error> {
        self.grant_role(kind, resource, principal, None).await
    }

    async fn drop_resource(&self, kind: String, resource: String) -> Result<(), Error> {
        check_name("kind", &kind)?;
        check_resource(&resource)?;
        let mut tx = self.begin().await?;
        self.store.lock_tx(&mut tx, resource_lock_key(&kind, &resource)).await.map_err(internal)?;
        self.kind_in(&mut tx, &kind, Lock::None).await?;
        self.store.drop_resource_tx(&mut tx, &kind, &resource).await.map_err(internal)?;
        tx.commit().await.map_err(internal)
    }
}

/// Every query validates its whole input before its first statement. Holder answers leave out
/// a user authz has recorded as deleted; every action list is filtered by the kind's current
/// catalog in SQL (`store::ROLE_ANSWER`).
#[async_trait]
impl AuthzQuery for Service {
    async fn actions(&self, principal: Principal, kind: String, resource: Option<String>) -> Result<Actions, Error> {
        let (_, global, on_resource) = self.answer(&principal, &kind, resource.as_deref()).await?;
        let actions = |held: Option<HeldRole>| held.map(|h| h.actions).unwrap_or_default();
        Ok(Actions { global: actions(global), resource: actions(on_resource) })
    }

    async fn resources_for(
        &self,
        principal: Principal,
        kind: String,
        action: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<Resources, Error> {
        let (principal_kind, principal_id) = query_principal(&principal)?;
        check_name("kind", &kind)?;
        check_name("action", &action)?;
        let after = cursor.as_deref().map(decode_resources_cursor).transpose()?;
        let limit = page_limit(limit)?;
        let (in_catalog, global) = self
            .store
            .action_scope(&kind, &action, principal_kind, &principal_id)
            .await
            .map_err(internal)?
            .ok_or_else(unknown_kind)?;
        if !in_catalog {
            return Err(Error::invalid(UNKNOWN_ACTION));
        }
        if global {
            return Ok(Resources::All);
        }
        let mut resources = self
            .store
            .resources_page(&kind, &action, principal_kind, &principal_id, after.as_deref(), limit as i64 + 1)
            .await
            .map_err(internal)?;
        let next = cut_page(&mut resources, limit).map(|r| encode_cursor(RESOURCES_CURSOR, &[r.as_str()]));
        Ok(Resources::Only { resources, next })
    }

    async fn holders(
        &self,
        kind: String,
        resource: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<HoldersPage, Error> {
        check_name("kind", &kind)?;
        check_resource(&resource)?;
        let after = cursor.as_deref().map(decode_holders_cursor).transpose()?;
        let limit = page_limit(limit)?;
        self.kind_now(&kind).await?;
        let mut rows = self
            .store
            .holders_page(&kind, &resource, after.as_ref().map(|(k, id)| (k.as_str(), id.as_str())), limit as i64 + 1)
            .await
            .map_err(internal)?;
        let next = cut_page(&mut rows, limit).map(|(k, id, _)| encode_cursor(HOLDERS_CURSOR, &[k.as_str(), id.as_str()]));
        let holders = rows
            .into_iter()
            .map(|(k, id, role)| Ok(Holder { principal: principal_of(&k, id)?, role, global: false }))
            .collect::<Result<_, Error>>()?;
        Ok(HoldersPage { holders, next })
    }

    async fn holders_of_kind(&self, kind: String, cursor: Option<String>, limit: u32) -> Result<HoldersPage, Error> {
        check_name("kind", &kind)?;
        let after = cursor.as_deref().map(decode_holders_of_kind_cursor).transpose()?;
        let limit = page_limit(limit)?;
        self.kind_now(&kind).await?;
        let mut rows = self
            .store
            .holders_of_kind_page(
                &kind,
                after.as_ref().map(|(k, id, g, role)| (k.as_str(), id.as_str(), *g, role.as_str())),
                limit as i64 + 1,
            )
            .await
            .map_err(internal)?;
        let next = cut_page(&mut rows, limit).map(|(k, id, global, role)| {
            encode_cursor(HOLDERS_OF_KIND_CURSOR, &[k.as_str(), if *global { "g" } else { "r" }, role.as_str(), id.as_str()])
        });
        let holders = rows
            .into_iter()
            .map(|(k, id, global, role)| Ok(Holder { principal: principal_of(&k, id)?, role, global }))
            .collect::<Result<_, Error>>()?;
        Ok(HoldersPage { holders, next })
    }

    async fn resource_access(&self, principal: Principal, resource: String) -> Result<ResourceAccess, Error> {
        let (principal_kind, principal_id) = query_principal(&principal)?;
        if resource.len() > MAX_RESOURCE_URL_BYTES {
            return Ok(ResourceAccess::NotAResource);
        }
        let servers = self.resource_servers().await?;
        let (stored, id) = match matching(&servers, &resource).as_slice() {
            [] => return Ok(ResourceAccess::NotAResource),
            [found] => *found,
            _ => return Err(Error::internal("authz: two resource servers admit one resource")),
        };
        let (catalog, global, on_resource) =
            self.held_on_server(&stored.kind, (principal_kind, &principal_id), Some(id)).await?;
        let server = &stored.server;
        let Some(permission) = server_permission(server, catalog, &[global, on_resource]) else {
            return Ok(ResourceAccess::Denied);
        };
        let resource_id = render(&server.resource_id_template, id);
        let grant = ResourceGrant { resource_id, permission };
        let root_domains = server.root_domains.clone();
        Ok(ResourceAccess::Granted { audience: server.audience.clone(), root_domains, grant })
    }

    async fn audience_access(&self, principal: Principal, audience: String) -> Result<ResourceAccess, Error> {
        let (principal_kind, principal_id) = query_principal(&principal)?;
        if audience.len() > MAX_RESOURCE_AUDIENCE_BYTES {
            return Err(Error::invalid(format!("audience: at most {MAX_RESOURCE_AUDIENCE_BYTES} bytes")));
        }
        let servers = self.resource_servers().await?;
        let wanted = canonical_audience(&audience);
        let found: Vec<&ResourceServerRow> =
            servers.iter().filter(|row| canonical_audience(&row.server.audience) == wanted).collect();
        let stored = match found.as_slice() {
            [] => return Ok(ResourceAccess::NotAResource),
            [found] => *found,
            _ => return Err(Error::internal("authz: two resource servers share one audience")),
        };
        let (catalog, global, _) = self.held_on_server(&stored.kind, (principal_kind, &principal_id), None).await?;
        let server = &stored.server;
        let Some(permission) = server_permission(server, catalog, &[global]) else {
            return Ok(ResourceAccess::Denied);
        };
        let grant = ResourceGrant { resource_id: server.resource_wildcard.clone(), permission };
        let root_domains = server.root_domains.clone();
        Ok(ResourceAccess::Granted { audience: server.audience.clone(), root_domains, grant })
    }
}
