//! `trackerapi` — the tracker module's PURE, transport-free contract under the `tracker`
//! prefix: the authz kind with its actions and default roles, the project key rule and the
//! client-facing [`User`] capability, and the item contract with its [`Items`] capability
//! (`items.rs`). `#[rpc]` generates their transport-free surfaces into the child `user_rpc` and
//! `items_rpc` modules; the edge-dependent glue lives in the sibling `trackerrpc`.
//!
//! A project is a resource of [`AUTHZ_KIND`] named by its id. Its row is the only record of
//! its visibility; authz holds permissions only. A project the caller cannot read is
//! [`opsapi::Status::NotFound`], never `Forbidden`: a 403 would confirm the id names a real
//! project.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;

mod documents;
mod item_types;
mod items;
mod link_kinds;
mod list_fields;
mod milestones;
mod plan_edit;
mod project_types;
mod roadmaps;
mod saved_views;
mod scope;
mod step_events;
pub use documents::*;
pub use item_types::*;
pub use items::*;
pub use link_kinds::*;
pub use list_fields::*;
pub use milestones::*;
pub use plan_edit::*;
pub use project_types::*;
pub use roadmaps::*;
pub use saved_views::*;
pub use scope::*;
pub use step_events::*;

/// The authz kind the tracker declares: a project is a resource of it, named by its id.
pub const AUTHZ_KIND: &str = "tracker";

/// Reads a project and everything in it.
pub const READ: &str = "read";
/// Writes in a project.
pub const WRITE: &str = "write";
/// Settles what a project's decision states wait for.
pub const DECIDE: &str = "decide";
/// Administers a project: its members, areas, visibility and deletion.
pub const ADMIN: &str = "admin";
/// Creates projects; held through a global role on the kind, never through a project role.
pub const CREATE_PROJECT: &str = "create-project";
/// Every action of [`AUTHZ_KIND`], in catalog order.
pub const ACTIONS: [&str; 5] = [READ, WRITE, DECIDE, ADMIN, CREATE_PROJECT];

pub const VIEWER_ROLE: &str = "viewer";
pub const CONTRIBUTOR_ROLE: &str = "contributor";
pub const MAINTAINER_ROLE: &str = "maintainer";
pub const ADMIN_ROLE: &str = "admin";
/// The project roles the tracker declares with its kind, each with its actions. A project's
/// creator holds authz's own creator role instead, which holds every action.
pub const DEFAULT_ROLES: [(&str, &[&str]); 4] = [
    (VIEWER_ROLE, &[READ]),
    (CONTRIBUTOR_ROLE, &[READ, WRITE]),
    (MAINTAINER_ROLE, &[READ, WRITE, DECIDE]),
    (ADMIN_ROLE, &[READ, WRITE, DECIDE, ADMIN]),
];
/// The global role the tracker declares with its kind, holding only [`CREATE_PROJECT`].
pub const PROJECT_CREATOR_ROLE: &str = "project-creator";

/// Letters in the shortest project key.
pub const MIN_KEY_LEN: usize = 2;
/// Letters in the longest project key.
pub const MAX_KEY_LEN: usize = 10;

/// Bytes of a project name.
pub const MAX_NAME_BYTES: usize = 255;
/// Bytes of a project description.
pub const MAX_DESCRIPTION_BYTES: usize = 4096;

/// Bytes of a user's `Name#1234` handle, as accounts caps it; a longer one is Invalid.
pub const MAX_HANDLE_BYTES: usize = 133;
/// Bytes of a role name, as authz caps a name; a longer one is Invalid.
pub const MAX_ROLE_BYTES: usize = 64;
/// Bytes of a user id, as authz caps a principal id; an empty or longer one is Invalid.
pub const MAX_USER_ID_BYTES: usize = 64;
/// Bytes of an area name.
pub const MAX_AREA_NAME_BYTES: usize = 255;

/// Upper bound on a [`User::list`] `limit`; a larger value is clamped to it.
pub const MAX_PAGE_LIMIT: i64 = 100;
/// The page size [`User::list`] uses when `limit == 0`.
pub const DEFAULT_PAGE_LIMIT: i64 = 50;
/// A project key: [`MIN_KEY_LEN`] to [`MAX_KEY_LEN`] ASCII uppercase letters, the prefix of
/// its items' ids (`SWG-123`). Anything else is Invalid. Uniqueness among projects is the
/// tracker's check, not this one.
pub fn check_key(key: &str) -> Result<(), Error> {
    let len_ok = (MIN_KEY_LEN..=MAX_KEY_LEN).contains(&key.len());
    if !len_ok || !key.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(Error::invalid(format!(
            "key: {MIN_KEY_LEN} to {MAX_KEY_LEN} ASCII uppercase letters"
        )));
    }
    Ok(())
}

/// The client-facing project capability. Every op is `POST` with its arguments in the body
/// (the `#[http]` grammar has no query-parameter source) and needs a user identity, but the
/// `public_*` reads, which need only the gateway's API key. authz
/// unreachable, or the kind not yet declared, is [`opsapi::Status::Unavailable`]: nothing is
/// allowed without an answer.
#[rpc(prefix = "tracker")]
#[async_trait]
pub trait User: Send + Sync {
    /// Creates a project; the caller becomes its creator. A `key` failing [`check_key`] or held
    /// by another project, a `name` empty or over [`MAX_NAME_BYTES`], a `description` over
    /// [`MAX_DESCRIPTION_BYTES`] or a `repository` neither empty nor 32 lowercase hex is Invalid.
    /// With `repository` empty the caller needs the global [`CREATE_PROJECT`] (else Forbidden).
    /// With a repository the project links it, and instead of [`CREATE_PROJECT`] the caller itself
    /// (an agent by its own grants) needs lorehub's `admin` or `owner`, global or on that
    /// repository (else Forbidden; Unavailable while authz has no lorehub kind); a repository another project links is Conflict and creates
    /// nothing. Whether the repository is registered is not checked.
    /// A create whose creator grant did not land is finished by the same caller's repeat (one
    /// asking for another repository than the pending project holds is Conflict); another
    /// caller's create of that key meanwhile is Unavailable.
    #[http(verb = "POST", path = "/tracker/projects", auth = "user", success = 201)]
    async fn create(
        &self,
        identity: Identity,
        key: String,
        name: String,
        description: String,
        public: bool,
        repository: String,
    ) -> Result<Project, Error>;

    /// Deletes `project` (its id or its key) and drops its authz resource; the caller needs [`ADMIN`] there (else
    /// Forbidden) and `confirm_key` must be its key (else Invalid). A project the caller
    /// cannot read is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/delete",
        auth = "user",
        success = 204,
        path_args(project = "id")
    )]
    async fn delete(&self, identity: Identity, project: String, confirm_key: String) -> Result<(), Error>;

    /// One page of the projects the caller can read, by key. An empty `cursor` starts at the
    /// first page; `limit == 0` means [`DEFAULT_PAGE_LIMIT`] and a `limit` above
    /// [`MAX_PAGE_LIMIT`] is clamped to it. A cursor is the last project key of the previous page
    /// ([`ProjectPage::next`]); a negative `limit`, or a non-empty cursor that is no valid key
    /// ([`check_key`]), is Invalid.
    #[http(verb = "POST", path = "/tracker/projects/list", auth = "user", success = 200)]
    #[retry_safe]
    async fn list(&self, identity: Identity, cursor: String, limit: i64) -> Result<ProjectPage, Error>;

    /// `project` (its id or its key) as the caller sees it; one the caller cannot read is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/get",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn get(&self, identity: Identity, project: String) -> Result<Project, Error>;

    /// The granted project linked to the Lore repository `repository` (32 lowercase hex digits,
    /// else Invalid before any I/O), as [`User::get`] answers it; NotFound when no granted project
    /// links it or the caller cannot read it.
    #[http(
        verb = "POST",
        path = "/tracker/projects/by-repository",
        auth = "user",
        success = 200
    )]
    #[retry_safe]
    async fn project_by_repository(&self, identity: Identity, repository: String) -> Result<Project, Error>;

    /// One page of the public projects, paged as [`User::list`] pages them for a caller holding
    /// no grant: `actions` and `repository` are empty in every row. A pending project is never listed.
    #[http(verb = "POST", path = "/tracker/public/projects/list", auth = "none", success = 200)]
    #[retry_safe]
    async fn public_projects(&self, cursor: String, limit: i64) -> Result<ProjectPage, Error>;

    /// `project` (its id or its key) as [`User::get`] answers it to a caller holding no grant, `actions` and
    /// `repository` empty; a private or pending project is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/{id}/get",
        auth = "none",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn public_project(&self, project: String) -> Result<Project, Error>;

    /// The granted public project linked to the Lore repository `repository` (32 lowercase hex
    /// digits, else Invalid before any I/O), as [`User::public_project`] answers it (`actions` and
    /// `repository` empty); NotFound when unlinked or private or pending.
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/by-repository",
        auth = "none",
        success = 200
    )]
    #[retry_safe]
    async fn public_project_by_repository(&self, repository: String) -> Result<Project, Error>;

    /// Sets `project`'s visibility; the caller needs [`ADMIN`] there (else Forbidden), and a
    /// project the caller cannot read is NotFound. `shown_public` is the visibility the
    /// caller saw: `public` equal to it is Invalid, and a visibility changed since is
    /// Conflict.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/visibility",
        auth = "user",
        success = 204,
        path_args(project = "id")
    )]
    async fn set_visibility(
        &self,
        identity: Identity,
        project: String,
        public: bool,
        shown_public: bool,
    ) -> Result<(), Error>;

    /// Links `project` to the Lore repository `repository` (32 lowercase hex, its authz
    /// resource), or unlinks it when `repository` is empty; any other value, or such a
    /// `shown_repository`, is Invalid. The caller needs [`ADMIN`] there (else Forbidden), and a
    /// project the caller cannot read is NotFound. A link also needs lorehub's `admin` or `owner`
    /// on the repository, global or on it, for the caller itself (else Forbidden; Unavailable
    /// while authz has no lorehub kind). `shown_repository` is the link the caller saw (empty for
    /// none): `repository` equal to it is Invalid, a link changed since is Conflict, and a
    /// repository another project links is Conflict. Whether the repository is registered is
    /// not checked.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/repository",
        auth = "user",
        success = 204,
        path_args(project = "id")
    )]
    async fn set_repository(
        &self,
        identity: Identity,
        project: String,
        repository: String,
        shown_repository: String,
    ) -> Result<(), Error>;

    /// The users holding a role on `project`, and the roles the caller may give. The caller
    /// needs [`ADMIN`] there (else Forbidden); a project the caller cannot read is NotFound. A
    /// role is given, changed or removed only by a caller holding every project action of it
    /// there, global actions included.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/members/list",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn members(&self, identity: Identity, project: String) -> Result<Members, Error>;

    /// Gives the user whose handle is `handle` the role `role` on `project`, under the rules
    /// of [`User::members`]. A role with an action the caller does not hold there is Forbidden;
    /// an unknown handle, or a role that cannot be given on a project, is Invalid (the message
    /// names the roles that can); a user who already holds a role there is Conflict.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/members",
        auth = "user",
        success = 201,
        path_args(project = "id")
    )]
    async fn add_member(
        &self,
        identity: Identity,
        project: String,
        handle: String,
        role: String,
    ) -> Result<Member, Error>;

    /// Changes the role of `user` (a user id [`User::members`] answered) on `project` from
    /// `shown_role` to `role`, under the rules of [`User::add_member`] for `role`. The caller
    /// also needs every project action of the member's current role (else Forbidden). A member
    /// whose role is no longer `shown_role`, or a user holding no role there, is Conflict asking
    /// for a reload; taking [`ADMIN`] from the project's last user holding it is Conflict.
    /// `role` equal to `shown_role` writes nothing.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/members/change",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    async fn change_member(
        &self,
        identity: Identity,
        project: String,
        user: String,
        role: String,
        shown_role: String,
    ) -> Result<Member, Error>;

    /// Takes the role `shown_role` of `user` on `project` away, under the member rules of
    /// [`User::change_member`]; removing the project's last user holding [`ADMIN`] is Conflict.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/members/remove",
        auth = "user",
        success = 204,
        path_args(project = "id")
    )]
    async fn remove_member(
        &self,
        identity: Identity,
        project: String,
        user: String,
        shown_role: String,
    ) -> Result<(), Error>;

    /// The areas of `project`, archived ones included; a project the caller cannot read is
    /// NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/areas/list",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn areas(&self, identity: Identity, project: String) -> Result<Areas, Error>;

    /// The areas of `project` (its id or its key), archived ones included, for an anonymous
    /// caller; a private, pending or unknown project is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/{id}/areas/list",
        auth = "none",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn public_areas(&self, project: String) -> Result<Areas, Error>;

    /// Adds an area named `name` to `project`; the caller needs [`ADMIN`] there (else
    /// Forbidden), and a project the caller cannot read is NotFound. A `name` empty, over
    /// [`MAX_AREA_NAME_BYTES`] or held by another area of the project is Invalid.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/areas",
        auth = "user",
        success = 201,
        path_args(project = "id")
    )]
    async fn add_area(&self, identity: Identity, project: String, name: String) -> Result<Area, Error>;

    /// Renames `area` of `project` to `name`, under the rules of [`User::add_area`]; an area
    /// the project lacks is NotFound and an archived one Invalid.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/areas/rename",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    async fn rename_area(&self, identity: Identity, project: String, area: String, name: String)
        -> Result<Area, Error>;

    /// Archives `area` of `project`; the caller needs [`ADMIN`] there (else Forbidden). An area
    /// the project lacks is NotFound; an archived one stays archived.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/areas/archive",
        auth = "user",
        success = 204,
        path_args(project = "id")
    )]
    async fn archive_area(&self, identity: Identity, project: String, area: String) -> Result<(), Error>;

    /// Replaces the path patterns of `area` of `project` with `patterns`, kept in their order; an empty list
    /// clears them. The caller needs [`ADMIN`] there (else Forbidden), and a project the caller cannot read is
    /// NotFound. An area the project lacks is NotFound and an archived one Invalid. More than [`MAX_AREA_PATHS`]
    /// patterns, or one empty, over [`MAX_AREA_PATH_BYTES`], absolute, holding a backslash, a `..` segment or a
    /// control character, or repeated, is Invalid before any I/O.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/areas/paths",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    async fn set_area_paths(
        &self,
        identity: Identity,
        project: String,
        area: String,
        patterns: Vec<String>,
    ) -> Result<AreaPaths, Error>;

    /// The milestones of `project` as [`Milestones`], each with its counts over the items on it the caller reads;
    /// a project the caller cannot read is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/milestones/list",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn list_milestones(&self, identity: Identity, project: String) -> Result<Milestones, Error>;

    /// The milestones of `project` (its id or its key) as [`User::list_milestones`] answers them to a caller
    /// holding no grant; a private, pending or unknown project is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/{id}/milestones/list",
        auth = "none",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn public_milestones(&self, project: String) -> Result<Milestones, Error>;

    /// The milestone `milestone` of `project` with its counts, the plans that address its items and its recent
    /// activity, all over what the caller reads; a project the caller cannot read, or a milestone it lacks, is
    /// NotFound. `milestone` is a canonical lowercase uuid, else Invalid before any I/O.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/milestones/get",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn get_milestone(
        &self,
        identity: Identity,
        project: String,
        milestone: String,
    ) -> Result<MilestoneDetail, Error>;

    /// The milestone `milestone` of `project` (its id or its key) as [`User::get_milestone`] answers it to a
    /// caller holding no grant; a private, pending or unknown project, or a milestone it lacks, is NotFound.
    /// `milestone` is as at [`User::get_milestone`].
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/{id}/milestones/get",
        auth = "none",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn public_milestone(&self, project: String, milestone: String) -> Result<MilestoneDetail, Error>;

    /// Adds a milestone to `project`, [`MILESTONE_OPEN`] at version 1, writing one history entry; the caller
    /// needs [`WRITE`] there (else Forbidden), and a project the caller cannot read is NotFound. A `title` empty,
    /// over [`MAX_MILESTONE_TITLE_BYTES`] or held by another milestone of the project (case-insensitively), a
    /// `description` over [`MAX_MILESTONE_DESCRIPTION_BYTES`], a `due_date` neither empty nor a `YYYY-MM-DD`
    /// date, and a project already holding [`MAX_MILESTONES_PER_PROJECT`] milestones are Invalid. `roadmap`, when
    /// given, puts the milestone on that roadmap: a canonical lowercase uuid, else Invalid before any I/O; a roadmap
    /// the project lacks is NotFound and a [`ROADMAP_ARCHIVED`] one Invalid. None, or a missing key on the wire, is
    /// no roadmap. `on_behalf_of` and `model` are as at
    /// [`crate::Items::create_item`].
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/milestones",
        auth = "user",
        success = 201,
        path_args(project = "id")
    )]
    #[allow(clippy::too_many_arguments)]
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
    ) -> Result<Milestone, Error>;

    /// Changes the title, description, due date and roadmap of `milestone` of `project`, under the rules of
    /// [`User::create_milestone`], bumps its version and writes one history entry. An empty field, and a None
    /// `roadmap`, is unchanged; a field named in `clear` (one of [`MILESTONE_CLEARABLE`], no repeats, not also given)
    /// is cleared, `roadmap` to no roadmap. Moving to another roadmap checks it as a create does; keeping the
    /// roadmap it is on checks no state, so the milestones of an archived roadmap stay editable. `milestone` is a
    /// canonical lowercase uuid, else Invalid before any I/O; a milestone the project lacks is NotFound; an
    /// `expected_version` other than its version is Conflict, and a write that changes nothing is Invalid.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/milestones/edit",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[allow(clippy::too_many_arguments)]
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
    ) -> Result<Milestone, Error>;

    /// Closes or reopens `milestone` of `project`: `state` is one of [`MILESTONE_STATES`] (else Invalid) and its
    /// current state is Invalid. Access, `milestone`, `expected_version`, the version and the history are as at
    /// [`User::edit_milestone`]. A closed milestone keeps its items.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/milestones/state",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[allow(clippy::too_many_arguments)]
    async fn set_milestone_state(
        &self,
        identity: Identity,
        project: String,
        milestone: String,
        expected_version: i64,
        state: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Milestone, Error>;

    /// Deletes `milestone` of `project` and, in the same transaction, its [`LINK_MILESTONE`] links: the items
    /// stay, each with a history entry clearing its milestone. Access, `milestone` and `expected_version` are as at
    /// [`User::edit_milestone`].
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/milestones/delete",
        auth = "user",
        success = 204,
        path_args(project = "id")
    )]
    async fn delete_milestone(
        &self,
        identity: Identity,
        project: String,
        milestone: String,
        expected_version: i64,
        on_behalf_of: String,
        model: String,
    ) -> Result<(), Error>;

    /// The roadmaps of `project` as [`Roadmaps`] with the milestones on no roadmap. A roadmap's counts are summed
    /// over its milestones' rows as [`User::list_milestones`] counts them for the caller, never stored; its next
    /// due is the earliest due date among its open milestones, so an overdue one comes first. A project the caller
    /// cannot read is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/roadmaps/list",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn list_roadmaps(&self, identity: Identity, project: String) -> Result<Roadmaps, Error>;

    /// The roadmaps of `project` (its id or its key) as [`User::list_roadmaps`] answers them to a caller holding
    /// no grant; a private, pending or unknown project is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/{id}/roadmaps/list",
        auth = "none",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn public_roadmaps(&self, project: String) -> Result<Roadmaps, Error>;

    /// The roadmap `roadmap` of `project` with its counts, as at [`User::list_roadmaps`], and its milestones; a
    /// project the caller cannot read, or a roadmap it lacks, is NotFound. `roadmap` is a canonical lowercase
    /// uuid, else Invalid before any I/O.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/roadmaps/get",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn get_roadmap(&self, identity: Identity, project: String, roadmap: String) -> Result<RoadmapDetail, Error>;

    /// The roadmap `roadmap` of `project` (its id or its key) as [`User::get_roadmap`] answers it to a caller
    /// holding no grant; a private, pending or unknown project, or a roadmap it lacks, is NotFound. `roadmap` is
    /// as at [`User::get_roadmap`].
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/{id}/roadmaps/get",
        auth = "none",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn public_roadmap(&self, project: String, roadmap: String) -> Result<RoadmapDetail, Error>;

    /// Adds a roadmap to `project`, [`ROADMAP_OPEN`] at version 1; the caller needs [`WRITE`] there (else
    /// Forbidden), and a project the caller cannot read is NotFound. A `name` empty, over
    /// [`MAX_ROADMAP_NAME_BYTES`] or held by another roadmap of the project (case-insensitively), a `description`
    /// over [`MAX_ROADMAP_DESCRIPTION_BYTES`], and a project already holding [`MAX_ROADMAPS_PER_PROJECT`] roadmaps
    /// are Invalid. `on_behalf_of` and `model` are as at [`crate::Items::create_item`].
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/roadmaps",
        auth = "user",
        success = 201,
        path_args(project = "id")
    )]
    async fn create_roadmap(
        &self,
        identity: Identity,
        project: String,
        name: String,
        description: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Roadmap, Error>;

    /// Changes the name and description of `roadmap` of `project`, under the rules of [`User::create_roadmap`],
    /// and bumps its version. An empty field is unchanged; a field named in `clear` (one of [`ROADMAP_CLEARABLE`],
    /// no repeats, not also given) is cleared. `roadmap` is a canonical lowercase uuid, else Invalid before any
    /// I/O; a roadmap the project lacks is NotFound; an `expected_version` other than its version is Conflict, and
    /// a write that changes nothing is Invalid.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/roadmaps/edit",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[allow(clippy::too_many_arguments)]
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
    ) -> Result<Roadmap, Error>;

    /// Archives or reopens `roadmap` of `project`: `state` is one of [`ROADMAP_STATES`] (else Invalid) and its
    /// current state is Invalid. Access, `roadmap`, `expected_version` and the version are as at
    /// [`User::edit_roadmap`]. An archived roadmap keeps its milestones and takes no new ones.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/roadmaps/state",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[allow(clippy::too_many_arguments)]
    async fn set_roadmap_state(
        &self,
        identity: Identity,
        project: String,
        roadmap: String,
        expected_version: i64,
        state: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Roadmap, Error>;

    /// Deletes `roadmap` of `project` and, in the same transaction, moves each of its milestones to no roadmap:
    /// each moved milestone's version is bumped and its history names the roadmap it left, so a holder of its
    /// version sees the change. The items stay as they are. Access, `roadmap` and `expected_version` are as at
    /// [`User::edit_roadmap`].
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/roadmaps/delete",
        auth = "user",
        success = 204,
        path_args(project = "id")
    )]
    async fn delete_roadmap(
        &self,
        identity: Identity,
        project: String,
        roadmap: String,
        expected_version: i64,
        on_behalf_of: String,
        model: String,
    ) -> Result<(), Error>;

    /// The saved views of `project` the caller sees: the shared ones, then the caller's private ones, each by name
    /// ignoring case. An agent's private views are its own, not its parent's. A project the caller cannot read is
    /// NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/views/list",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn list_views(&self, identity: Identity, project: String) -> Result<SavedViews, Error>;

    /// The shared views of `project` (its id or its key) for an anonymous caller, by name ignoring case; a private,
    /// pending or unknown project is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/public/projects/{id}/views/list",
        auth = "none",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn public_views(&self, project: String) -> Result<SavedViews, Error>;

    /// Saves a view of `project` at version 1: with `shared` for the project, which needs [`WRITE`] there (else
    /// Forbidden), else for the caller alone, who needs only to read the project; one the caller cannot read is
    /// NotFound. Invalid before any I/O: a `name` empty, over [`MAX_VIEW_NAME_BYTES`] or holding a control character, a
    /// `query` [`Items::list_items`] refuses without reading the project (a milestone, plan or user it names is not
    /// looked up), and over [`MAX_VIEW_COLUMNS`] `columns` or one outside [`SUMMARY_FIELDS`] (`key` and repeats are
    /// dropped). A name another shared view of the project has, or for a private view another one of the caller's there,
    /// ignoring case, is Invalid, and so is a view over [`MAX_SHARED_VIEWS`] or [`MAX_PRIVATE_VIEWS`].
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/views",
        auth = "user",
        success = 201,
        path_args(project = "id")
    )]
    async fn create_view(
        &self,
        identity: Identity,
        project: String,
        name: String,
        query: String,
        columns: Vec<String>,
        shared: bool,
    ) -> Result<SavedView, Error>;

    /// Replaces the name, query and columns of `view` of `project`, under the rules of [`User::create_view`], and bumps
    /// its version. A shared view needs [`WRITE`] (else Forbidden); a private one is only its owner's, and to anyone else
    /// NotFound, as is a view the project lacks. `view` is a canonical lowercase uuid, else Invalid before any I/O; an
    /// `expected_version` other than its version is Conflict, and a write that changes nothing is Invalid.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/views/edit",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[allow(clippy::too_many_arguments)]
    async fn edit_view(
        &self,
        identity: Identity,
        project: String,
        view: String,
        expected_version: i64,
        name: String,
        query: String,
        columns: Vec<String>,
    ) -> Result<SavedView, Error>;

    /// Deletes `view` of `project`. Access, `view` and `expected_version` are as at [`User::edit_view`].
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/views/delete",
        auth = "user",
        success = 204,
        path_args(project = "id")
    )]
    async fn delete_view(
        &self,
        identity: Identity,
        project: String,
        view: String,
        expected_version: i64,
    ) -> Result<(), Error>;

    /// Turns the caller's private `view` of `project` into a shared one, its creator kept, and bumps its version; there
    /// is no way back. The caller needs [`WRITE`] (else Forbidden). A shared view, a name another shared view of the
    /// project has and a project at [`MAX_SHARED_VIEWS`] are Invalid. `view` and `expected_version` are as at
    /// [`User::edit_view`].
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/views/share",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    async fn share_view(
        &self,
        identity: Identity,
        project: String,
        view: String,
        expected_version: i64,
    ) -> Result<SavedView, Error>;

    /// Sets the scope mode of `project` to `mode` while it is `from_mode` (a project that never set one is
    /// [`DEFAULT_SCOPE_MODE`]); a stale `from_mode` is a Conflict naming the current mode and writes nothing. The
    /// caller needs [`ADMIN`] there (else Forbidden), and a project the caller cannot read is NotFound. A `mode` or
    /// `from_mode` outside [`SCOPE_MODES`], or a `mode` equal to `from_mode`, is Invalid before any I/O.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/scope/mode",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    async fn set_scope_mode(
        &self,
        identity: Identity,
        project: String,
        mode: String,
        from_mode: String,
    ) -> Result<ScopeMode, Error>;

    /// Applies `edit` to the plan `slug` of `project`, stored with its structure, as its next version: the plan
    /// at `expected_version` is rendered with the edit, and the render, the structure and both revision rows are
    /// written in one transaction with the version bump, whatever the plan's status. An edit that changes nothing
    /// answers the stored version and writes nothing. The caller needs [`WRITE`] on the project (else Forbidden), and
    /// a project the caller cannot read is NotFound, as is a document the project lacks. A document stored without
    /// structure (a legacy plan or another type) is Conflict, and so is a stale `expected_version`, naming the
    /// stored one. Invalid: a `slug` outside its grammar, a negative `expected_version`, `on_behalf_of` and `model` as
    /// at [`crate::Items::create_item`], a section title empty, over [`MAX_TITLE_BYTES`] or holding a line break, a
    /// body over [`crate::MAX_DOC_BODY_BYTES`], tags as [`crate::Items::sync_document`] takes them (at least one),
    /// all before any I/O; then a section or step the plan lacks, removing the `Steps` section, more than
    /// [`crate::MAX_DOC_SECTIONS`] sections, a plan that would render over [`crate::MAX_DOC_BODY_BYTES`], and a
    /// section text that changes how the plan reads back (a `## ` or `### ` line outside a code fence, an open fence).
    /// `AddStep` adds a step and its task, `RemoveStep` takes a step out and obsoletes its task, `MoveStep` reorders;
    /// each is Invalid for a step id used before or removed (an id is never reused), an `after` that names the step
    /// itself or a step the plan lacks, a plan that would hold more than [`crate::MAX_DOC_STEPS`] steps, a step that
    /// does not read back from the rendered plan, and a task type, priority or area of the new task that the
    /// vocabulary no longer holds.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/documents/plan-edit",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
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
    ) -> Result<PlanEdited, Error>;

    /// The scope mode of `project` and each live area with its path patterns, for any caller who reads the
    /// project; a project the caller cannot read is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/projects/{id}/scope",
        auth = "user",
        success = 200,
        path_args(project = "id")
    )]
    #[retry_safe]
    async fn step_scope(&self, identity: Identity, project: String) -> Result<StepScope, Error>;

    /// Logs one `tracker step` `command` on the item `key` with its `exit_code` (0 to [`MAX_STEP_EXIT_CODE`]),
    /// the step `state` it reported (at most [`MAX_STEP_STATE_BYTES`]), the `detail` JSON object (at most
    /// [`MAX_STEP_DETAIL_BYTES`] serialized) and its scope `extensions` (at most [`MAX_STEP_EXTENSIONS`], each with
    /// a non-empty `why`), all in one write. The item's state, version and history are unchanged. The caller needs
    /// [`WRITE`] on the item's project (else Forbidden); an item the caller cannot read is NotFound. A `command`
    /// outside [`STEP_COMMANDS`] or any value over its cap is Invalid before any I/O.
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/step-events",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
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
    ) -> Result<StepEvent, Error>;

    /// The step events logged on item `key` by [`Self::record_step_event`], newest first, each with its
    /// extensions in their order. Paged as at [`crate::Items::list_items`]; an item the caller cannot read is NotFound.
    #[http(
        verb = "POST",
        path = "/tracker/items/{key}/step-events/list",
        auth = "user",
        success = 200,
        path_args(key = "key")
    )]
    #[retry_safe]
    async fn step_events(
        &self,
        identity: Identity,
        key: String,
        cursor: String,
        limit: i64,
    ) -> Result<StepEventPage, Error>;

    /// The global vocabulary items take, live and archived values alike; any signed-in caller
    /// reads it, with no project check. An operator edits it in the admin portal.
    #[http(verb = "POST", path = "/tracker/vocabulary", auth = "user", success = 200)]
    #[retry_safe]
    async fn vocabulary(&self, identity: Identity) -> Result<Vocabulary, Error>;

    /// The global vocabulary items and documents take, live and archived values alike, for an
    /// anonymous caller with no project check.
    #[http(verb = "POST", path = "/tracker/public/vocabulary", auth = "none", success = 200)]
    #[retry_safe]
    async fn public_vocabulary(&self) -> Result<Vocabulary, Error>;
}

#[cfg(test)]
mod milestones_tests;
#[cfg(test)]
mod roadmaps_tests;
#[cfg(test)]
mod saved_views_tests;
#[cfg(test)]
mod tests;
