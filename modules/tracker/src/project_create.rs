//! The writes of a project create (`trackerapi::User::create`): the pending row, its repository link and the creator
//! grant that settles it.

use authzapi::{AuthzWrite, Principal};
use opsapi::{Error, Status};
use pgpipe::Pipe;
use trackerapi::{Project, ACTIONS, AUTHZ_KIND};

use crate::service::{
    authz, internal, is_project_action, key_taken, project, CREATE_RACED, PENDING_REPOSITORY, REGISTRATION_PENDING,
    REPOSITORY_TAKEN, USER_PURGED,
};
use crate::store::{self, Inserted, NewProject, PendingLinked, ProjectRow};

const INSERT_ATTEMPTS: usize = 3;

/// Inserts the row, links its repository and settles its creator grant. A row of the key that is
/// granted is the key taken; one pending for `caller` takes this call's fields under its id and is finished by it,
/// unless it links another repository (Conflict [`PENDING_REPOSITORY`], the row left as it was);
/// one pending for another caller is Unavailable [`REGISTRATION_PENDING`]. A deleted caller is
/// Forbidden [`USER_PURGED`].
pub(crate) async fn insert_and_grant(
    pipe: &Pipe,
    write: &dyn AuthzWrite,
    caller: Principal,
    new: NewProject,
) -> Result<Project, Error> {
    for _ in 0..INSERT_ATTEMPTS {
        let row = match store::insert(pipe, &new, &caller.id).await.map_err(internal)? {
            Inserted::Row(row) => row,
            Inserted::Purged => return Err(Error::forbidden(USER_PURGED)),
            Inserted::Taken => match store::by_key(pipe, &new.key).await.map_err(internal)? {
                None => continue,
                Some(row) if row.granted => return Err(key_taken(&new.key)),
                Some(row) if row.registered_by == caller.id => {
                    // Refused before the fields are written, so a refused repeat changes nothing.
                    if !row.repository.is_empty() && row.repository != new.repository {
                        return Err(Error::conflict(PENDING_REPOSITORY));
                    }
                    // Granted or deleted since it was read: the next attempt sees which.
                    let Some(row) = store::update_pending(pipe, &row.id, &caller.id, &new)
                        .await
                        .map_err(internal)?
                    else {
                        continue;
                    };
                    row
                }
                Some(_) => return Err(Error::unavailable(REGISTRATION_PENDING)),
            },
        };
        let Some(row) = link_pending(pipe, &caller, row, &new.repository).await? else {
            continue;
        };
        return grant_and_mark(pipe, write, caller, row).await;
    }
    Err(Error::unavailable(CREATE_RACED))
}

/// Links `repository` (empty for none) to `caller`'s pending `row`; `None` when the row changed
/// since it was read. A pending row linking another repository is Conflict
/// [`PENDING_REPOSITORY`]; a repository another project links deletes the row and is Conflict
/// [`REPOSITORY_TAKEN`].
async fn link_pending(
    pipe: &Pipe,
    caller: &Principal,
    row: ProjectRow,
    repository: &str,
) -> Result<Option<ProjectRow>, Error> {
    if row.repository == repository {
        return Ok(Some(row));
    }
    if !row.repository.is_empty() {
        return Err(Error::conflict(PENDING_REPOSITORY));
    }
    match store::set_pending_repository(pipe, &row.id, repository)
        .await
        .map_err(internal)?
    {
        PendingLinked::Row(row) => Ok(Some(row)),
        PendingLinked::Stale => Ok(None),
        PendingLinked::Taken => {
            if let Err(undo) = store::delete_pending(pipe, &row.id, &caller.id).await {
                tracing::error!(project = %row.id, error = %undo, "tracker: a project whose repository is taken stays pending");
            }
            Err(Error::conflict(REPOSITORY_TAKEN))
        }
    }
}

/// Grants `caller` the creator role on `row` and marks it granted. A refused grant deletes the
/// pending row; an unanswered one (Unavailable) may have landed, so the row stays for the
/// caller's repeat.
async fn grant_and_mark(
    pipe: &Pipe,
    write: &dyn AuthzWrite,
    caller: Principal,
    row: ProjectRow,
) -> Result<Project, Error> {
    if let Err(e) = write
        .grant_creator(AUTHZ_KIND.into(), row.id.clone(), caller.clone())
        .await
    {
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
    let actions = ACTIONS
        .iter()
        .filter(|action| is_project_action(action))
        .map(|action| action.to_string())
        .collect();
    Ok(project(row, actions))
}
