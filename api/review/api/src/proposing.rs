//! What [`crate::User::propose_change`] takes and answers.

use serde::{Deserialize, Serialize};

use crate::RefusedPath;

/// Byte cap on [`ProposedChange::name`]; an empty one is Invalid.
pub const MAX_CHANGE_BRANCH_NAME_BYTES: usize = 1000;

/// Byte cap on [`ProposedChange::message`] once its line ends are LF; a blank one is Invalid.
pub const MAX_CHANGE_MESSAGE_BYTES: usize = 4000;

/// Most [`ProposedChange::files`]; none is Invalid too.
pub const MAX_CHANGED_FILES: usize = 100;

/// Byte cap on [`ChangedFile::path`]; an empty one is Invalid.
pub const MAX_CHANGED_PATH_BYTES: usize = 4096;

/// Bytes of all contents of one change together, before their base64; more is refused as `too_large`.
pub const MAX_CHANGED_BYTES: usize = 700 * 1024;

/// [`ChangeAnswer::state`]: the merge request is open, by this call or an earlier one.
pub const CHANGE_OPENED: &str = "opened";
/// [`ChangeAnswer::state`]: not finished. The same change sent again tells what became of it, or goes on.
pub const CHANGE_RUNNING: &str = "running";
/// [`ChangeAnswer::state`]: no merge request, for [`ChangeAnswer::refusal`].
pub const CHANGE_REFUSED: &str = "refused";

/// [`ChangeRefusal::reason`]: another change, or somebody else's, was sent under this branch id.
pub const REFUSED_OTHER_CHANGE: &str = "other_change";
/// [`ChangeRefusal::reason`]: another branch has the name.
pub const REFUSED_NAME_TAKEN: &str = "name_taken";
/// [`ChangeRefusal::reason`]: files cannot be changed as asked; `files` names them.
pub const REFUSED_FILES: &str = "files";

/// A change of files for a new branch, and the merge request from it.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedChange {
    pub repository: String,
    /// The id of the new branch, a random one the caller keeps for its repeats.
    pub branch: String,
    /// The name of the new branch.
    pub name: String,
    /// The branch it starts from.
    pub parent: String,
    /// The revision it starts at: the parent's head, or one the parent had as its head before.
    pub start: String,
    /// The branch the merge request is into.
    pub target_branch: String,
    /// As in [`crate::User::create`].
    pub title: String,
    /// As in [`crate::User::create`].
    pub description: String,
    /// The message of the revision, to which the server adds a last paragraph of its own.
    pub message: String,
    pub files: Vec<ChangedFile>,
}

/// What a change does to one file.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    /// From the root of the repository, with `/` between the names.
    pub path: String,
    pub action: ChangeAction,
    /// The whole new content in standard base64 with padding; none for a deleted file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeAction {
    /// A new file, with the folders of its path that are missing.
    Add,
    /// New content for a file that is there.
    Replace,
    Delete,
}

/// The answer of [`crate::User::propose_change`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeAnswer {
    /// One of the `CHANGE_*` constants [`CHANGE_OPENED`], [`CHANGE_RUNNING`] and [`CHANGE_REFUSED`].
    pub state: String,
    /// Only when opened.
    #[serde(default)]
    pub merge_request_id: String,
    /// [`crate::MergeRequest::number`], only when opened.
    #[serde(default)]
    pub number: i64,
    /// Only when refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<ChangeRefusal>,
}

/// Why a change has no merge request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRefusal {
    /// A closed vocabulary for programs, the `REFUSED_*` constants among it.
    pub reason: String,
    /// What happened and what to do, for people.
    pub text: String,
    /// The branch id is used up: a corrected change needs a new one. Otherwise the same change may be sent again.
    pub lasting: bool,
    /// Only for [`REFUSED_FILES`], and only in the answer that found it.
    #[serde(default)]
    pub files: Vec<RefusedFile>,
    /// Only for [`crate::REFUSED_LOCKED`], up to [`crate::MAX_REFUSED_PATHS`] of `locks_total`.
    #[serde(default)]
    pub locks: Vec<RefusedPath>,
    #[serde(default)]
    pub locks_total: i64,
}

/// A file that cannot be changed as asked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedFile {
    /// As the change named it.
    pub path: String,
    /// `name`, `windows`, `link`, `missing`, `exists`, `other_case`, `folder`, `inside_file`, `repeated` or `content`.
    pub reason: String,
    /// What is in the way, empty when nothing is.
    #[serde(default)]
    pub at: String,
}
