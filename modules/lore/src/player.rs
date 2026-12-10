//! The player-facing repository ops (`loreapi::Player`): list, create, delete, protect and
//! set_visibility, and the member ops of `members.rs`. Create and
//! delete call loreserver with the bridge's service token after writing the player's intent in
//! `lore.repository_intents`; loreserver then registers or unregisters the repository with lore,
//! and that callback acts as the intent's player (`service.rs`).

use std::collections::HashMap;
use std::sync::Arc;

use accountsapi::Directory;
use async_trait::async_trait;
use authzapi::{AuthzQuery, AuthzWrite, Principal, PrincipalKind};
use loreapi::{
    Created, Member, Members, Repository, RepositoryPage, MAX_BRANCH_NAME_BYTES, MAX_CURSOR_BYTES, MAX_DESCRIPTION_BYTES,
    MAX_NAME_BYTES,
};
use opsapi::{Error, Identity, Status};
use tonic::Code;

use crate::admin::{
    anonymous_role_on, branch_to_protect, protect_error, public_refusal, write_visibility, PUBLIC_NOT_CONFIGURED,
};
use crate::bridge::Bridge;
use crate::catalog::{KIND, PUBLIC_ROLE};
use crate::client::{Answered, LazyClient, NewRepository};
use crate::service::{
    check_name, from_hex, holds, internal, to_hex, Service, CREATE_REPO, MALFORMED_CURSOR, MALFORMED_ID, MALFORMED_NAME,
    MAY_NOT_REGISTER, MAY_NOT_UNREGISTER, OWNER_ACTION, READ, SET_PROTECTED, UNKNOWN_REPOSITORY,
};
use crate::store::{Store, CREATE_INTENT, DELETE_INTENT};
use crate::token::is_setup_error;

/// The default branch every created repository starts with.
pub(crate) const DEFAULT_BRANCH: &str = "main";
/// Invalid: the description is over [`MAX_DESCRIPTION_BYTES`] or holds a NUL.
pub(crate) const MALFORMED_DESCRIPTION: &str = "lore: malformed repository description";
/// Invalid: `confirm_name` is not the repository's name.
pub(crate) const NAME_MISMATCH: &str = "lore: confirm_name does not match the repository name";
/// Conflict: loreserver already holds a repository of that name.
pub(crate) const NAME_TAKEN: &str = "lore: a repository of that name already exists";
/// Why a public create stays private: loreserver answered before its registration was granted to
/// the caller.
pub(crate) const NOT_SETTLED: &str = "its registration is not settled yet";
/// Invalid: the branch name is empty, over [`MAX_BRANCH_NAME_BYTES`] or holds a NUL.
pub(crate) const MALFORMED_BRANCH: &str = "lore: malformed branch name";
/// Forbidden: the caller does not hold `set-protected` on the repository.
pub(crate) const MAY_NOT_PROTECT: &str = "lore: protecting a branch needs set-protected on the repository";
/// Forbidden: the caller does not hold `owner` on the repository.
pub(crate) const MAY_NOT_SET_VISIBILITY: &str = "lore: setting a repository's visibility needs owner on the repository";
/// Invalid: the visibility asked for is the one the caller saw, so nothing would change.
pub(crate) const VISIBILITY_UNCHANGED: &str = "lore: the visibility asked for is the one shown";
/// Invalid: the caller is not a player.
pub(crate) const MISSING_PLAYER: &str = "missing player identity";

pub(crate) struct LorePlayer {
    pub(crate) svc: Arc<Service>,
    pub(crate) store: Store,
    pub(crate) query: Arc<dyn AuthzQuery>,
    pub(crate) write: Arc<dyn AuthzWrite>,
    pub(crate) bridge: Option<Arc<Bridge>>,
    pub(crate) client: LazyClient,
    /// `LORE_PUBLIC_CLIENT_ID`: the anonymous client a public repository grants [`PUBLIC_ROLE`].
    pub(crate) public_client: Option<String>,
    /// accounts' player lookups, which name a member by handle.
    pub(crate) players: Arc<dyn Directory>,
}

fn player(identity: &Identity) -> Result<Principal, Error> {
    identity
        .player_id()
        .map(|id| Principal { kind: PrincipalKind::User, id: id.to_string() })
        .ok_or_else(|| Error::invalid(MISSING_PLAYER))
}

/// A loreserver refusal of `RepositoryCreate` or `RepositoryDelete` as the player op answers it.
fn loreserver_error(e: anyhow::Error, forbidden: &str) -> Error {
    if is_setup_error(&e) {
        return Error::unavailable(format!("{e:#}"));
    }
    match e.downcast_ref::<Answered>().map(|a| a.code) {
        Some(Code::AlreadyExists) => Error::conflict(NAME_TAKEN),
        Some(Code::NotFound) => Error::not_found(UNKNOWN_REPOSITORY),
        // Our own check passed, so this is lore's register or unregister callback refusing.
        Some(Code::PermissionDenied) => Error::forbidden(forbidden),
        Some(Code::InvalidArgument) => Error::invalid(format!("{e:#}")),
        _ => Error::unavailable(format!("{e:#}")),
    }
}

/// Why a public create answers private.
enum NotPublic {
    /// The repository stays private, for this reason.
    Private(String),
    /// The grant's answer was lost and the read-back failed: the repository may be either.
    Unknown(String),
}

impl LorePlayer {
    /// Grants the anonymous client [`PUBLIC_ROLE`] on `id` once `caller`'s registration of it is
    /// granted. The checked grant is not retry-safe, so an Unavailable answer may hide an applied
    /// grant: the anonymous client's role is read back before the answer says private.
    async fn make_public(
        &self,
        caller: &Principal,
        id: &crate::store::RepositoryId,
        client: &str,
    ) -> Result<(), NotPublic> {
        let registration = self.store.registration(id).await.map_err(|e| NotPublic::Private(e.to_string()))?;
        match registration {
            Some(r) if r.granted && r.registered_by == caller.id => {}
            _ => return Err(NotPublic::Private(NOT_SETTLED.to_string())),
        }
        let roles = self.query.roles(KIND.to_string()).await.map_err(|e| NotPublic::Private(e.msg))?;
        if let Some(refusal) = public_refusal(&roles) {
            return Err(NotPublic::Private(refusal));
        }
        let (resource, anonymous) = (to_hex(id), Principal { kind: PrincipalKind::Client, id: client.to_string() });
        let granted = self
            .write
            .grant_checked(KIND.to_string(), resource.clone(), anonymous.clone(), None, PUBLIC_ROLE.to_string(), None)
            .await;
        let lost = match granted {
            Ok(()) => return Ok(()),
            Err(e) if e.status == Status::Unavailable => e,
            Err(e) => return Err(NotPublic::Private(e.msg)),
        };
        match anonymous_role_on(self.query.as_ref(), &resource, &anonymous).await {
            Ok(Some(role)) if role == PUBLIC_ROLE => Ok(()),
            Ok(_) => Err(NotPublic::Private(lost.msg)),
            Err(e) => Err(NotPublic::Unknown(format!("{}; reading it back: {}", lost.msg, e.msg))),
        }
    }
}

#[async_trait]
impl loreapi::Player for LorePlayer {
    async fn list(&self, identity: Identity, cursor: String, limit: u32) -> Result<RepositoryPage, Error> {
        let caller = player(&identity)?;
        if cursor.len() > MAX_CURSOR_BYTES {
            return Err(Error::invalid(MALFORMED_CURSOR));
        }
        let cursor = (!cursor.is_empty()).then_some(cursor);
        let page = self.svc.list(caller, cursor, limit).await?;
        let ids: Vec<_> = page.repositories.iter().map(|r| r.id).collect();
        let names: HashMap<_, _> = self.store.names(&ids).await.map_err(internal)?.into_iter().collect();
        let repositories = page
            .repositories
            .into_iter()
            .filter_map(|listed| {
                let name = names.get(&listed.id)?.clone();
                Some(Repository { id: to_hex(&listed.id), name, actions: listed.permissions })
            })
            .collect();
        Ok(RepositoryPage { repositories, next: page.next.unwrap_or_default() })
    }

    async fn create(&self, identity: Identity, name: String, description: String, public: bool) -> Result<Created, Error> {
        let caller = player(&identity)?;
        check_name(&name)?;
        if description.len() > MAX_DESCRIPTION_BYTES || description.contains('\0') {
            return Err(Error::invalid(MALFORMED_DESCRIPTION));
        }
        let public_client = match (&self.public_client, public) {
            (None, true) => return Err(Error::invalid(PUBLIC_NOT_CONFIGURED)),
            (client, _) => client.as_deref().filter(|_| public),
        };
        let lore = self.client.get(self.bridge.as_deref())?;
        let global = self.query.actions(caller.clone(), KIND.to_string(), None).await?;
        if !holds(&global, CREATE_REPO) {
            return Err(Error::forbidden(MAY_NOT_REGISTER));
        }
        let new = NewRepository {
            id: rand::random(),
            name,
            description,
            default_branch_id: rand::random(),
            default_branch_name: DEFAULT_BRANCH.to_string(),
        };
        self.store
            .write_intent(&new.id, CREATE_INTENT, &caller.id, Some(&new.name))
            .await
            .map_err(internal)?;
        lore.create_repository(&new)
            .await
            .map_err(|e| loreserver_error(e, MAY_NOT_REGISTER))?;
        let id = to_hex(&new.id);
        let Some(client) = public_client else {
            return Ok(Created { id, name: new.name, public: false, note: String::new() });
        };
        let note = match self.make_public(&caller, &new.id, client).await {
            Ok(()) => return Ok(Created { id, name: new.name, public: true, note: String::new() }),
            Err(NotPublic::Private(reason)) => {
                tracing::warn!(repository = %id, reason = %reason, "lore: a created repository stays private");
                format!("The repository was created but stays private: {reason}")
            }
            Err(NotPublic::Unknown(reason)) => {
                tracing::warn!(repository = %id, reason = %reason, "lore: a created repository's visibility unknown");
                format!("The repository was created but its visibility is unknown: {reason}")
            }
        };
        Ok(Created { id, name: new.name, public: false, note })
    }

    async fn delete(&self, identity: Identity, repository: String, confirm_name: String) -> Result<(), Error> {
        let caller = player(&identity)?;
        let id = from_hex(&repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        if confirm_name.len() > MAX_NAME_BYTES {
            return Err(Error::invalid(MALFORMED_NAME));
        }
        let lore = self.client.get(self.bridge.as_deref())?;
        let registration = match self.store.registration(&id).await.map_err(internal)? {
            Some(r) if r.granted => r,
            _ => return Err(Error::not_found(UNKNOWN_REPOSITORY)),
        };
        let held = self.query.actions(caller.clone(), KIND.to_string(), Some(repository)).await?;
        if !holds(&held, READ) {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        if !holds(&held, OWNER_ACTION) {
            return Err(Error::forbidden(MAY_NOT_UNREGISTER));
        }
        if confirm_name != registration.name {
            return Err(Error::invalid(NAME_MISMATCH));
        }
        self.store
            .write_intent(&id, DELETE_INTENT, &caller.id, None)
            .await
            .map_err(internal)?;
        lore.delete_repository(&id)
            .await
            .map_err(|e| loreserver_error(e, MAY_NOT_UNREGISTER))
    }

    async fn members(&self, identity: Identity, repository: String) -> Result<Members, Error> {
        self.list_members(player(&identity)?, repository).await
    }

    async fn add_member(&self, identity: Identity, repository: String, handle: String, role: String) -> Result<Member, Error> {
        self.add(player(&identity)?, repository, handle, role).await
    }

    async fn change_member(
        &self,
        identity: Identity,
        repository: String,
        player_id: String,
        role: String,
        shown_role: String,
    ) -> Result<Member, Error> {
        self.change(player(&identity)?, repository, player_id, role, shown_role).await
    }

    async fn remove_member(&self, identity: Identity, repository: String, player_id: String, shown_role: String) -> Result<(), Error> {
        self.remove(player(&identity)?, repository, player_id, shown_role).await
    }

    /// Mirrors the admin Protection form: the branch is looked up by name in
    /// `lore.branch_heads` and the bridge's client sends the change; lore writes nothing.
    async fn protect(&self, identity: Identity, repository: String, branch: String, protected: bool) -> Result<(), Error> {
        let caller = player(&identity)?;
        let id = from_hex(&repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        if branch.is_empty() || branch.len() > MAX_BRANCH_NAME_BYTES || branch.contains('\0') {
            return Err(Error::invalid(MALFORMED_BRANCH));
        }
        let lore = self.client.get(self.bridge.as_deref())?;
        if !self.store.registration(&id).await.map_err(internal)?.is_some_and(|r| r.granted) {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        let held = self.query.actions(caller.clone(), KIND.to_string(), Some(repository.clone())).await?;
        if !holds(&held, READ) {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        if !holds(&held, SET_PROTECTED) {
            return Err(Error::forbidden(MAY_NOT_PROTECT));
        }
        let mut conn = self.store.pool.acquire().await.map_err(internal)?;
        let found = branch_to_protect(&mut conn, &id, &branch).await.map_err(internal)?;
        drop(conn);
        let target = found.map_err(Error::invalid)?;
        lore.protect(&id, &target, protected)
            .await
            .map_err(|e| protect_error(e, self.bridge.as_deref()))?;
        tracing::info!(repository = %repository, by = %caller.id, branch = %branch, protected, "lore: branch protection set");
        Ok(())
    }

    /// Mirrors the admin Visibility panel: the anonymous client's `public-viewer` grant is written
    /// through authz's checked grant or revoke against `shown_public` (admin::write_visibility).
    /// The read and owner check run in lore and the write in authz, so an operator's role edit
    /// between them is not seen, as for the panel.
    async fn set_visibility(&self, identity: Identity, repository: String, public: bool, shown_public: bool) -> Result<(), Error> {
        let caller = player(&identity)?;
        let id = from_hex(&repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        if public == shown_public {
            return Err(Error::invalid(VISIBILITY_UNCHANGED));
        }
        let Some(client) = &self.public_client else {
            return Err(Error::invalid(PUBLIC_NOT_CONFIGURED));
        };
        if !self.store.registration(&id).await.map_err(internal)?.is_some_and(|r| r.granted) {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        let held = self.query.actions(caller.clone(), KIND.to_string(), Some(repository.clone())).await?;
        if !holds(&held, READ) {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        if !holds(&held, OWNER_ACTION) {
            return Err(Error::forbidden(MAY_NOT_SET_VISIBILITY));
        }
        let anonymous = Principal { kind: PrincipalKind::Client, id: client.clone() };
        write_visibility(self.query.as_ref(), self.write.as_ref(), &repository, anonymous, public).await?;
        tracing::info!(repository = %repository, by = %caller.id, public, "lore: repository visibility set");
        Ok(())
    }
}
