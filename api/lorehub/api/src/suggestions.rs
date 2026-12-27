//! What [`crate::Changes::build_suggestion`] takes and answers.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{BuiltChange, RefusedFile};

/// One line of a file to replace, as a review comment suggests. Ids and revisions as in [`crate::BuildChange`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildSuggestion {
    pub repository: String,
    /// The user id of the person who applies it, recorded as author and committer.
    pub person: String,
    /// The person's repository token.
    pub token: String,
    pub branch: String,
    /// The head `branch` must still have.
    pub head: String,
    /// The path of a file, as [`crate::FileChange::path`].
    pub path: String,
    /// The revision in which the line has the number `line`, on the first-parent line of `branch`.
    pub seen: String,
    /// Counted from 1.
    pub line: u32,
    /// The new lines without line ends; none deletes the line.
    pub lines: Vec<String>,
    /// The whole message of the revision. **Its last line names the suggestion**: a revision of the branch above
    /// `seen` whose message has the same last line is this suggestion, applied already.
    pub message: String,
}

impl fmt::Debug for BuildSuggestion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BuildSuggestion")
            .field("repository", &self.repository)
            .field("person", &self.person)
            .field("token", &"<redacted>")
            .field("branch", &self.branch)
            .field("head", &self.head)
            .field("path", &self.path)
            .field("seen", &self.seen)
            .field("line", &self.line)
            .field("lines", &self.lines.len())
            .field("message", &self.message)
            .finish()
    }
}

/// What [`crate::Changes::build_suggestion`] did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuggestionOutcome {
    /// Built, to push with [`crate::Changes::push_change`].
    Built(BuiltChange),
    /// The branch, now at `head`, holds the suggestion as `revision`, also when `head` is not the one asked for.
    Already { revision: String, head: String },
    /// No branch was touched and there is nothing to push.
    Refused(SuggestionRefusal),
}

/// Why nothing was built.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuggestionRefusal {
    /// The branch is at `head`, not at the head asked for, and does not hold the suggestion.
    HeadMoved { head: String },
    /// The line was changed or deleted since `seen`, or the texts are too far apart to tell.
    LineChanged,
    /// The file has no such line in `seen`.
    NoLine,
    /// The file is not UTF-8 text.
    NotText,
    /// The file is over `limit` bytes, before or after the change.
    TooLarge { limit: u64 },
    /// The path names no file that can be changed.
    File(RefusedFile),
    /// The new lines are the old one.
    NothingChanged,
    /// Whether the suggestion was applied already could not be told: the branch's history down to `seen` is too long,
    /// could not be read or does not hold `seen`.
    HistoryUnread,
    /// The person is an agent.
    Agent,
    /// A revision of the person is being built already, or as many as lorehub builds at once are.
    Busy,
    /// It took longer than [`crate::MERGE_BUILD_SECS`].
    TooSlow,
    /// loreserver does not know the repository or a live branch of that id with a revision.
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

#[cfg(test)]
#[path = "suggestions_tests.rs"]
mod tests;
