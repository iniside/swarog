//! What [`crate::Changes`] and [`crate::User::commit_change`] take and answer.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Bytes of all contents one change carries in itself ([`FileChange::content`]) together, before their base64.
pub const MAX_CHANGE_BYTES: usize = 700 * 1024;

/// The most files one change names.
pub const MAX_CHANGE_FILES: usize = 100;

/// The most files with [`FileChange::stored`] content one change names.
pub const MAX_STORED_FILES: usize = 20;

/// Bytes of one stored content.
pub const MAX_STORED_FILE_BYTES: u64 = 100 << 20;

/// Bytes of the stored contents of one change together.
pub const MAX_STORED_BYTES: u64 = 500 << 20;

/// Bytes of the path of a changed file.
pub const MAX_CHANGE_PATH_BYTES: usize = 4096;

/// Bytes of the message a person gives [`crate::User::commit_change`], once its line ends are LF. lorehub's own last
/// paragraph fits beside it into [`crate::MAX_MERGE_MESSAGE_BYTES`].
pub const MAX_COMMIT_MESSAGE_BYTES: usize = 4000;

/// Seconds after which [`crate::Changes::create_branch`] gives up before it asked for the branch, and as many again
/// it waits for the answer.
pub const BRANCH_CREATE_SECS: u64 = 8;

/// Seconds after which [`crate::Changes::build_change`] gives up with [`ChangeRefusal::TooSlow`] on a change without
/// stored content.
pub const CHANGE_BUILD_SECS: u64 = 8;

/// Seconds the check of the stored contents of a change may take, with [`ChangeRefusal::TooSlow`] after them.
pub const STORED_CHECK_SECS: u64 = 5;

/// As [`CHANGE_BUILD_SECS`] for a change with stored content, the check of it included.
pub const STORED_CHANGE_BUILD_SECS: u64 = 10;

/// Seconds [`crate::Changes::push_change`] waits for loreserver's answer once the push was sent.
pub const CHANGE_PUSH_ANSWER_SECS: u64 = 8;

/// Seconds after [`PushChange::start_by`] when a push of a change has landed or never will, as
/// [`crate::MERGE_PUSH_SETTLED_SECS`] for a merge.
pub const CHANGE_PUSH_SETTLED_SECS: u64 = CHANGE_PUSH_ANSWER_SECS + 50;

/// A branch to create. Ids and revisions are lowercase hex as in [`crate::Revisions`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateBranch {
    pub repository: String,
    /// The user id of the person who creates it, recorded as its creator.
    pub person: String,
    /// The person's repository token.
    pub token: String,
    /// The id of the new branch, chosen by the caller, who repeats the call with the same one.
    pub branch: String,
    pub name: String,
    /// The branch it starts from.
    pub parent: String,
    /// The revision it starts at: the parent's head, or one the parent had as its head before.
    pub start: String,
}

/// A change to build. Ids and revisions as in [`CreateBranch`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildChange {
    pub repository: String,
    /// The user id of the person who changes the files, recorded as author and committer.
    pub person: String,
    /// The person's repository token.
    pub token: String,
    pub branch: String,
    /// The head `branch` must still have. For a branch that is not there yet, the revision it will start at.
    pub head: String,
    /// The branch a new `branch` will start from, as [`CreateBranch::parent`]. Without it `branch` must be there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The whole message of the revision, not empty.
    pub message: String,
    /// At least one and at most [`MAX_CHANGE_FILES`], the contents they carry together at most [`MAX_CHANGE_BYTES`]; of
    /// stored contents at most [`MAX_STORED_FILES`], [`MAX_STORED_FILE_BYTES`] each and [`MAX_STORED_BYTES`] together.
    pub files: Vec<FileChange>,
}

/// A built change to push.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushChange {
    pub repository: String,
    /// The user id of the person who changes the files, whose own locks are not in the way.
    pub person: String,
    /// The person's repository token.
    pub token: String,
    pub branch: String,
    /// [`BuildChange::head`] of the build.
    pub head: String,
    /// [`BuiltChange::revision`].
    pub revision: String,
    /// As [`crate::PushMerge::start_by`].
    pub start_by: u64,
}

/// What a change does to one file.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    /// From the root of the repository, with `/` between the names, each spelled as it is there.
    pub path: String,
    pub action: FileAction,
    /// The whole new content in standard base64 with padding, which grows any bytes by a third and no more. A file to
    /// add or replace has either this or `stored`, one to delete neither.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Content loreserver holds already.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<StoredContent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileAction {
    /// A new file, with the folders of its path that are missing.
    Add,
    /// New content for a file, which keeps its id and mode.
    Replace,
    /// The file goes; its folder stays.
    Delete,
}

/// The address of content the person stored in this repository on loreserver before, cut as `docs/reference/lorehub.md`
/// says (**Uploading content**). lorehub asks loreserver, with the person's token and for this repository alone, whether
/// it is there whole and of this size, and builds nothing otherwise.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredContent {
    /// 64 lowercase hex characters.
    pub hash: String,
    /// The id of the file it was stored for, 32 lowercase hex characters: the replaced file's own, or for a new file a
    /// random one, not zero and once in the change. **Not checked:** whether another file of the branch has it. Lore keeps
    /// no index of ids; two files with one id make Lore take one for the other moved. Whoever holds `write` can do the
    /// same with the Lore CLI.
    pub file: String,
    /// Bytes of the whole content; with 0 the hash is all zeros and nothing is stored.
    pub size: u64,
}

impl fmt::Debug for CreateBranch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateBranch")
            .field("repository", &self.repository)
            .field("person", &self.person)
            .field("token", &"<redacted>")
            .field("branch", &self.branch)
            .field("name", &self.name)
            .field("parent", &self.parent)
            .field("start", &self.start)
            .finish()
    }
}

impl fmt::Debug for BuildChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BuildChange")
            .field("repository", &self.repository)
            .field("person", &self.person)
            .field("token", &"<redacted>")
            .field("branch", &self.branch)
            .field("head", &self.head)
            .field("parent", &self.parent)
            .field("message", &self.message)
            .field("files", &self.files)
            .finish()
    }
}

impl fmt::Debug for PushChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushChange")
            .field("repository", &self.repository)
            .field("person", &self.person)
            .field("token", &"<redacted>")
            .field("branch", &self.branch)
            .field("head", &self.head)
            .field("revision", &self.revision)
            .field("start_by", &self.start_by)
            .finish()
    }
}

/// The content is shown by its length alone.
impl fmt::Debug for FileChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileChange")
            .field("path", &self.path)
            .field("action", &self.action)
            .field("content_chars", &self.content.as_ref().map(String::len))
            .field("stored", &self.stored)
            .finish()
    }
}

/// What became of [`crate::Changes::create_branch`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreateOutcome {
    /// The branch is there, by this call or an earlier one, at `head`: the start, unless something was pushed since.
    Created { head: String },
    /// This call made no branch. [`CreateRefusal::is_lasting`] tells whether repeating it is of use.
    Refused(CreateRefusal),
    /// No clear answer: the branch may be there or may still come. The same call again tells.
    Unanswered,
}

/// Why no branch was created.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreateRefusal {
    /// Lore takes no branch of this name: it reads as a branch id. Or the id is zero.
    Name,
    /// A live branch with another id has the name.
    NameTaken,
    /// The id is of a branch with another name, start or creator, or of a deleted one.
    IdTaken,
    /// The parent never had `start` as its head.
    StartNotOnParent,
    /// No branch can start there: the parent has no revision or is a personal branch.
    Start,
    /// Whether the parent had `start` as its head could not be read, or not as far back as needed.
    StartUnread,
    /// The person is an agent.
    Agent,
    /// Asking took longer than [`BRANCH_CREATE_SECS`].
    TooSlow,
    /// loreserver does not know the repository or a live parent branch of that id.
    NotFound,
    /// The token is expired, revoked, for another audience, or not this person's.
    TokenRefused,
    /// loreserver refused the token: it is for another repository or lacks the right to create a branch.
    NotAllowed,
    /// lorehub cannot change repositories as it is configured; `reason` names the setting.
    NotSetUp { reason: String },
    /// loreserver or accounts could not be reached or failed; lorehub logs how.
    Unreachable,
}

impl CreateRefusal {
    /// Whether the same branch asked for with a fresh token is refused again, until somebody changes the repository or
    /// what the person may do there.
    pub fn is_lasting(&self) -> bool {
        match self {
            CreateRefusal::Name
            | CreateRefusal::NameTaken
            | CreateRefusal::IdTaken
            | CreateRefusal::StartNotOnParent
            | CreateRefusal::Start
            | CreateRefusal::Agent
            | CreateRefusal::NotFound
            | CreateRefusal::NotAllowed => true,
            CreateRefusal::StartUnread
            | CreateRefusal::TooSlow
            | CreateRefusal::TokenRefused
            | CreateRefusal::NotSetUp { .. }
            | CreateRefusal::Unreachable => false,
        }
    }
}

/// What [`crate::Changes::build_change`] did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeOutcome {
    Built(BuiltChange),
    /// No branch was touched and there is nothing to push.
    Refused(ChangeRefusal),
}

/// A revision loreserver holds and no branch does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltChange {
    /// Its signature.
    pub revision: String,
    pub number: u64,
    /// The paths it changes, sorted, new folders among them. They name files of the repository, so they are not for a
    /// log.
    pub paths: Vec<String>,
}

/// Why a build made nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeRefusal {
    /// The branch is at `head`, not at the head asked for.
    HeadMoved { head: String },
    /// These files cannot be changed as asked, in the order of the change.
    Files { files: Vec<RefusedFile> },
    /// Every file already is as the change would make it.
    NothingChanged,
    /// The contents the change carries are together over `limit` bytes.
    TooLarge { limit: u64 },
    /// The person is an agent.
    Agent,
    /// A revision of the person is being built already, or as many as lorehub builds at once are.
    Busy,
    /// It took longer than [`CHANGE_BUILD_SECS`], with stored content [`STORED_CHANGE_BUILD_SECS`] or its check
    /// [`STORED_CHECK_SECS`].
    TooSlow,
    /// `branch` is not there and its parent never had `head` as its head.
    StartNotOnParent,
    /// Whether the parent had it could not be read, or not as far back as needed.
    StartUnread,
    /// loreserver does not know the repository, a live branch of that id with a revision, the parent, or a revision.
    NotFound,
    /// The token is expired, revoked, for another audience, or not this person's.
    TokenRefused,
    /// loreserver refused the token: it is for another repository or lacks the right.
    NotAllowed,
    /// lorehub cannot change repositories as it is configured; `reason` names the setting.
    NotSetUp { reason: String },
    /// loreserver or accounts could not be reached or failed; lorehub logs how.
    Unreachable,
}

/// A file that cannot be changed as asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedFile {
    /// As the change named it.
    pub path: String,
    pub reason: FileRefusal,
    /// What is in the way, only for [`FileRefusal::Windows`], [`FileRefusal::OtherCase`] and
    /// [`FileRefusal::InsideFile`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileRefusal {
    /// A name of the path is empty, reserved or one Lore does not take.
    Name,
    /// Windows cannot hold a file of the name `at`.
    Windows,
    /// The path is a link to another repository or lies under one.
    Link,
    /// There is no such file.
    Missing,
    /// The file to add is there already.
    Exists,
    /// `at` is there, whose spelling differs only in case.
    OtherCase,
    /// The path is a folder.
    Folder,
    /// `at` is a file, so nothing can be inside it.
    InsideFile,
    /// The change names the path more than once.
    Repeated,
    /// The stored content belongs to another file than the one it replaces, or its hash and size contradict each other.
    Content,
    /// The id of a new file's stored content is zero, or another file of the change has it.
    FileId,
    /// This repository holds no such content for this file, whatever another one holds.
    NotStored,
    /// Parts of the stored content are not there, or not of the length its list says.
    Incomplete,
    /// The stored content has another size than the change says.
    OtherSize,
    /// The stored content is not cut as the Lore CLI cuts a file.
    Cut,
    /// The stored content is over [`MAX_STORED_FILE_BYTES`].
    TooLarge,
    /// The stored contents are over [`MAX_STORED_FILES`] or [`MAX_STORED_BYTES`] with this one and those before it.
    TooMuch,
}

/// What became of [`crate::User::commit_change`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitAnswer {
    pub state: CommitState,
    /// The revision that holds the change, only when committed.
    #[serde(default)]
    pub revision: String,
    /// The branch's head as last seen: when committed, when the head moved and when the outcome is unknown. Empty
    /// otherwise, and when it could not be read.
    #[serde(default)]
    pub head: String,
    /// Only when refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<CommitRefusal>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitState {
    Committed,
    /// This change is not in the branch, for [`CommitAnswer::refusal`].
    Refused,
    /// The change was sent and no clear answer came: it may have landed or still land. Sent again it cannot land twice.
    Unknown,
}

/// Why a change was not committed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitRefusal {
    pub reason: CommitReason,
    /// Only for [`CommitReason::Files`].
    #[serde(default)]
    pub files: Vec<RefusedFile>,
    /// Only for [`CommitReason::Locked`], at most [`crate::MAX_MERGE_LISTED`] of `locks_total`.
    #[serde(default)]
    pub locks: Vec<LockInWay>,
    #[serde(default)]
    pub locks_total: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitReason {
    /// The branch is at another head than the one asked for.
    HeadMoved,
    /// Files cannot be changed as asked.
    Files,
    NothingChanged,
    /// The contents the change carries are together over [`MAX_CHANGE_BYTES`].
    TooLarge,
    /// Somebody else holds locks on changed files.
    Locked,
    /// The branch is protected, or the person or their token lacks the right.
    NotAllowed,
    /// The token is expired, revoked, for another audience, or not the caller's.
    TokenRefused,
    /// loreserver does not know the repository or the branch.
    NotFound,
    /// Another revision of the caller is being built, or too many at once.
    Busy,
    TooSlow,
    NotSetUp,
    /// loreserver or accounts could not be reached.
    Unreachable,
}

/// A lock of somebody else on a changed file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockInWay {
    /// As its holder spelled it.
    pub path: String,
    /// The user id Lore names as the holder.
    pub owner_id: String,
    /// The holder's handle; empty when accounts does not know the holder or did not answer.
    pub owner_handle: String,
}

#[cfg(test)]
#[path = "changes_tests.rs"]
mod tests;
