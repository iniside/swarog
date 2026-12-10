//! The member ops of `loreapi::Player`: a repository's members, adding one, changing a member's
//! role and removing one. A caller manages members with `admin` or `owner` on the repository and
//! gives a role, or changes or removes a member's, only when it holds every stored action of each
//! role involved ([`covers`]); every write goes through authz's checked grant or revoke against
//! the role the caller was shown.
//! A change or remove passes authz `keep` = `owner`, so authz refuses, under its own lock on the
//! resource, a write that would leave no player holding `owner` there ([`LAST_OWNER`]). The admin
//! Access tab's writes are operator actions and keep no last owner.

use std::collections::HashMap;

use accountsapi::MAX_LOOKUP_IDS;
use authzapi::{Actions, Principal, PrincipalKind, RoleInfo};
use loreapi::{Member, Members, MAX_HANDLE_BYTES, MAX_PLAYER_ID_BYTES, MAX_ROLE_BYTES};
use opsapi::Error;

use crate::admin::{holders_on, is_conflict, offered, UNKNOWN_PLAYER_NAME};
use crate::catalog::KIND;
use crate::player::LorePlayer;
use crate::service::{from_hex, holds, internal, ADMIN_ACTION, MALFORMED_ID, OWNER_ACTION, READ, UNKNOWN_REPOSITORY};

/// Forbidden: the caller holds neither `admin` nor `owner` on the repository.
pub(crate) const MAY_NOT_MANAGE: &str = "lore: managing members needs admin or owner on the repository";
/// Forbidden: the role holds an action the caller does not hold on the repository.
pub(crate) const ROLE_NOT_HELD: &str = "lore: the role has actions you do not hold on the repository";
/// Invalid: no role of that name can be given on a repository.
pub(crate) const NOT_A_ROLE: &str = "lore: not a role a member can be given";
/// Invalid: the handle is over [`MAX_HANDLE_BYTES`].
pub(crate) const MALFORMED_HANDLE: &str = "lore: malformed handle";
/// Invalid: the role is over [`MAX_ROLE_BYTES`].
pub(crate) const MALFORMED_ROLE: &str = "lore: malformed role";
/// Invalid: no player has the handle.
pub(crate) const UNKNOWN_HANDLE: &str = "lore: no player has that handle";
/// Conflict: the player already holds a role on the repository.
pub(crate) const ALREADY_MEMBER: &str =
    "lore: that player already holds a role on this repository; reload the members to change it";
/// Invalid: the player id is empty or over [`MAX_PLAYER_ID_BYTES`].
pub(crate) const MALFORMED_PLAYER: &str = "lore: malformed player id";
/// Forbidden: the member's current role holds an action the caller does not hold on the repository.
pub(crate) const MEMBER_ROLE_NOT_HELD: &str = "lore: that member's role has actions you do not hold on the repository";
/// Conflict: the member's role is not the one the caller was shown, or the player holds none.
pub(crate) const MEMBER_CHANGED: &str =
    "lore: that member's role changed since the members were shown; reload the members and try again";
/// Conflict: the change or remove would leave the repository with no player holding owner.
pub(crate) const LAST_OWNER: &str = "lore: that member is the repository's last owner; give another member a role \
     holding owner first, or delete the repository";

const _: () = assert!(MAX_HANDLE_BYTES == accountsapi::MAX_HANDLE_BYTES);
const _: () = assert!(MAX_ROLE_BYTES == authzapi::MAX_NAME_BYTES);
const _: () = assert!(MAX_PLAYER_ID_BYTES == authzapi::MAX_PRINCIPAL_ID_BYTES);

/// Whether `held` holds every stored action of `role`, so its holder may give the role, or change
/// or remove a member holding it.
fn covers(held: &Actions, role: &RoleInfo) -> bool {
    role.actions.iter().all(|action| holds(held, action))
}

/// The role `name` of `roles`; a role `roles` lacks (deleted meanwhile) holds nothing.
fn role_named(roles: &[RoleInfo], name: &str) -> RoleInfo {
    let found = roles.iter().find(|r| r.name == name);
    found.cloned().unwrap_or_else(|| RoleInfo { name: name.to_string(), actions: Vec::new() })
}

impl LorePlayer {
    /// The caller's actions on `repository` (global ones included) and every role of the kind as
    /// authz stores it, the ones never offered included ([`offered`] picks a role choice).
    /// NotFound unless the caller reads a granted repository; Forbidden without admin or owner.
    async fn managed(&self, caller: &Principal, repository: &str) -> Result<(Actions, Vec<RoleInfo>), Error> {
        let id = from_hex(repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        let registration = self.store.registration(&id).await.map_err(internal)?;
        if !registration.is_some_and(|r| r.granted) {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        let held = self.query.actions(caller.clone(), KIND.to_string(), Some(repository.to_string())).await?;
        if !holds(&held, READ) {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        if !holds(&held, ADMIN_ACTION) && !holds(&held, OWNER_ACTION) {
            return Err(Error::forbidden(MAY_NOT_MANAGE));
        }
        let roles = self.query.roles(KIND.to_string()).await?;
        Ok((held, roles))
    }

    /// The handles of `ids`, in batches accounts takes; a player accounts no longer knows is
    /// named as deleted.
    async fn handles(&self, ids: Vec<String>) -> Result<HashMap<String, String>, Error> {
        let mut handles = HashMap::new();
        for batch in ids.chunks(MAX_LOOKUP_IDS) {
            let found = self.players.players_by_id(batch.to_vec()).await?;
            handles.extend(found.into_iter().map(|p| (p.player_id, p.handle)));
        }
        Ok(handles)
    }

    pub(crate) async fn list_members(&self, caller: Principal, repository: String) -> Result<Members, Error> {
        let (actions, roles) = self.managed(&caller, &repository).await?;
        let held: Vec<(String, String)> = holders_on(self.query.as_ref(), &repository)
            .await?
            .into_iter()
            .filter(|h| !h.global && h.principal.kind == PrincipalKind::User)
            .map(|h| (h.principal.id, h.role))
            .collect();
        let handles = self.handles(held.iter().map(|(id, _)| id.clone()).collect()).await?;
        let mut members: Vec<Member> = held
            .into_iter()
            .map(|(player, role)| {
                let handle = handles.get(&player).cloned().unwrap_or_else(|| UNKNOWN_PLAYER_NAME.to_string());
                Member { player, handle, role }
            })
            .collect();
        members.sort_by(|a, b| (a.handle.to_lowercase(), &a.player).cmp(&(b.handle.to_lowercase(), &b.player)));
        let grantable = offered(roles).into_iter().filter(|r| covers(&actions, r)).map(|r| r.name).collect();
        Ok(Members { members, grantable })
    }

    pub(crate) async fn add(&self, caller: Principal, repository: String, handle: String, role: String) -> Result<Member, Error> {
        if handle.len() > MAX_HANDLE_BYTES {
            return Err(Error::invalid(MALFORMED_HANDLE));
        }
        if role.len() > MAX_ROLE_BYTES {
            return Err(Error::invalid(MALFORMED_ROLE));
        }
        let (held, roles) = self.managed(&caller, &repository).await?;
        let Some(info) = offered(roles).into_iter().find(|r| r.name == role) else {
            return Err(Error::invalid(NOT_A_ROLE));
        };
        if !covers(&held, &info) {
            return Err(Error::forbidden(ROLE_NOT_HELD));
        }
        let Some(found) = self.players.find_by_handle(handle).await? else {
            return Err(Error::invalid(UNKNOWN_HANDLE));
        };
        let principal = Principal { kind: PrincipalKind::User, id: found.player_id.clone() };
        let granted = self.write.grant_checked(KIND.to_string(), repository.clone(), principal, None, role.clone(), None);
        let granted = granted.await;
        match granted {
            Ok(()) => {}
            Err(e) if is_conflict(&e, authzapi::ALREADY_GRANTED) => return Err(Error::conflict(ALREADY_MEMBER)),
            Err(e) => return Err(member_write(e)),
        }
        tracing::info!(repository = %repository, by = %caller.id, player = %found.player_id, role = %role, "lore: member added");
        Ok(Member { player: found.player_id, handle: found.handle, role })
    }

    /// The member `player` a change or remove acts on: the caller manages the repository
    /// ([`Self::managed`]), `player` holds `shown_role` there (else Conflict [`MEMBER_CHANGED`]) and
    /// the caller holds every action of that role as authz stores it, a role never offered included
    /// (else Forbidden [`MEMBER_ROLE_NOT_HELD`]). It holds no transaction: authz's checked write
    /// refuses a role changed since, and its `keep` the loss of the last player holding `owner`.
    async fn target(&self, caller: &Principal, repository: &str, player: &str, shown_role: &str) -> Result<Target, Error> {
        if player.is_empty() || player.len() > MAX_PLAYER_ID_BYTES {
            return Err(Error::invalid(MALFORMED_PLAYER));
        }
        if shown_role.len() > MAX_ROLE_BYTES {
            return Err(Error::invalid(MALFORMED_ROLE));
        }
        let (held, roles) = self.managed(caller, repository).await?;
        let current = holders_on(self.query.as_ref(), repository)
            .await?
            .into_iter()
            .find(|h| !h.global && h.principal.kind == PrincipalKind::User && h.principal.id == player)
            .map(|h| h.role);
        let Some(current) = current.filter(|role| role == shown_role) else {
            return Err(Error::conflict(MEMBER_CHANGED));
        };
        if !covers(&held, &role_named(&roles, &current)) {
            return Err(Error::forbidden(MEMBER_ROLE_NOT_HELD));
        }
        let principal = Principal { kind: PrincipalKind::User, id: player.to_string() };
        Ok(Target { held, roles, principal })
    }

    pub(crate) async fn change(
        &self,
        caller: Principal,
        repository: String,
        player: String,
        role: String,
        shown_role: String,
    ) -> Result<Member, Error> {
        if role.len() > MAX_ROLE_BYTES {
            return Err(Error::invalid(MALFORMED_ROLE));
        }
        let target = self.target(&caller, &repository, &player, &shown_role).await?;
        let Some(info) = offered(target.roles).into_iter().find(|r| r.name == role) else {
            return Err(Error::invalid(NOT_A_ROLE));
        };
        if !covers(&target.held, &info) {
            return Err(Error::forbidden(ROLE_NOT_HELD));
        }
        if role != shown_role {
            let granted = self.write.grant_checked(
                KIND.to_string(),
                repository.clone(),
                target.principal,
                Some(shown_role),
                role.clone(),
                Some(OWNER_ACTION.to_string()),
            );
            granted.await.map_err(member_write)?;
            tracing::info!(repository = %repository, by = %caller.id, player = %player, role = %role, "lore: member role changed");
        }
        let handle = self.handles(vec![player.clone()]).await?.remove(&player);
        Ok(Member { player, handle: handle.unwrap_or_else(|| UNKNOWN_PLAYER_NAME.to_string()), role })
    }

    pub(crate) async fn remove(&self, caller: Principal, repository: String, player: String, shown_role: String) -> Result<(), Error> {
        let target = self.target(&caller, &repository, &player, &shown_role).await?;
        let keep = Some(OWNER_ACTION.to_string());
        let removed = self.write.revoke_checked(KIND.to_string(), repository.clone(), target.principal, shown_role, keep);
        removed.await.map_err(member_write)?;
        tracing::info!(repository = %repository, by = %caller.id, player = %player, "lore: member removed");
        Ok(())
    }
}

/// A member a change or remove acts on, as [`LorePlayer::target`] checked it.
struct Target {
    /// The caller's actions on the repository.
    held: Actions,
    /// Every role of the kind, as authz stores it.
    roles: Vec<RoleInfo>,
    principal: Principal,
}

/// authz's refusal of a member write: a dropped resource (the repository deleted meanwhile) as
/// NotFound, "the grant changed" as a Conflict asking the caller to reload the members, "the last
/// holder" of `owner` as Conflict [`LAST_OWNER`]; any other error as it is.
fn member_write(e: Error) -> Error {
    if is_conflict(&e, authzapi::LAST_HOLDER) {
        return Error::conflict(LAST_OWNER);
    }
    if is_conflict(&e, authzapi::RESOURCE_DROPPED) {
        return Error::not_found(UNKNOWN_REPOSITORY);
    }
    if is_conflict(&e, authzapi::GRANT_CHANGED) {
        return Error::conflict(MEMBER_CHANGED);
    }
    e
}
