//! `trackerapi` — the tracker module's PURE, transport-free contract under the `tracker`
//! prefix: the authz kind with its actions and default roles, the project key rule and the
//! client-facing [`User`] capability. `#[rpc]` generates its transport-free surface into the
//! child `user_rpc` module; the edge-dependent glue lives in the sibling `trackerrpc`.
//!
//! A project is a resource of [`AUTHZ_KIND`] named by its id. Its row is the only record of
//! its visibility; authz holds permissions only. A project the caller cannot read is
//! [`opsapi::Status::NotFound`], never `Forbidden`: a 403 would confirm the id names a real
//! project.
//!
//! **Scalars here are `i64` and `String` only**: `tools/csharp-client-gen` does not model
//! `u32` or `bool` (`UNMODELLED_SCALARS`), so visibility is a string.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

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

/// Letters in the shortest project key.
pub const MIN_KEY_LEN: usize = 2;
/// Letters in the longest project key.
pub const MAX_KEY_LEN: usize = 10;

/// Bytes of a project name.
pub const MAX_NAME_BYTES: usize = 255;
/// Bytes of a project description.
pub const MAX_DESCRIPTION_BYTES: usize = 4096;

/// [`Project::visibility`] of a project anyone may read.
pub const VISIBILITY_PUBLIC: &str = "public";
/// [`Project::visibility`] of a project only its members may read.
pub const VISIBILITY_PRIVATE: &str = "private";

/// Upper bound on a [`User::list`] `limit`; a larger value is clamped to it.
pub const MAX_PAGE_LIMIT: i64 = 100;
/// The page size [`User::list`] uses when `limit == 0`.
pub const DEFAULT_PAGE_LIMIT: i64 = 50;
/// Bytes of the opaque paging cursor; a longer one is Invalid.
pub const MAX_CURSOR_BYTES: usize = 256;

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

/// A visibility: [`VISIBILITY_PUBLIC`] or [`VISIBILITY_PRIVATE`]. Anything else is Invalid,
/// the message led by `field`.
pub fn check_visibility(field: &str, visibility: &str) -> Result<(), Error> {
    if visibility != VISIBILITY_PUBLIC && visibility != VISIBILITY_PRIVATE {
        return Err(Error::invalid(format!(
            "{field}: {VISIBILITY_PUBLIC} or {VISIBILITY_PRIVATE}"
        )));
    }
    Ok(())
}

/// A project the caller can read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// A uuid, the project's authz resource.
    pub id: String,
    /// See [`check_key`]; unique among projects.
    pub key: String,
    pub name: String,
    pub description: String,
    /// [`VISIBILITY_PUBLIC`] or [`VISIBILITY_PRIVATE`].
    pub visibility: String,
    /// The caller's tracker actions on the project, global and on it, in catalog order.
    pub actions: Vec<String>,
}

/// One page of [`User::list`]. `next` is opaque and EMPTY when the page is the last one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectPage {
    pub projects: Vec<Project>,
    pub next: String,
}

/// The client-facing project capability. Every op is `POST` with its arguments in the body
/// (the `#[http]` grammar has no query-parameter source) and needs a user identity. authz
/// unreachable, or the kind not yet declared, is [`opsapi::Status::Unavailable`]: nothing is
/// allowed without an answer.
#[rpc(prefix = "tracker")]
#[async_trait]
pub trait User: Send + Sync {
    /// Creates a project; the caller needs the global [`CREATE_PROJECT`] (else Forbidden) and
    /// becomes its creator. A `key` failing [`check_key`] or held by another project, a
    /// `name` empty or over [`MAX_NAME_BYTES`], a `description` over
    /// [`MAX_DESCRIPTION_BYTES`] or a `visibility` failing [`check_visibility`] is Invalid.
    /// A create whose creator grant did not land is finished by the same caller's repeat;
    /// another caller's create of that key meanwhile is Unavailable.
    #[http(verb = "POST", path = "/tracker/projects", auth = "user", success = 201)]
    async fn create(
        &self,
        identity: Identity,
        key: String,
        name: String,
        description: String,
        visibility: String,
    ) -> Result<Project, Error>;

    /// Deletes `project` and drops its authz resource; the caller needs [`ADMIN`] there (else
    /// Forbidden) and `confirm_key` must be its key (else Invalid). A project the caller
    /// cannot read is NotFound.
    #[http(verb = "POST", path = "/tracker/projects/{id}/delete", auth = "user", success = 204,
           path_args(project = "id"))]
    async fn delete(&self, identity: Identity, project: String, confirm_key: String) -> Result<(), Error>;

    /// One page of the projects the caller can read, by key. An empty `cursor` starts at the
    /// first page; `limit == 0` means [`DEFAULT_PAGE_LIMIT`] and a `limit` above
    /// [`MAX_PAGE_LIMIT`] is clamped to it. A negative `limit`, or a cursor that is malformed
    /// or over [`MAX_CURSOR_BYTES`], is Invalid.
    #[http(verb = "POST", path = "/tracker/projects/list", auth = "user", success = 200)]
    #[retry_safe]
    async fn list(&self, identity: Identity, cursor: String, limit: i64) -> Result<ProjectPage, Error>;

    /// `project` as the caller sees it; one the caller cannot read is NotFound.
    #[http(verb = "POST", path = "/tracker/projects/{id}/get", auth = "user", success = 200,
           path_args(project = "id"))]
    #[retry_safe]
    async fn get(&self, identity: Identity, project: String) -> Result<Project, Error>;

    /// Sets `project`'s visibility; the caller needs [`ADMIN`] there (else Forbidden), and a
    /// project the caller cannot read is NotFound. `shown_visibility` is the visibility the
    /// caller saw: `visibility` equal to it is Invalid, and a visibility changed since is
    /// Conflict. Either value failing [`check_visibility`] is Invalid.
    #[http(verb = "POST", path = "/tracker/projects/{id}/visibility", auth = "user", success = 204,
           path_args(project = "id"))]
    async fn set_visibility(
        &self,
        identity: Identity,
        project: String,
        visibility: String,
        shown_visibility: String,
    ) -> Result<(), Error>;
}

#[cfg(test)]
mod tests;
