//! What [`crate::Merges`] takes and answers.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Bytes of the repository token a merge is made with; accounts mints none longer.
pub const MAX_REPOSITORY_TOKEN_BYTES: usize = 4096;

/// Bytes of a merge revision's message.
pub const MAX_MERGE_MESSAGE_BYTES: usize = 4096;

/// The most paths, clashes or locks one answer lists; their total is beside them.
pub const MAX_MERGE_LISTED: usize = 10_000;

/// Seconds after which [`crate::Merges::build_merge`] gives up with [`BuildRefusal::TooSlow`].
pub const MERGE_BUILD_SECS: u64 = 6;

/// Seconds [`crate::Merges::push_merge`] waits for loreserver's answer once the push was sent.
pub const MERGE_PUSH_ANSWER_SECS: u64 = 60;

/// Seconds after [`PushMerge::start_by`] when a push has landed or never will: Lore sends one again
/// for as long as its answer is waited for, and loreserver ends its handling after 50 more by default.
pub const MERGE_PUSH_SETTLED_SECS: u64 = MERGE_PUSH_ANSWER_SECS + 50;

/// A merge to build. Ids and revisions are lowercase hex as in [`crate::Revisions`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildMerge {
    pub repository: String,
    /// The user id of the person who merges, recorded as author and committer.
    pub person: String,
    /// The person's repository token.
    pub token: String,
    pub source_branch: String,
    /// The head the source branch must still have.
    pub source_head: String,
    pub target_branch: String,
    /// The whole message of the merge revision, not empty.
    pub message: String,
    /// Builds a squash: the same tree with the target head as its only parent.
    #[serde(default)]
    pub squash: bool,
}

/// A built merge or squash to push.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushMerge {
    pub repository: String,
    /// The user id of the person who merges, whose own locks are not in the way.
    pub person: String,
    /// The person's repository token.
    pub token: String,
    pub source_branch: String,
    pub target_branch: String,
    /// [`BuiltMerge::revision`].
    pub revision: String,
    /// [`BuiltMerge::target_head`].
    pub target_head: String,
    /// The source head a squash was built from, which its revision does not name; none for a merge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub squash_of: Option<String>,
    /// Milliseconds of Unix time after which no push is started; one over 30 seconds ahead counts as
    /// 30 seconds.
    pub start_by: u64,
}

/// An update to build: what `from_branch` has now, merged into `branch`. Ids and revisions as in [`BuildMerge`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildUpdate {
    pub repository: String,
    /// The user id of the person who updates, recorded as author and committer.
    pub person: String,
    /// The person's repository token.
    pub token: String,
    /// The branch brought up to date.
    pub branch: String,
    /// The head `branch` must still have, the first parent of the update.
    pub head: String,
    pub from_branch: String,
    /// The whole message of the revision, not empty.
    pub message: String,
}

/// A built update to push.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushUpdate {
    pub repository: String,
    /// The user id of the person who updates, whose own locks are not in the way.
    pub person: String,
    /// The person's repository token.
    pub token: String,
    pub branch: String,
    /// [`BuildUpdate::head`] of the build.
    pub head: String,
    /// [`BuiltMerge::revision`].
    pub revision: String,
    /// As [`PushMerge::start_by`].
    pub start_by: u64,
}

impl fmt::Debug for BuildUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BuildUpdate")
            .field("repository", &self.repository)
            .field("person", &self.person)
            .field("token", &"<redacted>")
            .field("branch", &self.branch)
            .field("head", &self.head)
            .field("from_branch", &self.from_branch)
            .field("message", &self.message)
            .finish()
    }
}

impl fmt::Debug for PushUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushUpdate")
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

impl fmt::Debug for BuildMerge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BuildMerge")
            .field("repository", &self.repository)
            .field("person", &self.person)
            .field("token", &"<redacted>")
            .field("source_branch", &self.source_branch)
            .field("source_head", &self.source_head)
            .field("target_branch", &self.target_branch)
            .field("message", &self.message)
            .field("squash", &self.squash)
            .finish()
    }
}

impl fmt::Debug for PushMerge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushMerge")
            .field("repository", &self.repository)
            .field("person", &self.person)
            .field("token", &"<redacted>")
            .field("source_branch", &self.source_branch)
            .field("target_branch", &self.target_branch)
            .field("revision", &self.revision)
            .field("target_head", &self.target_head)
            .field("squash_of", &self.squash_of)
            .field("start_by", &self.start_by)
            .finish()
    }
}

/// What [`crate::Merges::build_merge`] or [`crate::Merges::build_update`] did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildOutcome {
    Built(BuiltMerge),
    /// No branch was touched and there is nothing to push.
    Refused(BuildRefusal),
}

/// A merge or squash revision loreserver holds and no branch does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltMerge {
    /// Its signature.
    pub revision: String,
    /// Its number, one above the higher of its parents.
    pub number: u64,
    /// The head it was built on, its first parent: the target branch's, for an update [`BuildUpdate::head`].
    pub target_head: String,
    /// [`BuildMerge::squash`] as built; false from a lorehub that builds no squash, which made a merge.
    #[serde(default)]
    pub squash: bool,
    /// The paths it changes on the target, sorted, at most [`MAX_MERGE_LISTED`]; of a moved file or
    /// folder both the old and the new. They name files of the repository, so they are not for a log.
    pub paths: Vec<String>,
    /// How many paths it changes, those left out of `paths` too.
    pub paths_total: u64,
}

/// Why a build made nothing. For an update the target is the branch it takes from and the source the branch
/// brought up to date, as in the merge request both belong to. Only [`BuildRefusal::Clashes`],
/// [`BuildRefusal::NothingToMerge`] and [`BuildRefusal::SourceMoved`] say something about the branches
/// themselves; after any other the same call may succeed later.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildRefusal {
    /// What the author has to settle in a working copy, sorted by path, at most [`MAX_MERGE_LISTED`]
    /// of the `total`.
    Clashes { clashes: Vec<MergeClash>, total: u64 },
    /// The target already holds everything of the source; for an update, the source everything of the target.
    NothingToMerge,
    /// The source branch is at `head`, not at the head asked for.
    SourceMoved { head: String },
    /// loreserver showed no revision the branches share. Not final: a read that failed and a branch
    /// deleted meanwhile look the same.
    NoCommonHistory,
    /// The person's merge is being built already, or as many as lorehub builds at once are.
    Busy,
    /// It took longer than [`MERGE_BUILD_SECS`].
    TooSlow,
    /// loreserver does not know the repository, a live branch of that id with a revision, or a revision.
    NotFound,
    /// The token is expired, revoked, for another audience, or not this person's.
    TokenRefused,
    /// loreserver refused the token: it is for another repository or lacks the right.
    NotAllowed,
    /// lorehub cannot make merges as it is configured; `reason` names the setting.
    NotSetUp { reason: String },
    /// loreserver or accounts could not be reached or failed; lorehub logs how.
    Unreachable,
}

/// A path a build could not settle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeClash {
    pub path: String,
    pub kind: ClashKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClashKind {
    /// Both branches changed the same lines, or one changed what the other deleted, moved or replaced.
    Conflict,
    /// Both branches changed a file that is no text, or one too large or too different to merge as text.
    Binary,
    /// The source changes a link to another repository, or both branches meet at one.
    Link,
}

/// What became of a push.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushOutcome {
    /// The target branch holds exactly the revision asked for, also when an earlier push put it there.
    Landed { number: u64 },
    /// The merge landed, but loreserver holds it as another revision than the one asked for.
    LandedAs { revision: String, number: u64 },
    /// Nothing was sent: this push cannot land.
    NotSent(PushRefusal),
    /// loreserver refused by name after the push was sent. That may be its answer to a push Lore sent
    /// again, so the first may have landed: the branch's history tells. Unless the refusal is
    /// [`PushRefusal::TargetMoved`], it may also still land, until [`MERGE_PUSH_SETTLED_SECS`] after
    /// `start_by`.
    Refused(PushRefusal),
    /// No clear answer: the push may have landed, or may land until [`MERGE_PUSH_SETTLED_SECS`] after
    /// `start_by`.
    Unanswered,
}

/// Why a push was not sent, or loreserver refused it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushRefusal {
    /// The head of the branch pushed to is no longer the one the revision was built on.
    TargetMoved,
    /// Paths the revision changes that somebody else has locked, at most [`MAX_MERGE_LISTED`] of the `total`:
    /// for a merge on the target or the source branch, for an update on the branch pushed to alone.
    Locked { locks: Vec<MergeLock>, total: u64 },
    /// `start_by` passed first.
    TooLate,
    /// The revision is no merge, or with `squash_of` no squash, onto `target_head`, or not numbered as loreserver
    /// would.
    NotTheMerge,
    /// loreserver does not know the repository, the branch or the revision.
    NotFound,
    /// The token is expired, revoked, for another audience, or not this person's.
    TokenRefused,
    /// loreserver refused the token: it is for another repository or lacks the right to push there.
    NotAllowed,
    /// lorehub cannot make merges as it is configured; `reason` names the setting.
    NotSetUp { reason: String },
    /// loreserver or accounts could not be reached or failed; lorehub logs how.
    Unreachable,
}

/// A lock in the way of a merge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeLock {
    /// As its holder spelled it.
    pub path: String,
    /// The user id Lore names as the holder.
    pub owner_id: String,
    /// The id of the branch it is on.
    pub branch: String,
}

#[cfg(test)]
#[path = "merges_tests.rs"]
mod tests;
