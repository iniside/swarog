//! Saved views of a project's item list: the types and caps their ops on [`crate::User`] answer and check. A view is
//! a list query and the columns to show, private to one user or shared with the project.

use serde::{Deserialize, Serialize};

/// Bytes of a view name.
pub const MAX_VIEW_NAME_BYTES: usize = 64;
/// Columns a view names.
pub const MAX_VIEW_COLUMNS: usize = 16;
/// Private views one user holds in one project.
pub const MAX_PRIVATE_VIEWS: usize = 50;
/// Shared views a project holds.
pub const MAX_SHARED_VIEWS: usize = 50;

/// A saved view of a project's item list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedView {
    /// A uuid.
    pub id: String,
    /// The project's id.
    pub project: String,
    /// Unique ignoring case among the project's shared views, or among its owner's private ones there.
    pub name: String,
    /// A query of [`crate::Items::list_items`], its `sort:` included; empty lists every item. A milestone, plan or user
    /// it names may be gone by now, and the list then refuses it.
    pub query: String,
    /// Names of [`crate::SUMMARY_FIELDS`] to show beside the key; empty is none.
    pub columns: Vec<String>,
    /// Shared with the project; else private to its owner, the only user it is answered to.
    pub shared: bool,
    /// The caller created it: always so for a private view, never for an anonymous caller.
    pub mine: bool,
    /// The creator's handle, or `a deleted user`.
    pub created_by: String,
    /// Counts the view's changes, 1 for a new one.
    pub version: i64,
    /// RFC 3339, UTC.
    pub created_at: String,
    /// RFC 3339, UTC.
    pub updated_at: String,
}

/// The answer of [`crate::User::list_views`]: shared views first, each group by name ignoring case.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedViews {
    pub views: Vec<SavedView>,
}
