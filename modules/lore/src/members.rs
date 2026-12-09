//! The member ops of `loreapi::Player`: a repository's members, adding one, changing a member's
//! role and removing one. A caller manages members with `admin` or `owner` on the repository and
//! gives a role, or changes or removes a member's, only under the level rule of [`may_grant`];
//! every write goes through authz's checked grant or revoke against the role the caller was shown.
//! A change or remove runs under the repository's members lock, so the last member holding
//! `owner` there is never taken away by two concurrent calls that each saw another.

use std::collections::HashMap;

use accountsapi::MAX_LOOKUP_IDS;
use authzapi::{Actions, Principal, PrincipalKind, RoleInfo};
use loreapi::{Member, Members, MAX_HANDLE_BYTES, MAX_PLAYER_ID_BYTES, MAX_ROLE_BYTES};
use opsapi::Error;

use crate::admin::{holders_on, is_conflict, offered, UNKNOWN_PLAYER_NAME};
use crate::catalog::{KIND, PRESET_ROLES};
use crate::player::LorePlayer;
use crate::service::{from_hex, holds, internal, ADMIN_ACTION, MALFORMED_ID, OWNER_ACTION, READ, UNKNOWN_REPOSITORY};

/// Forbidden: the caller holds neither `admin` nor `owner` on the repository.
pub(crate) const MAY_NOT_MANAGE: &str = "lore: managing members needs admin or owner on the repository";
/// Forbidden: the preset role is above the caller's own level on the repository.
pub(crate) const ABOVE_LEVEL: &str = "lore: the role is above your own on the repository";
/// Forbidden: the role holds owner, or is not a preset, and the caller does not hold owner.
pub(crate) const NEEDS_OWNER: &str = "lore: giving this role needs owner on the repository";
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
/// Forbidden: the member's current preset role is above the caller's own level.
pub(crate) const MEMBER_ABOVE_LEVEL: &str = "lore: that member's role is above your own on the repository";
/// Forbidden: the member's current role holds owner, or is not a preset, and the caller does not
/// hold owner.
pub(crate) const MEMBER_NEEDS_OWNER: &str = "lore: changing or removing that member needs owner on the repository";
/// Conflict: the member's role is not the one the caller was shown, or the player holds none.
pub(crate) const MEMBER_CHANGED: &str =
    "lore: that member's role changed since the members were shown; reload the members and try again";
/// Conflict: the change or remove would leave the repository with no member holding owner.
pub(crate) const LAST_OWNER: &str = "lore: that member is the repository's last owner; give another member a role \
     holding owner first, or delete the repository";

const _: () = assert!(MAX_HANDLE_BYTES == accountsapi::MAX_HANDLE_BYTES);
const _: () = assert!(MAX_ROLE_BYTES == authzapi::MAX_NAME_BYTES);
const _: () = assert!(MAX_PLAYER_ID_BYTES == authzapi::MAX_PRINCIPAL_ID_BYTES);

/// The caller's standing on a repository it may manage.
struct Standing {
    /// The rank in [`PRESET_ROLES`] of the highest preset whose stored actions the caller all holds.
    level: Option<usize>,
    owner: bool,
}

/// The highest preset of `roles` whose actions `held` all holds, by its rank in [`PRESET_ROLES`];
/// a preset missing from `roles` is skipped.
fn level(roles: &[RoleInfo], held: &Actions) -> Option<usize> {
    PRESET_ROLES.iter().enumerate().rev().find_map(|(rank, (name, _))| {
        let role = roles.iter().find(|r| r.name == *name)?;
        role.actions.iter().all(|action| holds(held, action)).then_some(rank)
    })
}

fn holds_owner(role: &RoleInfo) -> bool {
    role.actions.iter().any(|action| action == OWNER_ACTION)
}

/// The role `name` of `roles`; a role `roles` lacks (deleted, or never offered) holds nothing.
fn role_named(roles: &[RoleInfo], name: &str) -> RoleInfo {
    let found = roles.iter().find(|r| r.name == name);
    found.cloned().unwrap_or_else(|| RoleInfo { name: name.to_string(), actions: Vec::new() })
}

/// Whether `standing` may give `role`: a preset only at or below the caller's level, and a role
/// holding owner, or one outside the presets, only by a caller holding owner.
fn may_grant(role: &RoleInfo, standing: &Standing) -> Result<(), &'static str> {
    let rank = PRESET_ROLES.iter().position(|(name, _)| *name == role.name);
    if (holds_owner(role) || rank.is_none()) && !standing.owner {
        return Err(NEEDS_OWNER);
    }
    match (rank, standing.level) {
        (Some(rank), Some(level)) if rank <= level => Ok(()),
        (Some(_), _) => Err(ABOVE_LEVEL),
        (None, _) => Ok(()),
    }
}

impl LorePlayer {
    /// The resource `repository` names, and the caller's standing there with lore's roles.
    /// NotFound unless the caller reads a granted repository; Forbidden without admin or owner.
    async fn managed(&self, caller: &Principal, repository: &str) -> Result<(Standing, Vec<RoleInfo>), Error> {
        let id = from_hex(repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        match self.store.registration(&id).await.map_err(internal)? {
            Some(r) if r.granted => {}
            _ => return Err(Error::not_found(UNKNOWN_REPOSITORY)),
        }
        let held = self.query.actions(caller.clone(), KIND.to_string(), Some(repository.to_string())).await?;
        if !holds(&held, READ) {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        if !holds(&held, ADMIN_ACTION) && !holds(&held, OWNER_ACTION) {
            return Err(Error::forbidden(MAY_NOT_MANAGE));
        }
        let roles = offered(self.query.roles(KIND.to_string()).await?);
        let standing = Standing { level: level(&roles, &held), owner: holds(&held, OWNER_ACTION) };
        Ok((standing, roles))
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
        let (standing, roles) = self.managed(&caller, &repository).await?;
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
        let grantable = roles.into_iter().filter(|r| may_grant(r, &standing).is_ok()).map(|r| r.name).collect();
        Ok(Members { members, grantable })
    }

    pub(crate) async fn add(&self, caller: Principal, repository: String, handle: String, role: String) -> Result<Member, Error> {
        if handle.len() > MAX_HANDLE_BYTES {
            return Err(Error::invalid(MALFORMED_HANDLE));
        }
        if role.len() > MAX_ROLE_BYTES {
            return Err(Error::invalid(MALFORMED_ROLE));
        }
        let (standing, roles) = self.managed(&caller, &repository).await?;
        let Some(info) = roles.iter().find(|r| r.name == role) else {
            return Err(Error::invalid(NOT_A_ROLE));
        };
        may_grant(info, &standing).map_err(Error::forbidden)?;
        let Some(found) = self.players.find_by_handle(handle).await? else {
            return Err(Error::invalid(UNKNOWN_HANDLE));
        };
        let principal = Principal { kind: PrincipalKind::User, id: found.player_id.clone() };
        let granted = self.write.grant_checked(KIND.to_string(), repository.clone(), principal, None, role.clone()).await;
        match granted {
            Ok(()) => {}
            Err(e) if is_conflict(&e, authzapi::ALREADY_GRANTED) => return Err(Error::conflict(ALREADY_MEMBER)),
            Err(e) => return Err(e),
        }
        tracing::info!(repository = %repository, by = %caller.id, player = %found.player_id, role = %role, "lore: member added");
        Ok(Member { player: found.player_id, handle: found.handle, role })
    }

    /// Takes the repository's members lock, then checks the caller may change or remove the role
    /// `shown_role` of `player` there: it manages the repository ([`Self::managed`]), `player`
    /// holds `shown_role` there (else Conflict [`MEMBER_CHANGED`]) and that role passes
    /// [`may_grant`] for the caller (else Forbidden). Every member change and remove holds the
    /// lock from before it reads the holders to after its authz write, so the last owner count
    /// and the write are one step. The admin Access tab's writes are operator actions: they
    /// neither take this lock nor keep a last owner.
    async fn target(&self, caller: &Principal, repository: &str, player: &str, shown_role: &str) -> Result<Target, Error> {
        if player.is_empty() || player.len() > MAX_PLAYER_ID_BYTES {
            return Err(Error::invalid(MALFORMED_PLAYER));
        }
        if shown_role.len() > MAX_ROLE_BYTES {
            return Err(Error::invalid(MALFORMED_ROLE));
        }
        from_hex(repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        let mut lock = self.store.pool.begin().await.map_err(internal)?;
        self.store.lock_members_tx(&mut lock, repository).await.map_err(internal)?;
        let (standing, roles) = self.managed(caller, repository).await?;
        let mut current = None;
        let mut owners = 0;
        for holder in holders_on(self.query.as_ref(), repository).await?.into_iter().filter(|h| !h.global) {
            // A global holder never counts: the bridge's global creator role holds owner on every
            // repository, so counting it would let the last real owner go.
            if holds_owner(&role_named(&roles, &holder.role)) {
                owners += 1;
            }
            if holder.principal.kind == PrincipalKind::User && holder.principal.id == player {
                current = Some(holder.role);
            }
        }
        let Some(current) = current.filter(|role| role == shown_role) else {
            return Err(Error::conflict(MEMBER_CHANGED));
        };
        let current = role_named(&roles, &current);
        may_grant(&current, &standing).map_err(|refusal| {
            Error::forbidden(if refusal == ABOVE_LEVEL { MEMBER_ABOVE_LEVEL } else { MEMBER_NEEDS_OWNER })
        })?;
        let last_owner = holds_owner(&current) && owners == 1;
        let principal = Principal { kind: PrincipalKind::User, id: player.to_string() };
        Ok(Target { lock, standing, roles, principal, last_owner })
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
        let Some(info) = target.roles.iter().find(|r| r.name == role) else {
            return Err(Error::invalid(NOT_A_ROLE));
        };
        may_grant(info, &target.standing).map_err(Error::forbidden)?;
        if target.last_owner && !holds_owner(info) {
            return Err(Error::conflict(LAST_OWNER));
        }
        if role != shown_role {
            let principal = target.principal.clone();
            let granted = self.write.grant_checked(KIND.to_string(), repository.clone(), principal, Some(shown_role), role.clone());
            granted.await.map_err(member_changed)?;
            tracing::info!(repository = %repository, by = %caller.id, player = %player, role = %role, "lore: member role changed");
        }
        target.lock.commit().await.map_err(internal)?;
        let handle = self.handles(vec![player.clone()]).await?.remove(&player);
        Ok(Member { player, handle: handle.unwrap_or_else(|| UNKNOWN_PLAYER_NAME.to_string()), role })
    }

    pub(crate) async fn remove(&self, caller: Principal, repository: String, player: String, shown_role: String) -> Result<(), Error> {
        let target = self.target(&caller, &repository, &player, &shown_role).await?;
        if target.last_owner {
            return Err(Error::conflict(LAST_OWNER));
        }
        let removed = self.write.revoke_checked(KIND.to_string(), repository.clone(), target.principal.clone(), shown_role);
        removed.await.map_err(member_changed)?;
        target.lock.commit().await.map_err(internal)?;
        tracing::info!(repository = %repository, by = %caller.id, player = %player, "lore: member removed");
        Ok(())
    }
}

/// A member a change or remove acts on, checked under the members lock it holds.
struct Target {
    /// The transaction holding the repository's members lock.
    lock: sqlx::Transaction<'static, sqlx::Postgres>,
    standing: Standing,
    roles: Vec<RoleInfo>,
    principal: Principal,
    /// The member's role holds owner and no other member's role on the repository does.
    last_owner: bool,
}

/// authz's "the grant changed" as a Conflict asking the caller to reload the members; any other
/// error as it is.
fn member_changed(e: Error) -> Error {
    if is_conflict(&e, authzapi::GRANT_CHANGED) {
        return Error::conflict(MEMBER_CHANGED);
    }
    e
}
