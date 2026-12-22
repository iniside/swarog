//! The answer and the cap of the draft comment ops.

use serde::{Deserialize, Serialize};

/// Most drafts one user keeps on one merge request; a new one past it is [`opsapi::Status::Conflict`].
pub const MAX_DRAFT_COMMENTS: usize = 50;

/// A comment its author wrote on a merge request and has not sent ([`crate::User::save_draft`]). Only its
/// author ever reads it: no other op, count or event tells that it exists. The fields are those of
/// [`crate::ReviewComment`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftComment {
    pub id: String,
    pub body: String,
    pub file: String,
    pub line: i64,
    pub side: String,
    pub revision: String,
    pub thread_root: String,
    /// RFC3339; an edit leaves it.
    pub created_at: String,
}
