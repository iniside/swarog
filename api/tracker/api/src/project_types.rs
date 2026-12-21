//! What the project, member, area and vocabulary ops of [`crate::User`] answer.

use serde::{Deserialize, Serialize};

/// A project the caller can read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// A uuid, the project's authz resource.
    pub id: String,
    /// See [`crate::check_key`]; unique among projects.
    pub key: String,
    pub name: String,
    pub description: String,
    /// Anyone may read a public project; only its members may read a private one.
    pub public: bool,
    /// The caller's tracker actions on the project, global and on it, in catalog order.
    pub actions: Vec<String>,
    /// The Lore repository the project is linked to (its 32 lowercase hex id), EMPTY when
    /// unlinked; at most one project links a repository ([`crate::User::set_repository`]). The public
    /// reads ([`crate::User::public_project`], [`crate::User::public_projects`],
    /// [`crate::User::public_project_by_repository`]) always answer it EMPTY.
    pub repository: String,
}

/// One page of [`crate::User::list`]. `next` is the last project key of the page, EMPTY when the page is the last one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectPage {
    pub projects: Vec<Project>,
    pub next: String,
}

/// A user holding a role on a project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// The user's id, which names the member in a later member write.
    pub user: String,
    /// The user's `Name#1234` handle.
    pub handle: String,
    pub role: String,
}

/// The answer of [`crate::User::members`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Members {
    /// Ordered by handle.
    pub members: Vec<Member>,
    /// The roles the caller may give a member (those whose every project action the caller
    /// holds there), the [`crate::DEFAULT_ROLES`] first in their order, then the others by name.
    pub grantable: Vec<String>,
}

/// An area of a project, a label its items take.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Area {
    /// A uuid.
    pub id: String,
    /// Unique among the project's areas, archived ones included.
    pub name: String,
    /// An archived area stays listed and takes no new use.
    pub archived: bool,
}

/// The answer of [`crate::User::areas`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Areas {
    /// Ordered by name.
    pub areas: Vec<Area>,
}

/// A value of one vocabulary: a type, a flag or a priority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabularyValue {
    /// Unique in its vocabulary, archived values included.
    pub name: String,
    pub description: String,
    /// Orders the values; for priorities it is also the order of the `ready` queue.
    pub position: i16,
    /// An archived value is refused on a write and stays on the items that hold it.
    pub archived: bool,
}

/// The answer of [`crate::User::vocabulary`]: every type, flag, priority and document type, archived ones
/// included, each list ordered by position, then name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vocabulary {
    pub types: Vec<VocabularyValue>,
    pub flags: Vec<VocabularyValue>,
    pub priorities: Vec<VocabularyValue>,
    #[serde(default)]
    pub doc_types: Vec<VocabularyValue>,
}
