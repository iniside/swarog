//! The project registry (`trackerapi::User`). The row is inserted before its creator grant and
//! marked granted after it; the row alone records visibility, authz holds only permissions.

use std::sync::Arc;

use async_trait::async_trait;
use authzapi::{Actions, AuthzQuery, AuthzWrite, Principal, PrincipalKind, Resources};
use opsapi::{Error, Identity, Status};
use pgpipe::Pipe;
use trackerapi::{
    check_key, Project, ProjectPage, ACTIONS, ADMIN, AUTHZ_KIND, CREATE_PROJECT, DEFAULT_PAGE_LIMIT,
    MAX_CURSOR_BYTES, MAX_DESCRIPTION_BYTES, MAX_NAME_BYTES, MAX_PAGE_LIMIT, READ,
};

use crate::store::{self, NewProject, ProjectRow};

pub(crate) const MISSING_USER: &str = "tracker: a user identity is required";
pub(crate) const UNKNOWN_PROJECT: &str = "tracker: unknown project";
pub(crate) const MAY_NOT_CREATE: &str = "tracker: creating a project needs create-project";
pub(crate) const MAY_NOT_ADMINISTER: &str = "tracker: this needs admin on the project";
pub(crate) const REGISTRATION_PENDING: &str = "tracker: the project's registration is not settled yet";
pub(crate) const CREATE_RACED: &str = "tracker: the project changed during the create; try again";
pub(crate) const KIND_NOT_DECLARED: &str = "tracker: the tracker kind is not declared with authz yet";
pub(crate) const CONFIRM_MISMATCH: &str = "confirm_key: not the project's key";
pub(crate) const VISIBILITY_UNCHANGED: &str = "public: equal to shown_public";
pub(crate) const VISIBILITY_CHANGED: &str = "tracker: the project's visibility changed since it was shown";
pub(crate) const MALFORMED_CURSOR: &str = "cursor: malformed";
pub(crate) const NEGATIVE_LIMIT: &str = "limit: negative";

const INSERT_ATTEMPTS: usize = 3;

pub(crate) fn key_taken(key: &str) -> Error {
    Error::invalid(format!("key: {key} is taken"))
}

pub(crate) struct Projects {
    pub(crate) pipe: Pipe,
    pub(crate) query: Arc<dyn AuthzQuery>,
    pub(crate) write: Arc<dyn AuthzWrite>,
}

fn user(identity: &Identity) -> Result<Principal, Error> {
    identity
        .user_id()
        .map(|id| Principal { kind: PrincipalKind::User, id: id.to_string() })
        .ok_or_else(|| Error::invalid(MISSING_USER))
}

fn internal(e: pgpipe::Error) -> Error {
    tracing::error!(error = %e, "tracker: a project statement failed");
    Error::internal(e.to_string())
}

/// authz's answer for an undeclared kind is Unavailable here: nothing is allowed before the
/// kind exists. Every other authz error passes through.
fn authz(e: Error) -> Error {
    if e.status == Status::NotFound && e.msg == authzapi::UNKNOWN_KIND {
        return Error::unavailable(KIND_NOT_DECLARED);
    }
    e
}

/// A canonical (lowercase, hyphenated) uuid, the only form a project id takes.
fn is_project_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

fn holds(held: &Actions, action: &str) -> bool {
    held.global.iter().chain(&held.resource).any(|held| held == action)
}

/// The project actions held, in catalog order; [`CREATE_PROJECT`] is no action on a project.
fn project_actions(held: &Actions) -> Vec<String> {
    ACTIONS
        .iter()
        .filter(|action| **action != CREATE_PROJECT && holds(held, action))
        .map(|action| action.to_string())
        .collect()
}

/// A pending row is never readable through its visibility, only through a grant.
fn readable(row: &ProjectRow, held: &Actions) -> bool {
    (row.granted && row.public) || holds(held, READ)
}

fn project(row: ProjectRow, actions: Vec<String>) -> Project {
    Project {
        id: row.id,
        key: row.key,
        name: row.name,
        description: row.description,
        public: row.public,
        actions,
    }
}

fn check_fields(new: &NewProject) -> Result<(), Error> {
    check_key(&new.key)?;
    if new.name.is_empty() || new.name.len() > MAX_NAME_BYTES {
        return Err(Error::invalid(format!("name: 1 to {MAX_NAME_BYTES} bytes")));
    }
    if new.description.len() > MAX_DESCRIPTION_BYTES {
        return Err(Error::invalid(format!("description: at most {MAX_DESCRIPTION_BYTES} bytes")));
    }
    Ok(())
}

impl Projects {
    /// The row of `project` and what `caller` holds on it, when the caller can read it; NotFound
    /// otherwise, whether or not the row exists.
    async fn visible(&self, caller: &Principal, project: &str) -> Result<(ProjectRow, Actions), Error> {
        if !is_project_id(project) {
            return Err(Error::not_found(UNKNOWN_PROJECT));
        }
        let Some(row) = store::by_id(&self.pipe, project).await.map_err(internal)? else {
            return Err(Error::not_found(UNKNOWN_PROJECT));
        };
        let held = self
            .query
            .actions(caller.clone(), AUTHZ_KIND.into(), Some(row.id.clone()))
            .await
            .map_err(authz)?;
        if !readable(&row, &held) {
            return Err(Error::not_found(UNKNOWN_PROJECT));
        }
        Ok((row, held))
    }

    /// Every resource on which `caller` holds [`READ`]; `None` when its global role holds it.
    async fn read_grants(&self, caller: &Principal) -> Result<Option<Vec<String>>, Error> {
        let mut ids = Vec::new();
        let mut cursor = None;
        loop {
            let page = self
                .query
                .resources_for(caller.clone(), AUTHZ_KIND.into(), READ.into(), cursor, authzapi::MAX_PAGE_LIMIT)
                .await
                .map_err(authz)?;
            match page {
                Resources::All => return Ok(None),
                Resources::Only { resources, next } => {
                    ids.extend(resources.into_iter().filter(|id| is_project_id(id)));
                    match next {
                        Some(next) => cursor = Some(next),
                        None => return Ok(Some(ids)),
                    }
                }
            }
        }
    }
}

/// Inserts the row and settles its creator grant. A row of the key that is granted is the key
/// taken; one pending for `caller` takes this call's fields under its id and is finished by it;
/// one pending for another caller is Unavailable [`REGISTRATION_PENDING`].
async fn insert_and_grant(pipe: &Pipe, write: &dyn AuthzWrite, caller: Principal, new: NewProject) -> Result<Project, Error> {
    for _ in 0..INSERT_ATTEMPTS {
        if let Some(row) = store::insert(pipe, &new, &caller.id).await.map_err(internal)? {
            return grant_and_mark(pipe, write, caller, row).await;
        }
        match store::by_key(pipe, &new.key).await.map_err(internal)? {
            None => continue,
            Some(row) if row.granted => return Err(key_taken(&new.key)),
            Some(row) if row.registered_by == caller.id => {
                // Granted or deleted since it was read: the next attempt sees which.
                let Some(row) = store::update_pending(pipe, &row.id, &caller.id, &new).await.map_err(internal)? else {
                    continue;
                };
                return grant_and_mark(pipe, write, caller, row).await;
            }
            Some(_) => return Err(Error::unavailable(REGISTRATION_PENDING)),
        }
    }
    Err(Error::unavailable(CREATE_RACED))
}

/// Grants `caller` the creator role on `row` and marks it granted. A refused grant deletes the
/// pending row; an unanswered one (Unavailable) may have landed, so the row stays for the
/// caller's repeat.
async fn grant_and_mark(pipe: &Pipe, write: &dyn AuthzWrite, caller: Principal, row: ProjectRow) -> Result<Project, Error> {
    if let Err(e) = write.grant_creator(AUTHZ_KIND.into(), row.id.clone(), caller.clone()).await {
        let e = authz(e);
        if e.status != Status::Unavailable {
            if let Err(undo) = store::delete_pending(pipe, &row.id, &caller.id).await {
                tracing::error!(project = %row.id, error = %undo, "tracker: a project whose creator grant failed stays pending");
            }
        }
        return Err(e);
    }
    let Some(row) = store::mark_granted(pipe, &row.id).await.map_err(internal)? else {
        return Err(Error::unavailable(CREATE_RACED));
    };
    // The creator role holds every action of the kind.
    let actions = ACTIONS.iter().filter(|action| **action != CREATE_PROJECT).map(|action| action.to_string()).collect();
    Ok(project(row, actions))
}

#[async_trait]
impl trackerapi::User for Projects {
    async fn create(
        &self,
        identity: Identity,
        key: String,
        name: String,
        description: String,
        public: bool,
    ) -> Result<Project, Error> {
        let caller = user(&identity)?;
        let new = NewProject { key, name, description, public };
        check_fields(&new)?;
        let held = self.query.actions(caller.clone(), AUTHZ_KIND.into(), None).await.map_err(authz)?;
        if !held.global.iter().any(|action| action == CREATE_PROJECT) {
            return Err(Error::forbidden(MAY_NOT_CREATE));
        }
        // Spawned so a caller that goes away after the insert cannot strand the row without
        // its grant.
        let (pipe, write) = (self.pipe.clone(), self.write.clone());
        tokio::spawn(async move { insert_and_grant(&pipe, &*write, caller, new).await })
            .await
            .map_err(|e| Error::internal(e.to_string()))?
    }

    async fn delete(&self, identity: Identity, project: String, confirm_key: String) -> Result<(), Error> {
        let caller = user(&identity)?;
        if is_project_id(&project) && store::by_id(&self.pipe, &project).await.map_err(internal)?.is_none() {
            // A delete whose drop_resource failed left the grants without their row: an admin
            // on the resource drops them. Anyone else meets NotFound, as for an id never used.
            let held = self.query.actions(caller, AUTHZ_KIND.into(), Some(project.clone())).await.map_err(authz)?;
            if !holds(&held, ADMIN) {
                return Err(Error::not_found(UNKNOWN_PROJECT));
            }
            return self.write.drop_resource(AUTHZ_KIND.into(), project).await.map_err(authz);
        }
        let (row, held) = self.visible(&caller, &project).await?;
        if !holds(&held, ADMIN) {
            return Err(Error::forbidden(MAY_NOT_ADMINISTER));
        }
        if confirm_key != row.key {
            return Err(Error::invalid(CONFIRM_MISMATCH));
        }
        // Spawned so a caller that goes away after the delete cannot leave the grants behind. A
        // pending row's in-flight grant then misses its row or meets the dropped resource.
        let (pipe, write) = (self.pipe.clone(), self.write.clone());
        tokio::spawn(async move {
            store::delete(&pipe, &row.id).await.map_err(internal)?;
            write.drop_resource(AUTHZ_KIND.into(), row.id).await.map_err(authz)
        })
        .await
        .map_err(|e| Error::internal(e.to_string()))?
    }

    async fn list(&self, identity: Identity, cursor: String, limit: i64) -> Result<ProjectPage, Error> {
        let caller = user(&identity)?;
        if limit < 0 {
            return Err(Error::invalid(NEGATIVE_LIMIT));
        }
        let limit = if limit == 0 { DEFAULT_PAGE_LIMIT } else { limit.min(MAX_PAGE_LIMIT) };
        if cursor.len() > MAX_CURSOR_BYTES || (!cursor.is_empty() && check_key(&cursor).is_err()) {
            return Err(Error::invalid(MALFORMED_CURSOR));
        }
        let grants = self.read_grants(&caller).await?;
        let (all, ids) = match grants {
            None => (true, Vec::new()),
            Some(ids) => (false, ids),
        };
        let mut rows = store::page(&self.pipe, all, &ids, &cursor, limit + 1).await.map_err(internal)?;
        let next = if rows.len() as i64 > limit {
            rows.truncate(limit as usize);
            rows.last().map(|row| row.key.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        let mut projects = Vec::with_capacity(rows.len());
        for row in rows {
            let held = self
                .query
                .actions(caller.clone(), AUTHZ_KIND.into(), Some(row.id.clone()))
                .await
                .map_err(authz)?;
            projects.push(project(row, project_actions(&held)));
        }
        Ok(ProjectPage { projects, next })
    }

    async fn get(&self, identity: Identity, project_id: String) -> Result<Project, Error> {
        let caller = user(&identity)?;
        let (row, held) = self.visible(&caller, &project_id).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        Ok(project(row, project_actions(&held)))
    }

    async fn set_visibility(&self, identity: Identity, project: String, public: bool, shown_public: bool) -> Result<(), Error> {
        let caller = user(&identity)?;
        let (row, held) = self.visible(&caller, &project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        if !holds(&held, ADMIN) {
            return Err(Error::forbidden(MAY_NOT_ADMINISTER));
        }
        if public == shown_public {
            return Err(Error::invalid(VISIBILITY_UNCHANGED));
        }
        if !store::set_public(&self.pipe, &row.id, public, shown_public).await.map_err(internal)? {
            return Err(Error::conflict(VISIBILITY_CHANGED));
        }
        Ok(())
    }
}
