//! The project registry (`trackerapi::User`); its member ops are `members.rs`, its area ops
//! `areas.rs`, its milestone writes `milestones.rs`, its roadmap writes `roadmaps.rs`. The row is inserted before its creator grant and marked granted after it; the row
//! alone records visibility, authz holds only permissions.

use std::sync::Arc;

use accountsapi::{Agents, Directory};
use async_trait::async_trait;
use authzapi::{Actions, AuthzQuery, AuthzWrite, Principal, PrincipalKind, Resources};
use opsapi::{Error, Identity, Status};
use pgpipe::Pipe;
use trackerapi::{
    check_key, Area, AreaPaths, Areas, Member, Members, PlanEdit, PlanEdited, Project, ProjectPage, ScopeMode,
    StepEvent, StepEventPage, StepExtension, StepScope, Vocabulary, ACTIONS, ADMIN, AUTHZ_KIND, CREATE_PROJECT,
    MAX_DESCRIPTION_BYTES, MAX_NAME_BYTES, READ,
};

use crate::milestones::{CreateMilestone, EditMilestone, MilestoneChange};
use crate::plan_edit::EditPlan;
use crate::query::page_limit;
use crate::roadmaps::{CreateRoadmap, EditRoadmap, RoadmapChange};
use crate::step_events::RecordStepEvent;
use crate::store::{self, Inserted, NewProject, PendingLinked, ProjectRow, Relinked};

pub(crate) const MISSING_USER: &str = "tracker: a user identity is required";
pub(crate) const UNKNOWN_PROJECT: &str = "tracker: unknown project";
pub(crate) const MAY_NOT_CREATE: &str = "tracker: creating a project needs create-project";
pub(crate) const MAY_NOT_ADMINISTER: &str = "tracker: this needs admin on the project";
pub(crate) const REGISTRATION_PENDING: &str = "tracker: the project's registration is not settled yet";
pub(crate) const USER_PURGED: &str = "tracker: the user is deleted";
pub(crate) const CREATE_RACED: &str = "tracker: the project changed during the create; try again";
pub(crate) const KIND_NOT_DECLARED: &str = "tracker: the tracker kind is not declared with authz yet";
pub(crate) const CONFIRM_MISMATCH: &str = "confirm_key: not the project's key";
pub(crate) const VISIBILITY_UNCHANGED: &str = "public: equal to shown_public";
pub(crate) const VISIBILITY_CHANGED: &str = "tracker: the project's visibility changed since it was shown";
pub(crate) const MALFORMED_REPOSITORY: &str = "repository: 32 lowercase hex digits, or empty";
pub(crate) const MALFORMED_REPOSITORY_ID: &str = "repository: 32 lowercase hex digits";
pub(crate) const MALFORMED_SHOWN_REPOSITORY: &str = "shown_repository: 32 lowercase hex digits, or empty";
pub(crate) const REPOSITORY_UNCHANGED: &str = "repository: equal to shown_repository";
pub(crate) const REPOSITORY_CHANGED: &str = "tracker: the project's repository changed since it was shown";
pub(crate) const REPOSITORY_TAKEN: &str = "tracker: another project is linked to the repository";
pub(crate) const PENDING_REPOSITORY: &str = "tracker: the pending project links another repository";
pub(crate) const MAY_NOT_LINK: &str = "tracker: linking needs admin or owner on the lore repository";
pub(crate) const LOREHUB_KIND_NOT_DECLARED: &str = "tracker: the lorehub kind is not declared with authz";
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
    pub(crate) users: Arc<dyn Directory>,
    /// Which callers are agents, and whose: [`Projects::effective_member`].
    pub(crate) agents: Arc<dyn Agents>,
}

pub(crate) fn user(identity: &Identity) -> Result<Principal, Error> {
    identity
        .user_id()
        .map(|id| Principal {
            kind: PrincipalKind::User,
            id: id.to_string(),
        })
        .ok_or_else(|| Error::invalid(MISSING_USER))
}

pub(crate) fn internal(e: pgpipe::Error) -> Error {
    tracing::error!(error = %e, "tracker: a project statement failed");
    Error::internal(e.to_string())
}

/// authz's answer for an undeclared kind is Unavailable here: nothing is allowed before the
/// kind exists. Every other authz error passes through.
pub(crate) fn authz(e: Error) -> Error {
    if e.status == Status::NotFound && e.msg == authzapi::UNKNOWN_KIND {
        return Error::unavailable(KIND_NOT_DECLARED);
    }
    e
}

/// A Lore repository id as its authz resource names it: 32 lowercase hex digits.
pub(crate) fn is_repository(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A Lore repository id as its authz resource names it, or empty (no repository).
pub(crate) fn is_repository_or_empty(id: &str) -> bool {
    id.is_empty() || is_repository(id)
}

/// A canonical (lowercase, hyphenated) uuid, the only form a project or area id takes.
pub(crate) fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

pub(crate) fn holds(held: &Actions, action: &str) -> bool {
    held.global.iter().chain(&held.resource).any(|held| held == action)
}

/// An action of the kind held on a project; [`CREATE_PROJECT`] is global only.
pub(crate) fn is_project_action(action: &str) -> bool {
    action != CREATE_PROJECT && ACTIONS.contains(&action)
}

/// The project actions held, in catalog order.
fn project_actions(held: &Actions) -> Vec<String> {
    ACTIONS
        .iter()
        .filter(|action| is_project_action(action) && holds(held, action))
        .map(|action| action.to_string())
        .collect()
}

/// A pending row is never readable through its visibility, only through a grant. The SQL twin is
/// `tracker.project_readable`; `service_tests` holds the two to the same answers.
pub(crate) fn readable(row: &ProjectRow, held: &Actions) -> bool {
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
        repository: row.repository,
    }
}

/// `row` as `caller` reads it: the anonymous caller (`None`, the public reads) is never told
/// the linked repository, which may be private.
fn project_for(caller: Option<&Principal>, row: ProjectRow, held: &Actions) -> Project {
    let mut seen = project(row, project_actions(held));
    if caller.is_none() {
        seen.repository.clear();
    }
    seen
}

fn check_fields(new: &NewProject) -> Result<(), Error> {
    check_key(&new.key)?;
    if new.name.is_empty() || new.name.len() > MAX_NAME_BYTES {
        return Err(Error::invalid(format!("name: 1 to {MAX_NAME_BYTES} bytes")));
    }
    if new.description.len() > MAX_DESCRIPTION_BYTES {
        return Err(Error::invalid(format!(
            "description: at most {MAX_DESCRIPTION_BYTES} bytes"
        )));
    }
    if !is_repository_or_empty(&new.repository) {
        return Err(Error::invalid(MALFORMED_REPOSITORY));
    }
    Ok(())
}

impl Projects {
    /// [`Self::visible_to`] for a user.
    pub(crate) async fn visible(&self, caller: &Principal, project: &str) -> Result<(ProjectRow, Actions), Error> {
        self.visible_to(Some(caller), project).await
    }

    /// The row of `project` (by id or key) and what `caller` holds on it, when the caller can read it;
    /// NotFound otherwise, whether or not the row exists. `None` is the anonymous caller.
    pub(crate) async fn project_by_id_or_key(
        &self,
        caller: Option<&Principal>,
        project: &str,
    ) -> Result<(ProjectRow, Actions), Error> {
        let row = if is_uuid(project) {
            store::by_id(&self.pipe, project).await.map_err(internal)?
        } else if check_key(project).is_ok() {
            store::by_key(&self.pipe, project).await.map_err(internal)?
        } else {
            return Err(Error::not_found(UNKNOWN_PROJECT));
        };
        let Some(row) = row else {
            return Err(Error::not_found(UNKNOWN_PROJECT));
        };
        self.readable_to(caller, row).await
    }

    /// The row of `project` and what `caller` holds on it, when the caller can read it; NotFound
    /// otherwise, whether or not the row exists. `None` is the anonymous caller.
    pub(crate) async fn visible_to(
        &self,
        caller: Option<&Principal>,
        project: &str,
    ) -> Result<(ProjectRow, Actions), Error> {
        self.project_by_id_or_key(caller, project).await
    }

    /// `row` and what `caller` holds on it, when the caller can read it; NotFound otherwise.
    pub(crate) async fn readable_to(
        &self,
        caller: Option<&Principal>,
        row: ProjectRow,
    ) -> Result<(ProjectRow, Actions), Error> {
        let held = self.held_on(caller, &row.id).await?;
        if !readable(&row, &held) {
            return Err(Error::not_found(UNKNOWN_PROJECT));
        }
        Ok((row, held))
    }

    /// What `caller` holds on `project`. The anonymous caller holds nothing, so it reads only
    /// what [`readable`] grants a granted public row, and authz is not asked.
    async fn held_on(&self, caller: Option<&Principal>, project: &str) -> Result<Actions, Error> {
        match caller {
            Some(caller) => self
                .query
                .actions(caller.clone(), AUTHZ_KIND.into(), Some(project.into()))
                .await
                .map_err(authz),
            None => Ok(Actions {
                global: Vec::new(),
                resource: Vec::new(),
            }),
        }
    }

    /// [`Self::read_grants`], the anonymous caller holding none.
    async fn read_grants_of(&self, caller: Option<&Principal>) -> Result<Option<Vec<String>>, Error> {
        match caller {
            Some(caller) => self.read_grants(caller).await,
            None => Ok(Some(Vec::new())),
        }
    }

    /// One page of the projects `caller` can read, by key (`User::list`).
    async fn page(&self, caller: Option<&Principal>, cursor: String, limit: i64) -> Result<ProjectPage, Error> {
        let limit = page_limit(limit)?;
        if !cursor.is_empty() && check_key(&cursor).is_err() {
            return Err(Error::invalid(MALFORMED_CURSOR));
        }
        let (all, ids) = match self.read_grants_of(caller).await? {
            None => (true, Vec::new()),
            Some(ids) => (false, ids),
        };
        let mut rows = store::page(&self.pipe, all, &ids, &cursor, limit + 1)
            .await
            .map_err(internal)?;
        let next = if rows.len() as i64 > limit {
            rows.truncate(limit as usize);
            rows.last().map(|row| row.key.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        let mut projects = Vec::with_capacity(rows.len());
        for row in rows {
            let held = self.held_on(caller, &row.id).await?;
            projects.push(project_for(caller, row, &held));
        }
        Ok(ProjectPage { projects, next })
    }

    /// `project` as `caller` sees it (`User::get`).
    async fn one(&self, caller: Option<&Principal>, project_id: &str) -> Result<Project, Error> {
        let (row, held) = self.visible_to(caller, project_id).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        Ok(project_for(caller, row, &held))
    }

    /// The granted project linked to `repository` as `caller` reads it; NotFound if unlinked or unreadable.
    pub(crate) async fn project_by_repo(&self, caller: Option<&Principal>, repository: &str) -> Result<Project, Error> {
        if !is_repository(repository) {
            return Err(Error::invalid(MALFORMED_REPOSITORY_ID));
        }
        let Some(row) = store::by_repository(&self.pipe, repository).await.map_err(internal)? else {
            return Err(Error::not_found(UNKNOWN_PROJECT));
        };
        let (row, held) = self.readable_to(caller, row).await?;
        Ok(project_for(caller, row, &held))
    }

    /// [`Self::visible`] for a granted project on which `caller` holds [`ADMIN`]: a pending one is
    /// Unavailable, one without it Forbidden.
    pub(crate) async fn administered(&self, caller: &Principal, project: &str) -> Result<(ProjectRow, Actions), Error> {
        let (row, held) = self.visible(caller, project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        if !holds(&held, ADMIN) {
            return Err(Error::forbidden(MAY_NOT_ADMINISTER));
        }
        Ok((row, held))
    }

    /// `caller` itself (an agent by its own grants) holds lorehub's admin or owner on `repository`,
    /// global or on it, else Forbidden. authz without the lorehub kind (lorehub never booted against it)
    /// is Unavailable; every other authz error passes through.
    async fn may_link(&self, caller: Principal, repository: &str) -> Result<(), Error> {
        let held = self
            .query
            .actions(caller, lorehubapi::AUTHZ_KIND.to_string(), Some(repository.to_string()))
            .await
            .map_err(|e| {
                if e.status == Status::NotFound && e.msg == authzapi::UNKNOWN_KIND {
                    return Error::unavailable(LOREHUB_KIND_NOT_DECLARED);
                }
                e
            })?;
        if holds(&held, lorehubapi::ADMIN_ACTION) || holds(&held, lorehubapi::OWNER_ACTION) {
            return Ok(());
        }
        Err(Error::forbidden(MAY_NOT_LINK))
    }

    /// Every resource on which `caller` holds [`READ`]; `None` when its global role holds it.
    pub(crate) async fn read_grants(&self, caller: &Principal) -> Result<Option<Vec<String>>, Error> {
        let mut ids = Vec::new();
        let mut cursor = None;
        loop {
            let page = self
                .query
                .resources_for(
                    caller.clone(),
                    AUTHZ_KIND.into(),
                    READ.into(),
                    cursor,
                    authzapi::MAX_PAGE_LIMIT,
                )
                .await
                .map_err(authz)?;
            match page {
                Resources::All => return Ok(None),
                Resources::Only { resources, next } => {
                    ids.extend(resources.into_iter().filter(|id| is_uuid(id)));
                    match next {
                        Some(next) => cursor = Some(next),
                        None => return Ok(Some(ids)),
                    }
                }
            }
        }
    }
}

/// Inserts the row, links its repository and settles its creator grant. A row of the key that is
/// granted is the key taken; one pending for `caller` takes this call's fields under its id and is finished by it,
/// unless it links another repository (Conflict [`PENDING_REPOSITORY`], the row left as it was);
/// one pending for another caller is Unavailable [`REGISTRATION_PENDING`]. A deleted caller is
/// Forbidden [`USER_PURGED`].
async fn insert_and_grant(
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

/// The answer of the roadmap reads and of a milestone's roadmap until they land (tracker-roadmaps steps 3 and 4).
const ROADMAPS_PENDING: &str = "tracker: roadmaps are not available yet";

#[async_trait]
impl trackerapi::User for Projects {
    async fn list_milestones(&self, identity: Identity, project: String) -> Result<trackerapi::Milestones, Error> {
        self.milestone_list(Some(&user(&identity)?), project).await
    }

    async fn public_milestones(&self, project: String) -> Result<trackerapi::Milestones, Error> {
        self.milestone_list(None, project).await
    }

    async fn get_milestone(
        &self,
        identity: Identity,
        project: String,
        milestone: String,
    ) -> Result<trackerapi::MilestoneDetail, Error> {
        self.milestone_detail(Some(&user(&identity)?), project, milestone).await
    }

    async fn public_milestone(&self, project: String, milestone: String) -> Result<trackerapi::MilestoneDetail, Error> {
        self.milestone_detail(None, project, milestone).await
    }

    async fn create_milestone(
        &self,
        identity: Identity,
        project: String,
        title: String,
        description: String,
        due_date: String,
        roadmap: Option<String>,
        on_behalf_of: String,
        model: String,
    ) -> Result<trackerapi::Milestone, Error> {
        if roadmap.is_some() {
            return Err(Error::unavailable(ROADMAPS_PENDING));
        }
        let new = CreateMilestone {
            project,
            title,
            description,
            due_date,
            on_behalf_of,
            model,
        };
        self.milestone_create(user(&identity)?, new).await
    }

    async fn edit_milestone(
        &self,
        identity: Identity,
        project: String,
        milestone: String,
        expected_version: i64,
        title: String,
        description: String,
        due_date: String,
        roadmap: Option<String>,
        clear: Vec<String>,
        on_behalf_of: String,
        model: String,
    ) -> Result<trackerapi::Milestone, Error> {
        if roadmap.is_some() || clear.iter().any(|field| field == "roadmap") {
            return Err(Error::unavailable(ROADMAPS_PENDING));
        }
        let edit = EditMilestone {
            project,
            milestone,
            expected_version,
            title,
            description,
            due_date,
            clear,
            on_behalf_of,
            model,
        };
        self.milestone_edit(user(&identity)?, edit).await
    }

    async fn set_milestone_state(
        &self,
        identity: Identity,
        project: String,
        milestone: String,
        expected_version: i64,
        state: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<trackerapi::Milestone, Error> {
        let change = MilestoneChange {
            project,
            milestone,
            expected_version,
            state,
            on_behalf_of,
            model,
        };
        self.milestone_set_state(user(&identity)?, change).await
    }

    async fn delete_milestone(
        &self,
        identity: Identity,
        project: String,
        milestone: String,
        expected_version: i64,
        on_behalf_of: String,
        model: String,
    ) -> Result<(), Error> {
        let change = MilestoneChange {
            project,
            milestone,
            expected_version,
            state: String::new(),
            on_behalf_of,
            model,
        };
        self.milestone_delete(user(&identity)?, change).await
    }

    async fn list_roadmaps(&self, _identity: Identity, _project: String) -> Result<trackerapi::Roadmaps, Error> {
        Err(Error::unavailable(ROADMAPS_PENDING))
    }

    async fn public_roadmaps(&self, _project: String) -> Result<trackerapi::Roadmaps, Error> {
        Err(Error::unavailable(ROADMAPS_PENDING))
    }

    async fn get_roadmap(
        &self,
        _identity: Identity,
        _project: String,
        _roadmap: String,
    ) -> Result<trackerapi::RoadmapDetail, Error> {
        Err(Error::unavailable(ROADMAPS_PENDING))
    }

    async fn public_roadmap(&self, _project: String, _roadmap: String) -> Result<trackerapi::RoadmapDetail, Error> {
        Err(Error::unavailable(ROADMAPS_PENDING))
    }

    async fn create_roadmap(
        &self,
        identity: Identity,
        project: String,
        name: String,
        description: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<trackerapi::Roadmap, Error> {
        let new = CreateRoadmap {
            project,
            name,
            description,
            on_behalf_of,
            model,
        };
        self.roadmap_create(user(&identity)?, new).await
    }

    async fn edit_roadmap(
        &self,
        identity: Identity,
        project: String,
        roadmap: String,
        expected_version: i64,
        name: String,
        description: String,
        clear: Vec<String>,
        on_behalf_of: String,
        model: String,
    ) -> Result<trackerapi::Roadmap, Error> {
        let edit = EditRoadmap {
            project,
            roadmap,
            expected_version,
            name,
            description,
            clear,
            on_behalf_of,
            model,
        };
        self.roadmap_edit(user(&identity)?, edit).await
    }

    async fn set_roadmap_state(
        &self,
        identity: Identity,
        project: String,
        roadmap: String,
        expected_version: i64,
        state: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<trackerapi::Roadmap, Error> {
        let change = RoadmapChange {
            project,
            roadmap,
            expected_version,
            state,
            on_behalf_of,
            model,
        };
        self.roadmap_set_state(user(&identity)?, change).await
    }

    async fn delete_roadmap(
        &self,
        identity: Identity,
        project: String,
        roadmap: String,
        expected_version: i64,
        on_behalf_of: String,
        model: String,
    ) -> Result<(), Error> {
        let change = RoadmapChange {
            project,
            roadmap,
            expected_version,
            state: String::new(),
            on_behalf_of,
            model,
        };
        self.roadmap_delete(user(&identity)?, change).await
    }

    async fn create(
        &self,
        identity: Identity,
        key: String,
        name: String,
        description: String,
        public: bool,
        repository: String,
    ) -> Result<Project, Error> {
        let caller = user(&identity)?;
        let new = NewProject {
            key,
            name,
            description,
            public,
            repository,
        };
        check_fields(&new)?;
        if new.repository.is_empty() {
            let held = self
                .query
                .actions(caller.clone(), AUTHZ_KIND.into(), None)
                .await
                .map_err(authz)?;
            if !held.global.iter().any(|action| action == CREATE_PROJECT) {
                return Err(Error::forbidden(MAY_NOT_CREATE));
            }
        } else {
            self.may_link(caller.clone(), &new.repository).await?;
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
        if is_uuid(&project) && store::by_id(&self.pipe, &project).await.map_err(internal)?.is_none() {
            // A delete whose drop_resource failed left the grants without their row: an admin
            // on the resource drops them. Anyone else meets NotFound, as for an id never used.
            let held = self
                .query
                .actions(caller, AUTHZ_KIND.into(), Some(project.clone()))
                .await
                .map_err(authz)?;
            if !holds(&held, ADMIN) {
                return Err(Error::not_found(UNKNOWN_PROJECT));
            }
            return self
                .write
                .drop_resource(AUTHZ_KIND.into(), project)
                .await
                .map_err(authz);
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
        self.page(Some(&user(&identity)?), cursor, limit).await
    }

    async fn get(&self, identity: Identity, project_id: String) -> Result<Project, Error> {
        self.one(Some(&user(&identity)?), &project_id).await
    }

    async fn project_by_repository(&self, identity: Identity, repository: String) -> Result<Project, Error> {
        let caller = user(&identity)?;
        self.project_by_repo(Some(&caller), &repository).await
    }

    async fn public_projects(&self, cursor: String, limit: i64) -> Result<ProjectPage, Error> {
        self.page(None, cursor, limit).await
    }

    async fn public_project(&self, project_id: String) -> Result<Project, Error> {
        self.one(None, &project_id).await
    }

    async fn public_project_by_repository(&self, repository: String) -> Result<Project, Error> {
        self.project_by_repo(None, &repository).await
    }

    async fn set_visibility(
        &self,
        identity: Identity,
        project: String,
        public: bool,
        shown_public: bool,
    ) -> Result<(), Error> {
        let caller = user(&identity)?;
        let (row, _) = self.administered(&caller, &project).await?;
        if public == shown_public {
            return Err(Error::invalid(VISIBILITY_UNCHANGED));
        }
        if !store::set_public(&self.pipe, &row.id, public, shown_public)
            .await
            .map_err(internal)?
        {
            return Err(Error::conflict(VISIBILITY_CHANGED));
        }
        Ok(())
    }

    async fn set_repository(
        &self,
        identity: Identity,
        project: String,
        repository: String,
        shown_repository: String,
    ) -> Result<(), Error> {
        if !is_repository_or_empty(&repository) {
            return Err(Error::invalid(MALFORMED_REPOSITORY));
        }
        if !is_repository_or_empty(&shown_repository) {
            return Err(Error::invalid(MALFORMED_SHOWN_REPOSITORY));
        }
        let caller = user(&identity)?;
        let (row, _) = self.administered(&caller, &project).await?;
        if repository == shown_repository {
            return Err(Error::invalid(REPOSITORY_UNCHANGED));
        }
        if !repository.is_empty() {
            self.may_link(caller, &repository).await?;
        }
        match store::set_repository(&self.pipe, &row.id, &shown_repository, &repository)
            .await
            .map_err(internal)?
        {
            Relinked::Set => Ok(()),
            Relinked::Stale => Err(Error::conflict(REPOSITORY_CHANGED)),
            Relinked::Taken => Err(Error::conflict(REPOSITORY_TAKEN)),
        }
    }

    async fn members(&self, identity: Identity, project: String) -> Result<Members, Error> {
        self.member_list(user(&identity)?, project).await
    }

    async fn add_member(
        &self,
        identity: Identity,
        project: String,
        handle: String,
        role: String,
    ) -> Result<Member, Error> {
        self.member_add(user(&identity)?, project, handle, role).await
    }

    async fn change_member(
        &self,
        identity: Identity,
        project: String,
        user_id: String,
        role: String,
        shown_role: String,
    ) -> Result<Member, Error> {
        self.member_change(user(&identity)?, project, user_id, role, shown_role)
            .await
    }

    async fn remove_member(
        &self,
        identity: Identity,
        project: String,
        user_id: String,
        shown_role: String,
    ) -> Result<(), Error> {
        self.member_remove(user(&identity)?, project, user_id, shown_role).await
    }

    async fn areas(&self, identity: Identity, project: String) -> Result<Areas, Error> {
        self.area_list(Some(&user(&identity)?), project).await
    }

    async fn public_areas(&self, project: String) -> Result<Areas, Error> {
        self.area_list(None, project).await
    }

    async fn add_area(&self, identity: Identity, project: String, name: String) -> Result<Area, Error> {
        self.area_add(user(&identity)?, project, name).await
    }

    async fn rename_area(
        &self,
        identity: Identity,
        project: String,
        area: String,
        name: String,
    ) -> Result<Area, Error> {
        self.area_rename(user(&identity)?, project, area, name).await
    }

    async fn archive_area(&self, identity: Identity, project: String, area: String) -> Result<(), Error> {
        self.area_archive(user(&identity)?, project, area).await
    }

    async fn set_area_paths(
        &self,
        identity: Identity,
        project: String,
        area: String,
        patterns: Vec<String>,
    ) -> Result<AreaPaths, Error> {
        self.area_set_paths(user(&identity)?, project, area, patterns).await
    }

    async fn set_scope_mode(
        &self,
        identity: Identity,
        project: String,
        mode: String,
        from_mode: String,
    ) -> Result<ScopeMode, Error> {
        self.scope_set_mode(user(&identity)?, project, mode, from_mode).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn edit_plan(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        expected_version: i64,
        edit: PlanEdit,
        on_behalf_of: String,
        model: String,
    ) -> Result<PlanEdited, Error> {
        let edit = EditPlan {
            project,
            slug,
            expected_version,
            edit,
            on_behalf_of,
            model,
        };
        self.plan_edit(user(&identity)?, edit).await
    }

    async fn step_scope(&self, identity: Identity, project: String) -> Result<StepScope, Error> {
        self.scope_read(user(&identity)?, project).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_step_event(
        &self,
        identity: Identity,
        key: String,
        command: String,
        exit_code: i32,
        state: String,
        detail: serde_json::Value,
        extensions: Vec<StepExtension>,
        model: String,
        on_behalf_of: String,
    ) -> Result<StepEvent, Error> {
        let write = RecordStepEvent {
            key,
            command,
            exit_code,
            state,
            detail,
            extensions,
            model,
            on_behalf_of,
        };
        self.item_record_step_event(user(&identity)?, write).await
    }

    async fn step_events(
        &self,
        identity: Identity,
        key: String,
        cursor: String,
        limit: i64,
    ) -> Result<StepEventPage, Error> {
        self.item_step_events(user(&identity)?, key, cursor, limit).await
    }

    async fn vocabulary(&self, identity: Identity) -> Result<Vocabulary, Error> {
        user(&identity)?;
        self.vocabulary_read().await
    }

    async fn public_vocabulary(&self) -> Result<Vocabulary, Error> {
        self.vocabulary_read().await
    }
}
