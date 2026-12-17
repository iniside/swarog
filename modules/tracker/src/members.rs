//! The member ops of `trackerapi::User`: a project's members, adding one by handle, changing a
//! member's role and removing one. Each needs `admin` on the project, and gives a role, or changes
//! or removes a member's, only when the caller holds every project action of each role involved
//! ([`covers`]); every write goes through authz's checked grant or revoke against the role the
//! caller was shown. A change or remove passes authz `keep` = `admin`, so authz refuses, under its
//! own lock on the resource, a write that would leave no user holding `admin` there
//! ([`LAST_ADMIN`]).

use std::collections::HashMap;

use accountsapi::MAX_LOOKUP_IDS;
use authzapi::{Actions, Holder, Principal, PrincipalKind, RoleInfo, CREATOR_ROLE};
use opsapi::{Error, Status};
use trackerapi::{
    Member, Members, ADMIN, AUTHZ_KIND, DEFAULT_ROLES, MAX_HANDLE_BYTES, MAX_ROLE_BYTES, MAX_USER_ID_BYTES,
    PROJECT_CREATOR_ROLE,
};

use crate::service::{authz, holds, is_project_action, Projects, UNKNOWN_PROJECT};
use crate::store::ProjectRow;

pub(crate) const MALFORMED_HANDLE: &str = "handle: at most 133 bytes";
pub(crate) const MALFORMED_USER: &str = "user: 1 to 64 bytes";
pub(crate) const MALFORMED_ROLE: &str = "role: at most 64 bytes";
pub(crate) const UNKNOWN_HANDLE: &str = "handle: no user has it";
pub(crate) const ALREADY_MEMBER: &str = "tracker: the user already holds a role on the project; change it instead";
pub(crate) const MEMBER_CHANGED: &str = "tracker: the member's role changed since it was shown; reload the members";
pub(crate) const ROLE_NOT_HELD: &str = "tracker: giving this role needs every action it holds";
pub(crate) const MEMBER_ROLE_NOT_HELD: &str = "tracker: changing this member needs every action of their role";
pub(crate) const LAST_ADMIN: &str =
    "tracker: the project's last admin cannot be removed or demoted; give another member admin first";
/// The handle of a member accounts no longer knows.
pub(crate) const UNKNOWN_USER_NAME: &str = "a deleted user";

const _: () = assert!(MAX_HANDLE_BYTES == accountsapi::MAX_HANDLE_BYTES);
const _: () = assert!(MAX_ROLE_BYTES == authzapi::MAX_NAME_BYTES);
const _: () = assert!(MAX_USER_ID_BYTES == authzapi::MAX_PRINCIPAL_ID_BYTES);

/// Whether `held` holds every project action of `role` ([`is_project_action`]), so the creator role,
/// which also holds the global [`trackerapi::CREATE_PROJECT`], asks no more than `admin`.
fn covers(held: &Actions, role: &RoleInfo) -> bool {
    role.actions
        .iter()
        .filter(|action| is_project_action(action))
        .all(|action| holds(held, action))
}

/// The role `name` of `roles`; a role `roles` lacks (deleted meanwhile) holds nothing.
fn role_named(roles: &[RoleInfo], name: &str) -> RoleInfo {
    let found = roles.iter().find(|r| r.name == name);
    found.cloned().unwrap_or_else(|| RoleInfo {
        name: name.to_string(),
        actions: Vec::new(),
    })
}

/// The roles of `roles` a member may be given: the [`DEFAULT_ROLES`] in their order, then the others
/// by name; never authz's creator role, which only a project's create gives, nor
/// [`PROJECT_CREATOR_ROLE`], which acts only globally.
fn offered(roles: Vec<RoleInfo>) -> Vec<RoleInfo> {
    let rank = |name: &str| {
        DEFAULT_ROLES
            .iter()
            .position(|(preset, _)| *preset == name)
            .unwrap_or(DEFAULT_ROLES.len())
    };
    let mut roles: Vec<RoleInfo> = roles
        .into_iter()
        .filter(|r| r.name != CREATOR_ROLE && r.name != PROJECT_CREATOR_ROLE)
        .collect();
    roles.sort_by(|a, b| (rank(&a.name), &a.name).cmp(&(rank(&b.name), &b.name)));
    roles
}

/// The role `role` of `offered`, else Invalid naming the roles that can be given.
fn offered_role(offered: Vec<RoleInfo>, role: &str) -> Result<RoleInfo, Error> {
    let names: Vec<&str> = offered.iter().map(|r| r.name.as_str()).collect();
    let refusal = Error::invalid(format!("role: not one of {}", names.join(", ")));
    offered.iter().find(|r| r.name == role).cloned().ok_or(refusal)
}

/// authz's refusal of a member write: the last holder of `admin` as Conflict [`LAST_ADMIN`], a
/// dropped resource (the project deleted meanwhile) as NotFound, "the grant changed" as Conflict
/// [`MEMBER_CHANGED`]; any other error as [`authz`] passes it.
fn member_write(e: Error) -> Error {
    if e.status == Status::Conflict {
        match e.msg.as_str() {
            authzapi::LAST_HOLDER => return Error::conflict(LAST_ADMIN),
            authzapi::RESOURCE_DROPPED => return Error::not_found(UNKNOWN_PROJECT),
            authzapi::GRANT_CHANGED => return Error::conflict(MEMBER_CHANGED),
            _ => {}
        }
    }
    authz(e)
}

/// A member a change or remove acts on, as [`Projects::target`] checked it.
struct Target {
    project: String,
    /// The caller's actions on the project.
    held: Actions,
    /// Every role of the kind, as authz stores it.
    roles: Vec<RoleInfo>,
    principal: Principal,
}

impl Projects {
    /// The project row, the caller's actions on it ([`Projects::administered`]) and every role
    /// of the kind as authz stores it.
    async fn managed(&self, caller: &Principal, project: &str) -> Result<(ProjectRow, Actions, Vec<RoleInfo>), Error> {
        let (row, held) = self.administered(caller, project).await?;
        let roles = self.query.roles(AUTHZ_KIND.into()).await.map_err(authz)?;
        Ok((row, held, roles))
    }

    /// The users holding a role on `project` itself, read across authz's pages.
    async fn user_holders(&self, project: &str) -> Result<Vec<Holder>, Error> {
        let mut holders = Vec::new();
        let mut cursor = None;
        loop {
            let page = self
                .query
                .holders(AUTHZ_KIND.into(), project.to_string(), cursor, authzapi::MAX_PAGE_LIMIT)
                .await
                .map_err(authz)?;
            holders.extend(
                page.holders
                    .into_iter()
                    .filter(|h| !h.global && h.principal.kind == PrincipalKind::User),
            );
            match page.next {
                Some(next) => cursor = Some(next),
                None => return Ok(holders),
            }
        }
    }

    /// The handles of `ids`, in batches accounts takes; a user accounts no longer knows is left out.
    pub(crate) async fn handles(&self, ids: Vec<String>) -> Result<HashMap<String, String>, Error> {
        let mut handles = HashMap::new();
        for batch in ids.chunks(MAX_LOOKUP_IDS) {
            let found = self.users.users_by_id(batch.to_vec()).await?;
            handles.extend(found.into_iter().map(|u| (u.user_id, u.handle)));
        }
        Ok(handles)
    }

    pub(crate) async fn member_list(&self, caller: Principal, project: String) -> Result<Members, Error> {
        let (row, held, roles) = self.managed(&caller, &project).await?;
        let holders = self.user_holders(&row.id).await?;
        let handles = self
            .handles(holders.iter().map(|h| h.principal.id.clone()).collect())
            .await?;
        let mut members: Vec<Member> = holders
            .into_iter()
            .map(|h| {
                let handle = handles
                    .get(&h.principal.id)
                    .cloned()
                    .unwrap_or_else(|| UNKNOWN_USER_NAME.to_string());
                Member {
                    user: h.principal.id,
                    handle,
                    role: h.role,
                }
            })
            .collect();
        members.sort_by(|a, b| (a.handle.to_lowercase(), &a.user).cmp(&(b.handle.to_lowercase(), &b.user)));
        let grantable = offered(roles)
            .into_iter()
            .filter(|r| covers(&held, r))
            .map(|r| r.name)
            .collect();
        Ok(Members { members, grantable })
    }

    /// The handle resolves before the grant, so no authz write waits on accounts.
    pub(crate) async fn member_add(
        &self,
        caller: Principal,
        project: String,
        handle: String,
        role: String,
    ) -> Result<Member, Error> {
        if handle.len() > MAX_HANDLE_BYTES {
            return Err(Error::invalid(MALFORMED_HANDLE));
        }
        if role.len() > MAX_ROLE_BYTES {
            return Err(Error::invalid(MALFORMED_ROLE));
        }
        let (row, held, roles) = self.managed(&caller, &project).await?;
        let info = offered_role(offered(roles), &role)?;
        if !covers(&held, &info) {
            return Err(Error::forbidden(ROLE_NOT_HELD));
        }
        let Some(found) = self.users.find_by_handle(handle).await? else {
            return Err(Error::invalid(UNKNOWN_HANDLE));
        };
        let principal = Principal {
            kind: PrincipalKind::User,
            id: found.user_id.clone(),
        };
        let granted = self
            .write
            .grant_checked(AUTHZ_KIND.into(), row.id.clone(), principal, None, role.clone(), None);
        match granted.await {
            Ok(()) => {}
            Err(e) if e.status == Status::Conflict && e.msg == authzapi::ALREADY_GRANTED => {
                return Err(Error::conflict(ALREADY_MEMBER));
            }
            Err(e) => return Err(member_write(e)),
        }
        tracing::info!(project = %row.id, by = %caller.id, user = %found.user_id, role = %role, "tracker: member added");
        Ok(Member {
            user: found.user_id,
            handle: found.handle,
            role,
        })
    }

    /// The member `user` a change or remove acts on: the caller administers the project
    /// ([`Self::managed`]), `user` holds `shown_role` there (else Conflict [`MEMBER_CHANGED`]) and the
    /// caller covers that role as authz stores it (else Forbidden [`MEMBER_ROLE_NOT_HELD`]). authz's
    /// checked write refuses a role changed since, and its `keep` the loss of the last admin.
    async fn target(&self, caller: &Principal, project: &str, user: &str, shown_role: &str) -> Result<Target, Error> {
        if user.is_empty() || user.len() > MAX_USER_ID_BYTES {
            return Err(Error::invalid(MALFORMED_USER));
        }
        if shown_role.len() > MAX_ROLE_BYTES {
            return Err(Error::invalid(MALFORMED_ROLE));
        }
        let (row, held, roles) = self.managed(caller, project).await?;
        let current = self
            .user_holders(&row.id)
            .await?
            .into_iter()
            .find(|h| h.principal.id == user)
            .map(|h| h.role);
        let Some(current) = current.filter(|role| role == shown_role) else {
            return Err(Error::conflict(MEMBER_CHANGED));
        };
        if !covers(&held, &role_named(&roles, &current)) {
            return Err(Error::forbidden(MEMBER_ROLE_NOT_HELD));
        }
        let principal = Principal {
            kind: PrincipalKind::User,
            id: user.to_string(),
        };
        Ok(Target {
            project: row.id,
            held,
            roles,
            principal,
        })
    }

    pub(crate) async fn member_change(
        &self,
        caller: Principal,
        project: String,
        user: String,
        role: String,
        shown_role: String,
    ) -> Result<Member, Error> {
        if role.len() > MAX_ROLE_BYTES {
            return Err(Error::invalid(MALFORMED_ROLE));
        }
        let target = self.target(&caller, &project, &user, &shown_role).await?;
        let info = offered_role(offered(target.roles), &role)?;
        if !covers(&target.held, &info) {
            return Err(Error::forbidden(ROLE_NOT_HELD));
        }
        if role != shown_role {
            let keep = Some(ADMIN.to_string());
            let granted = self.write.grant_checked(
                AUTHZ_KIND.into(),
                target.project.clone(),
                target.principal,
                Some(shown_role),
                role.clone(),
                keep,
            );
            granted.await.map_err(member_write)?;
            tracing::info!(project = %target.project, by = %caller.id, user = %user, role = %role, "tracker: member role changed");
        }
        let handle = self.handles(vec![user.clone()]).await?.remove(&user);
        Ok(Member {
            user,
            handle: handle.unwrap_or_else(|| UNKNOWN_USER_NAME.to_string()),
            role,
        })
    }

    pub(crate) async fn member_remove(
        &self,
        caller: Principal,
        project: String,
        user: String,
        shown_role: String,
    ) -> Result<(), Error> {
        let target = self.target(&caller, &project, &user, &shown_role).await?;
        let keep = Some(ADMIN.to_string());
        let removed = self.write.revoke_checked(
            AUTHZ_KIND.into(),
            target.project.clone(),
            target.principal,
            shown_role,
            keep,
        );
        removed.await.map_err(member_write)?;
        tracing::info!(project = %target.project, by = %caller.id, user = %user, "tracker: member removed");
        Ok(())
    }
}
