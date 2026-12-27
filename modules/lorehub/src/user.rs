//! The user-facing repository ops (`lorehubapi::User`): list, public_list (the rows lorehub's
//! anonymous client reads, for a visitor who is not signed in), create, delete, protect and
//! set_visibility, the search of `search.rs`, the details edit of `details.rs`, the member ops of `members.rs`, the reviewer list of `reviewer_candidates.rs`, the lock reads of `locks.rs`, the user names
//! of `users.rs` and the change of files of `commit.rs`. Create and
//! delete call loreserver with the bridge's service token after writing the user's intent in
//! `lorehub.repository_intents`; loreserver then registers or unregisters the repository with lore,
//! and that callback acts as the intent's user (`service.rs`).

use std::collections::HashMap;
use std::sync::Arc;

use accountsapi::{Agents, Directory};
use async_trait::async_trait;
use authzapi::{AuthzQuery, AuthzWrite, Principal, PrincipalKind};
use lorehubapi::{
    ActivityPage, Created, LockPage, Marks, Member, Members, PublicUserHandles, Repository, RepositoryPage,
    ReviewerCandidates, UserProfiles, Visibility, MAX_BRANCH_NAME_BYTES, MAX_CURSOR_BYTES, MAX_DESCRIPTION_BYTES,
    MAX_NAME_BYTES,
};
use opsapi::{Error, Identity, Status};
use tonic::Code;

use crate::admin::{
    anonymous_role_on, branch_to_protect, protect_error, public_refusal, write_visibility, PublicRefusal,
    PUBLIC_NOT_CONFIGURED, UNKNOWN_USER_NAME,
};
use crate::bridge::Bridge;
use crate::catalog::{KIND, PUBLIC_ROLE};
use crate::client::{Answered, LazyClient, NewRepository};
use crate::details::Given;
use crate::marks::Mark;
use crate::service::{
    check_name, from_hex, holds, internal, to_hex, Listed, Page, Service, CREATE_REPO, MALFORMED_CURSOR, MALFORMED_ID,
    MALFORMED_NAME, MAY_NOT_REGISTER, MAY_NOT_UNREGISTER, READ, SET_PROTECTED, UNKNOWN_REPOSITORY, ZERO_LIMIT,
};
use crate::store::{Creating, Listing, Store, CREATE_INTENT, DELETE_INTENT};
use crate::token::is_setup_error;
use lorehubapi::OWNER_ACTION;

/// The default branch every created repository starts with.
pub(crate) const DEFAULT_BRANCH: &str = "main";
/// Reasons a user op answers, part of the lorehub contract.
pub(crate) use lorehubapi::reasons::{
    MALFORMED_BRANCH, MALFORMED_DESCRIPTION, MAY_NOT_PROTECT, MAY_NOT_SET_VISIBILITY, MISSING_USER, NAME_MISMATCH,
    NAME_TAKEN, VISIBILITY_UNCHANGED,
};
/// Why a public create stays private: loreserver answered before its registration was granted to
/// the caller.
pub(crate) const NOT_SETTLED: &str = "its registration is not settled yet";

pub(crate) struct LorehubUser {
    pub(crate) svc: Arc<Service>,
    pub(crate) store: Store,
    pub(crate) query: Arc<dyn AuthzQuery>,
    pub(crate) write: Arc<dyn AuthzWrite>,
    pub(crate) bridge: Option<Arc<Bridge>>,
    pub(crate) client: LazyClient,
    /// `LOREHUB_PUBLIC_CLIENT_ID`: the anonymous client a public repository grants [`PUBLIC_ROLE`].
    pub(crate) public_client: Option<String>,
    /// accounts' user lookups, which name a member by handle.
    pub(crate) users: Arc<dyn Directory>,
    /// accounts' agent-to-parent relation, which labels an activity actor as an agent.
    pub(crate) agents: Arc<dyn Agents>,
    /// Builds and pushes a change of files with the caller's own token.
    pub(crate) merges: Arc<crate::merges::LorehubMerges>,
}

fn user(identity: &Identity) -> Result<Principal, Error> {
    identity
        .user_id()
        .map(|id| Principal {
            kind: PrincipalKind::User,
            id: id.to_string(),
        })
        .ok_or_else(|| Error::invalid(MISSING_USER))
}

/// loreserver's INVALID_ARGUMENT to a protect, for the user op: loreserver's `BranchProtect` and
/// `BranchUnprotect` refuse as invalid only a repository id they cannot read, so it is Invalid
/// [`MALFORMED_ID`] and loreserver's text is logged.
pub(crate) fn protect_invalid_for_user(e: anyhow::Error) -> Error {
    tracing::info!(error = %format!("{e:#}"), "lorehub: loreserver refused the protect as invalid");
    Error::invalid(MALFORMED_ID)
}

/// A loreserver refusal of `RepositoryCreate` or `RepositoryDelete` as the user op answers it:
/// PERMISSION_DENIED is Forbidden `forbidden`, INVALID_ARGUMENT Invalid `invalid` (loreserver's text
/// is logged).
fn loreserver_error(e: anyhow::Error, forbidden: &str, invalid: &str) -> Error {
    if is_setup_error(&e) {
        return Error::unavailable(format!("{e:#}"));
    }
    match e.downcast_ref::<Answered>().map(|a| a.code) {
        Some(Code::AlreadyExists) => Error::conflict(NAME_TAKEN),
        Some(Code::NotFound) => Error::not_found(UNKNOWN_REPOSITORY),
        // Our own check passed, so this is lorehub's register or unregister callback refusing.
        Some(Code::PermissionDenied) => Error::forbidden(forbidden),
        Some(Code::InvalidArgument) => {
            tracing::info!(error = %format!("{e:#}"), "lorehub: loreserver refused the request as invalid");
            Error::invalid(invalid)
        }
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

impl LorehubUser {
    /// Grants the anonymous client [`PUBLIC_ROLE`] on `id` once `caller`'s registration of it is
    /// granted. The checked grant is not retry-safe, so an Unavailable answer may hide an applied
    /// grant: the anonymous client's role is read back before the answer says private.
    async fn make_public(
        &self,
        caller: &Principal,
        id: &crate::store::RepositoryId,
        client: &str,
    ) -> Result<(), NotPublic> {
        let registration = self
            .store
            .registration(id)
            .await
            .map_err(|e| NotPublic::Private(e.to_string()))?;
        match registration {
            Some(r) if r.granted && r.registered_by == caller.id => {}
            _ => return Err(NotPublic::Private(NOT_SETTLED.to_string())),
        }
        let roles = self
            .query
            .roles(KIND.to_string())
            .await
            .map_err(|e| NotPublic::Private(e.msg))?;
        if let Some(refusal) = public_refusal(&roles) {
            return Err(NotPublic::Private(refusal.text()));
        }
        let (resource, anonymous) = (
            to_hex(id),
            Principal {
                kind: PrincipalKind::Client,
                id: client.to_string(),
            },
        );
        let granted = self
            .write
            .grant_checked(
                KIND.to_string(),
                resource.clone(),
                anonymous.clone(),
                None,
                PUBLIC_ROLE.to_string(),
                None,
            )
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

    /// `page` as the list ops answer it: each row with what lorehub's own tables keep of it, read in
    /// one query.
    pub(crate) async fn rows(&self, page: Page) -> Result<RepositoryPage, Error> {
        let ids: Vec<_> = page.repositories.iter().map(|r| r.id).collect();
        let mut rows: HashMap<_, _> = self
            .store
            .listing(&ids)
            .await
            .map_err(internal)?
            .into_iter()
            .map(|row| (row.id, row))
            .collect();
        let rows = page
            .repositories
            .into_iter()
            .filter_map(|listed| Some((rows.remove(&listed.id)?, listed.permissions)))
            .collect();
        Ok(self.shown(rows, page.next.unwrap_or_default()).await)
    }

    /// `rows`, each with the caller's actions there, as a page: the last pusher's handle comes from
    /// one accounts lookup per page.
    pub(crate) async fn shown(&self, rows: Vec<(Listing, Vec<String>)>, next: String) -> RepositoryPage {
        let mut pushers: Vec<String> = rows.iter().filter_map(|(row, _)| row.last_push_by.clone()).collect();
        pushers.sort();
        pushers.dedup();
        // The list stands without accounts: a failed lookup leaves every handle `None`.
        let handles = if pushers.is_empty() {
            Some(HashMap::new())
        } else {
            self.handles(pushers)
                .await
                .inspect_err(|e| tracing::warn!(error = ?e, "lorehub: list without the pushers' handles"))
                .ok()
        };
        let bridged = self.bridge.is_some();
        let repositories = rows
            .into_iter()
            .map(|(row, actions)| {
                let last_push_handle = row.last_push_by.as_ref().zip(handles.as_ref()).map(|(by, handles)| {
                    handles
                        .get(by)
                        .cloned()
                        .unwrap_or_else(|| UNKNOWN_USER_NAME.to_string())
                });
                Repository {
                    id: to_hex(&row.id),
                    name: row.name,
                    actions,
                    description: row.description,
                    default_branch: row.default_branch,
                    last_push_at: row.last_push_at,
                    last_push_by: row.last_push_by,
                    last_push_handle,
                    locks: bridged.then(|| u32::try_from(row.locks).unwrap_or(u32::MAX)),
                    topics: row.topics,
                    registered_at: Some(row.registered_at),
                    stars: u32::try_from(row.stars).unwrap_or(u32::MAX),
                    watchers: u32::try_from(row.watchers).unwrap_or(u32::MAX),
                }
            })
            .collect();
        RepositoryPage { repositories, next }
    }
}

/// `page` for a signed-out visitor, who sees the pusher's handle, never the user id behind it.
pub(crate) fn without_pusher_ids(mut page: RepositoryPage) -> RepositoryPage {
    for row in &mut page.repositories {
        row.last_push_by = None;
    }
    page
}

/// A list op's cursor: over [`MAX_CURSOR_BYTES`] is Invalid, an empty one starts at the first page.
fn list_cursor(cursor: String) -> Result<Option<String>, Error> {
    if cursor.len() > MAX_CURSOR_BYTES {
        return Err(Error::invalid(MALFORMED_CURSOR));
    }
    Ok((!cursor.is_empty()).then_some(cursor))
}

#[async_trait]
impl lorehubapi::User for LorehubUser {
    async fn list(&self, identity: Identity, cursor: String, limit: u32) -> Result<RepositoryPage, Error> {
        let caller = user(&identity)?;
        let page = self.svc.list(caller, list_cursor(cursor)?, limit).await?;
        self.rows(page).await
    }

    async fn public_list(&self, cursor: String, limit: u32) -> Result<RepositoryPage, Error> {
        let cursor = list_cursor(cursor)?;
        let Some(client) = &self.public_client else {
            if limit == 0 {
                return Err(Error::invalid(ZERO_LIMIT));
            }
            return Ok(RepositoryPage {
                repositories: Vec::new(),
                next: String::new(),
            });
        };
        let anonymous = Principal {
            kind: PrincipalKind::Client,
            id: client.clone(),
        };
        let (ids, next) = self.svc.readable(&anonymous, cursor, limit).await?;
        // An anonymous visitor holds nothing: no row names an action.
        let repositories = ids
            .into_iter()
            .map(|id| Listed {
                id,
                permissions: Vec::new(),
            })
            .collect();
        Ok(without_pusher_ids(self.rows(Page { repositories, next }).await?))
    }

    async fn public_search(
        &self,
        query: String,
        topic: String,
        cursor: String,
        limit: u32,
    ) -> Result<RepositoryPage, Error> {
        self.search_public(query, topic, cursor, limit).await
    }

    async fn create(
        &self,
        identity: Identity,
        name: String,
        description: String,
        public: bool,
    ) -> Result<Created, Error> {
        let caller = user(&identity)?;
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
        let creating = Creating {
            name: &new.name,
            description: &new.description,
            default_branch: &new.default_branch_name,
        };
        self.store
            .write_intent(&new.id, CREATE_INTENT, &caller.id, Some(creating))
            .await
            .map_err(internal)?;
        lore.create_repository(&new)
            .await
            // Our checks are loreserver's or stricter for every field, the name's included
            // (`check_name`), so its INVALID_ARGUMENT is read as a name rule we do not know.
            .map_err(|e| loreserver_error(e, MAY_NOT_REGISTER, MALFORMED_NAME))?;
        let id = to_hex(&new.id);
        let Some(client) = public_client else {
            return Ok(Created {
                id,
                name: new.name,
                visibility: Visibility::Private,
            });
        };
        let visibility = match self.make_public(&caller, &new.id, client).await {
            Ok(()) => Visibility::Public,
            Err(NotPublic::Private(reason)) => {
                tracing::warn!(repository = %id, reason = %reason, "lorehub: a created repository stays private");
                Visibility::Private
            }
            Err(NotPublic::Unknown(reason)) => {
                tracing::warn!(repository = %id, reason = %reason, "lorehub: a created repository's visibility unknown");
                Visibility::Unknown
            }
        };
        Ok(Created {
            id,
            name: new.name,
            visibility,
        })
    }

    async fn delete(&self, identity: Identity, repository: String, confirm_name: String) -> Result<(), Error> {
        let caller = user(&identity)?;
        let id = from_hex(&repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        if confirm_name.len() > MAX_NAME_BYTES {
            return Err(Error::invalid(MALFORMED_NAME));
        }
        let lore = self.client.get(self.bridge.as_deref())?;
        let registration = match self.store.registration(&id).await.map_err(internal)? {
            Some(r) if r.granted => r,
            _ => return Err(Error::not_found(UNKNOWN_REPOSITORY)),
        };
        let held = self
            .query
            .actions(caller.clone(), KIND.to_string(), Some(repository))
            .await?;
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
        // Past our checks, loreserver's delete refuses as invalid only the zero id.
        lore.delete_repository(&id)
            .await
            .map_err(|e| loreserver_error(e, MAY_NOT_UNREGISTER, MALFORMED_ID))
    }

    async fn members(&self, identity: Identity, repository: String) -> Result<Members, Error> {
        self.list_members(user(&identity)?, repository).await
    }

    async fn reviewer_candidates(&self, identity: Identity, repository: String) -> Result<ReviewerCandidates, Error> {
        self.list_reviewer_candidates(user(&identity)?, repository).await
    }

    async fn add_member(
        &self,
        identity: Identity,
        repository: String,
        handle: String,
        role: String,
    ) -> Result<Member, Error> {
        self.add(user(&identity)?, repository, handle, role).await
    }

    async fn change_member(
        &self,
        identity: Identity,
        repository: String,
        user_id: String,
        role: String,
        shown_role: String,
    ) -> Result<Member, Error> {
        self.change(user(&identity)?, repository, user_id, role, shown_role)
            .await
    }

    async fn remove_member(
        &self,
        identity: Identity,
        repository: String,
        user_id: String,
        shown_role: String,
    ) -> Result<(), Error> {
        self.remove(user(&identity)?, repository, user_id, shown_role).await
    }

    async fn update_details(
        &self,
        identity: Identity,
        repository: String,
        description: String,
        topics: Vec<String>,
        shown_description: Option<String>,
        shown_topics: Vec<String>,
    ) -> Result<(), Error> {
        let new = Given {
            description: Some(description),
            topics,
        };
        let shown = Given {
            description: shown_description,
            topics: shown_topics,
        };
        self.edit_details(user(&identity)?, repository, new, shown).await
    }

    /// Mirrors the admin Protection form: the branch is looked up by name in
    /// `lorehub.branch_heads` and the bridge's client sends the change; lorehub writes nothing.
    async fn protect(
        &self,
        identity: Identity,
        repository: String,
        branch: String,
        protected: bool,
    ) -> Result<(), Error> {
        let caller = user(&identity)?;
        let id = from_hex(&repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        if branch.is_empty() || branch.len() > MAX_BRANCH_NAME_BYTES || branch.contains('\0') {
            return Err(Error::invalid(MALFORMED_BRANCH));
        }
        let lore = self.client.get(self.bridge.as_deref())?;
        if !self
            .store
            .registration(&id)
            .await
            .map_err(internal)?
            .is_some_and(|r| r.granted)
        {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        let held = self
            .query
            .actions(caller.clone(), KIND.to_string(), Some(repository.clone()))
            .await?;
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
            .map_err(|e| protect_error(e, self.bridge.as_deref(), protect_invalid_for_user))?;
        tracing::info!(repository = %repository, by = %caller.id, branch = %branch, protected, "lorehub: branch protection set");
        Ok(())
    }

    /// Mirrors the admin Visibility panel: the anonymous client's `public-viewer` grant is written
    /// through authz's checked grant or revoke against `shown_public` (admin::write_visibility).
    /// The read and owner check run in lorehub and the write in authz, so an operator's role edit
    /// between them is not seen, as for the panel.
    async fn set_visibility(
        &self,
        identity: Identity,
        repository: String,
        public: bool,
        shown_public: bool,
    ) -> Result<(), Error> {
        let caller = user(&identity)?;
        let id = from_hex(&repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        if public == shown_public {
            return Err(Error::invalid(VISIBILITY_UNCHANGED));
        }
        let Some(client) = &self.public_client else {
            return Err(Error::invalid(PUBLIC_NOT_CONFIGURED));
        };
        if !self
            .store
            .registration(&id)
            .await
            .map_err(internal)?
            .is_some_and(|r| r.granted)
        {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        let held = self
            .query
            .actions(caller.clone(), KIND.to_string(), Some(repository.clone()))
            .await?;
        if !holds(&held, READ) {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        if !holds(&held, OWNER_ACTION) {
            return Err(Error::forbidden(MAY_NOT_SET_VISIBILITY));
        }
        let anonymous = Principal {
            kind: PrincipalKind::Client,
            id: client.clone(),
        };
        let (query, write) = (self.query.as_ref(), self.write.as_ref());
        write_visibility(query, write, &repository, anonymous, public, PublicRefusal::user_error).await?;
        tracing::info!(repository = %repository, by = %caller.id, public, "lorehub: repository visibility set");
        Ok(())
    }

    async fn commit_change(
        &self,
        identity: Identity,
        repository: String,
        branch: String,
        head: String,
        message: String,
        files: Vec<lorehubapi::FileChange>,
        token: String,
    ) -> Result<lorehubapi::CommitAnswer, Error> {
        let commit = crate::commit::Commit {
            repository,
            branch,
            head,
            message,
            files,
            token,
        };
        self.commit_as(user(&identity)?, commit).await
    }

    async fn locks(
        &self,
        identity: Identity,
        repository: String,
        branch: String,
        cursor: String,
        limit: u32,
    ) -> Result<LockPage, Error> {
        let caller = user(&identity)?;
        self.repository_locks(Some(caller), repository, branch, cursor, limit)
            .await
    }

    async fn my_locks(&self, identity: Identity, cursor: String, limit: u32) -> Result<LockPage, Error> {
        let caller = user(&identity)?;
        self.caller_locks(caller, cursor, limit).await
    }

    async fn public_locks(
        &self,
        repository: String,
        branch: String,
        cursor: String,
        limit: u32,
    ) -> Result<LockPage, Error> {
        let caller = crate::locks::anonymous(self.public_client.as_ref());
        let mut page = self.repository_locks(caller, repository, branch, cursor, limit).await?;
        // A signed-out visitor sees the owner's handle, never the user id behind it.
        for lock in &mut page.locks {
            lock.owner_id.clear();
        }
        Ok(page)
    }

    async fn pin(&self, identity: Identity, repository: String) -> Result<(), Error> {
        self.pin_for(user(&identity)?, repository).await
    }

    async fn unpin(&self, identity: Identity, repository: String) -> Result<(), Error> {
        self.unpin_for(user(&identity)?, repository).await
    }

    async fn pinned(&self, identity: Identity) -> Result<RepositoryPage, Error> {
        self.pinned_for(user(&identity)?).await
    }

    async fn set_star(&self, identity: Identity, repository: String, starred: bool) -> Result<(), Error> {
        self.set_mark(user(&identity)?, repository, Mark::Star, starred).await
    }

    async fn set_watch(&self, identity: Identity, repository: String, watching: bool) -> Result<(), Error> {
        self.set_mark(user(&identity)?, repository, Mark::Watch, watching).await
    }

    async fn marks(&self, identity: Identity, repository: String) -> Result<Marks, Error> {
        self.marks_of(user(&identity)?, repository).await
    }

    async fn activity(&self, identity: Identity, cursor: String, limit: u32) -> Result<ActivityPage, Error> {
        self.activity_for(user(&identity)?, cursor, limit).await
    }

    async fn users(&self, identity: Identity, repository: String, ids: Vec<String>) -> Result<UserProfiles, Error> {
        let caller = user(&identity)?;
        self.repository_users(caller, repository, ids).await
    }

    async fn public_users(&self, repository: String, ids: Vec<String>) -> Result<PublicUserHandles, Error> {
        self.public_repository_users(repository, ids).await
    }
}
