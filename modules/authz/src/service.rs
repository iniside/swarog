//! The authz rules over [`crate::store`]: input validation at the contract caps, the player
//! existence check through accounts' `Directory`, and the lock order every write takes.
//!
//! Lock order: the resource advisory lock, then the player advisory lock, then row locks on
//! `kinds` before `roles`. A grant reads its role `FOR KEY SHARE`, which a role edit or delete
//! (`FOR UPDATE`) waits for, so a role cannot vanish under a grant that names it.

use std::collections::BTreeSet;
use std::fmt::Display;
use std::sync::{Arc, OnceLock};

use accountsapi::Directory;
use async_trait::async_trait;
use authzapi::{
    AuthzCatalog, AuthzWrite, Principal, PrincipalKind, CLIENT_PRINCIPALS_NOT_YET, CREATOR_ROLE,
    FULL_CATALOG_ROLE, KIND_OWNED_ELSEWHERE, MALFORMED_PLAYER_ID, MAX_ACTIONS, MAX_NAME_BYTES,
    MAX_PRINCIPAL_ID_BYTES, MAX_RESOURCE_BYTES, PLAYER_DELETED, RESOURCE_DROPPED, UNKNOWN_ACTION,
    UNKNOWN_KIND, UNKNOWN_PLAYER, UNKNOWN_ROLE,
};
use opsapi::Error;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use crate::store::{player_lock_key, resource_lock_key, KindRow, Lock, Store};

/// Conflict: the kind already has a role of that name.
pub const ROLE_EXISTS: &str = "authz: role exists";
/// Conflict: a grant or a global role holds the role, or it is the kind's creator role.
pub const ROLE_IN_USE: &str = "authz: role in use";
/// Conflict: the edit names a revision that is no longer current.
pub const STALE_REVISION: &str = "authz: stale revision";

/// The stored `principal_kind` of a [`PrincipalKind::User`].
const USER: &str = "user";

fn internal(e: impl Display) -> Error {
    Error::internal(e.to_string())
}

fn is_fk_violation(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db) if db.code().as_deref() == Some("23503"))
}

/// A kind, owner, action or role name: 1..=[`MAX_NAME_BYTES`] of ASCII `[a-z0-9][a-z0-9._-]*`.
pub(crate) fn check_name(field: &str, v: &str) -> Result<(), Error> {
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

/// At most [`MAX_ACTIONS`] valid action names, none repeated; the set, sorted.
pub(crate) fn check_actions(actions: Vec<String>) -> Result<Vec<String>, Error> {
    if actions.len() > MAX_ACTIONS {
        return Err(Error::invalid(format!("actions: at most {MAX_ACTIONS}")));
    }
    let mut set = BTreeSet::new();
    for a in actions {
        check_name("action", &a)?;
        if !set.insert(a) {
            return Err(Error::invalid("actions: repeated action"));
        }
    }
    Ok(set.into_iter().collect())
}

/// The stored id of a principal a write names: a `User`'s canonical uuid. The byte cap runs
/// first, so no later rule reads an oversized id.
pub(crate) fn write_principal(p: &Principal) -> Result<String, Error> {
    if p.id.len() > MAX_PRINCIPAL_ID_BYTES {
        return Err(Error::invalid(format!("principal.id: at most {MAX_PRINCIPAL_ID_BYTES} bytes")));
    }
    match p.kind {
        PrincipalKind::Client => Err(Error::invalid(CLIENT_PRINCIPALS_NOT_YET)),
        PrincipalKind::User => canonical_player_id(&p.id).ok_or_else(|| Error::invalid(MALFORMED_PLAYER_ID)),
    }
}

/// The lowercase hyphenated spelling of a 36-char hyphenated or 32-hex uuid, in any case.
fn canonical_player_id(id: &str) -> Option<String> {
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

fn unknown_kind() -> Error {
    Error::not_found(UNKNOWN_KIND)
}

/// The authz rules: [`AuthzCatalog`] and [`AuthzWrite`] on the wire, the role edits as inherent
/// methods.
pub struct Service {
    store: Store,
    /// Set once by `Authz::init`; every grant on a user reads it.
    pub(crate) directory: OnceLock<Arc<dyn Directory>>,
}

impl Service {
    pub fn new(pool: PgPool) -> Service {
        Service { store: Store { pool }, directory: OnceLock::new() }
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

    /// The kind under `lock`, or NotFound [`UNKNOWN_KIND`].
    async fn kind_in(&self, conn: &mut PgConnection, kind: &str, lock: Lock) -> Result<KindRow, Error> {
        self.store.kind_tx(conn, kind, lock).await.map_err(internal)?.ok_or_else(unknown_kind)
    }

    /// The kind outside a transaction, or NotFound [`UNKNOWN_KIND`].
    async fn kind_now(&self, kind: &str) -> Result<KindRow, Error> {
        self.store.kind(kind).await.map_err(internal)?.ok_or_else(unknown_kind)
    }

    /// Checks the role exists and holds it `FOR KEY SHARE` until commit.
    async fn hold_role(&self, conn: &mut PgConnection, kind: &str, role: &str) -> Result<(), Error> {
        match self.store.role_tx(conn, kind, role, Lock::KeyShare).await.map_err(internal)? {
            Some(_) => Ok(()),
            None => Err(Error::not_found(UNKNOWN_ROLE)),
        }
    }

    /// Fails with Conflict [`PLAYER_DELETED`]; the caller holds the player lock.
    async fn refuse_purged(&self, conn: &mut PgConnection, player_id: &str) -> Result<(), Error> {
        if self.store.is_player_purged_tx(conn, player_id).await.map_err(internal)? {
            return Err(Error::conflict(PLAYER_DELETED));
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
        let player_id = write_principal(&principal)?;
        if let Some(role) = &role {
            check_name("role", role)?;
        }
        self.require_player(&player_id).await?;

        let mut tx = self.begin().await?;
        self.store.lock_tx(&mut tx, resource_lock_key(&kind, &resource)).await.map_err(internal)?;
        self.store.lock_tx(&mut tx, player_lock_key(&player_id)).await.map_err(internal)?;
        let k = self.kind_in(&mut tx, &kind, Lock::None).await?;
        let role = role.unwrap_or(k.creator_role);
        self.hold_role(&mut tx, &kind, &role).await?;
        if self.store.is_dropped_tx(&mut tx, &kind, &resource).await.map_err(internal)? {
            return Err(Error::conflict(RESOURCE_DROPPED));
        }
        self.refuse_purged(&mut tx, &player_id).await?;
        self.store
            .upsert_grant_tx(&mut tx, &kind, &resource, USER, &player_id, &role)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }

    /// Creates a role of `kind` holding `actions`; its revision. A name the kind already has is
    /// Conflict [`ROLE_EXISTS`]; an action outside the catalog is Invalid [`UNKNOWN_ACTION`].
    pub async fn create_role(&self, kind: &str, name: &str, actions: Vec<String>) -> Result<i64, Error> {
        check_name("kind", kind)?;
        check_name("role", name)?;
        let actions = check_actions(actions)?;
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
        let actions = check_actions(actions)?;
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
    /// them, is Invalid [`FULL_CATALOG_ROLE`], checked first. A held role, or a creator role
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
        check_name("kind", kind)?;
        let player_id = write_principal(principal)?;
        check_name("role", role)?;
        self.require_player(&player_id).await?;
        let mut tx = self.begin().await?;
        self.store.lock_tx(&mut tx, player_lock_key(&player_id)).await.map_err(internal)?;
        self.kind_in(&mut tx, kind, Lock::None).await?;
        self.hold_role(&mut tx, kind, role).await?;
        self.refuse_purged(&mut tx, &player_id).await?;
        self.store
            .upsert_global_role_tx(&mut tx, kind, USER, &player_id, role)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }

    /// Removes `principal`'s global role on `kind`; removing an absent one is Ok.
    pub async fn clear_global_role(&self, kind: &str, principal: &Principal) -> Result<(), Error> {
        check_name("kind", kind)?;
        let player_id = write_principal(principal)?;
        self.kind_now(kind).await?;
        self.store.delete_global_role(kind, USER, &player_id).await.map_err(internal)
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
}

#[async_trait]
impl AuthzCatalog for Service {
    async fn declare_kind(&self, kind: String, owner: String, actions: Vec<String>) -> Result<(), Error> {
        check_name("kind", &kind)?;
        check_name("owner", &owner)?;
        let actions = check_actions(actions)?;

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
}

#[async_trait]
impl AuthzWrite for Service {
    async fn grant(&self, kind: String, resource: String, principal: Principal, role: String) -> Result<(), Error> {
        self.grant_role(kind, resource, principal, Some(role)).await
    }

    async fn revoke(&self, kind: String, resource: String, principal: Principal) -> Result<(), Error> {
        check_name("kind", &kind)?;
        check_resource(&resource)?;
        let player_id = write_principal(&principal)?;
        self.kind_now(&kind).await?;
        self.store.delete_grant(&kind, &resource, USER, &player_id).await.map_err(internal)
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
