//! What [`crate::Revisions`] answers.

use serde::{Deserialize, Serialize};

/// A live branch as loreserver answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchHead {
    pub name: String,
    /// The signature of the branch's newest revision.
    pub head: String,
}

/// A repository's default branch as loreserver answers it: fixed when the repository was created.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefaultBranch {
    /// The branch's id, 32 lowercase hex characters.
    pub branch: String,
    pub name: String,
}

/// A reached candidate and the revision on `head`'s first-parent line that merged it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedMatch {
    /// The candidate revision signature, 64 lowercase hex characters.
    pub source_head: String,
    /// The merge commit on `head`'s first-parent line, or `source_head` itself when fast-forwarded.
    pub merge_revision: String,
}

/// The answer of [`crate::Revisions::merged_heads`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedHeads {
    /// The candidates the walk reached.
    pub merged: Vec<String>,
    /// Each reached candidate with the revision on `head`'s first-parent line that merged it.
    #[serde(default)]
    pub matches: Vec<MergedMatch>,
    /// The walk spent its revisions or loreserver calls before it reached `stop_at` or the
    /// branch's first revision; `merged` holds what it found until then. Time is not a size
    /// limit: a walk past its deadline is Unavailable.
    pub truncated: bool,
}

/// The answer of [`crate::Revisions::touched_patterns`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TouchedPatterns {
    /// One entry per pattern asked, in the order sent.
    pub patterns: Vec<PatternTouch>,
}

/// What a merge changes that one pattern covers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatternTouch {
    /// How many changes touch the pattern; 0 when none does. A renamed folder is one change however
    /// much it holds, since Lore does not list what is below it.
    pub count: u32,
    /// A path of the first of them, ending in `/` for a renamed or deleted folder or a link that
    /// only could have held a match; `None` exactly when `count` is 0. It names a file of the repository, so
    /// it is not for a log.
    pub example: Option<String>,
}

/// What [`crate::Revisions::archive_branch`] did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveOutcome {
    /// loreserver archived the branch in this call.
    Archived {
        name: String,
        /// The head loreserver named once the branch was archived. Another than the `expected_head`
        /// asked for is a push that landed between lorehub's read and the delete: that push is
        /// archived with the branch. `None` when loreserver named no head, so it may have moved.
        head: Option<String>,
    },
    /// The branch was archived before this call, whatever head was expected; so is the answer to a
    /// repeat of a call whose answer was lost. `head` is the head it was archived at, `None` when
    /// loreserver named none.
    AlreadyArchived { name: String, head: Option<String> },
    /// Nothing was archived.
    Refused(ArchiveRefusal),
}

/// Why [`crate::Revisions::archive_branch`] left the branch as it was.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveRefusal {
    /// loreserver knows no such branch or no such repository, or lorehub does not have the
    /// repository registered; whatever loreserver still answers for that one is left alone.
    UnknownBranch,
    /// It is the repository's default branch.
    DefaultBranch,
    /// The branch has no revision, so it is not at `expected_head`.
    NoHead,
    /// The branch is at `head`, not at `expected_head`.
    HeadMoved { head: String },
    /// loreserver holds a lock on a path of this branch.
    Locked,
    /// The branch is protected.
    Protected,
    /// lorehub's service client may not do it: its lorehub role lacks `write`
    /// (`docs/reference/lorehub.md`).
    NotSetUp,
    /// loreserver refused for a reason lorehub does not know; lorehub logs its words.
    ByServer,
}
