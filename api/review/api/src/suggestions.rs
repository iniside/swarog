//! What [`crate::User::apply_suggestion`] answers.

use serde::{Deserialize, Serialize};

use crate::MergeRefusal;

/// [`SuggestionAnswer::state`]: this call put the suggestion on the source branch.
pub const SUGGESTION_APPLIED: &str = "applied";
/// [`SuggestionAnswer::state`]: the source branch held the suggestion already, from an earlier call; nothing was written
/// to it.
pub const SUGGESTION_ALREADY_APPLIED: &str = "already_applied";
/// [`SuggestionAnswer::state`]: the suggestion was not applied, for [`SuggestionAnswer::refusal`].
pub const SUGGESTION_REFUSED: &str = "refused";
/// [`SuggestionAnswer::state`]: the revision was sent and no clear answer came back, so it may have landed or still land.
/// The same call again tells, and applies nothing twice.
pub const SUGGESTION_UNKNOWN: &str = "unknown";

/// [`MergeRefusal::reason`]: the comment holds no `suggestion` block.
pub const REFUSED_NO_SUGGESTION: &str = "no_suggestion";
/// [`MergeRefusal::reason`]: the comment holds more than one `suggestion` block.
pub const REFUSED_SEVERAL_SUGGESTIONS: &str = "several_suggestions";
/// [`MergeRefusal::reason`]: the comment starts no thread on a line of the new side with a revision.
pub const REFUSED_NOT_A_LINE_COMMENT: &str = "not_a_line_comment";
/// [`MergeRefusal::reason`]: the comment's thread is resolved and the source branch does not hold the suggestion.
pub const REFUSED_THREAD_RESOLVED: &str = "thread_resolved";
/// [`MergeRefusal::reason`]: the line was changed or deleted since the comment.
pub const REFUSED_LINE_CHANGED: &str = "line_changed";
/// [`MergeRefusal::reason`]: the file has no such line in the comment's revision.
pub const REFUSED_NO_LINE: &str = "no_line";
/// [`MergeRefusal::reason`]: the comment's path names no file that can be changed, at the source head or in the
/// comment's revision.
pub const REFUSED_NO_FILE: &str = "no_file";
/// [`MergeRefusal::reason`]: the file is not UTF-8 text.
pub const REFUSED_NOT_TEXT: &str = "not_text";
/// [`MergeRefusal::reason`]: the file is over 700 KiB, before or after the change.
pub const REFUSED_TOO_LARGE: &str = "too_large";
/// [`MergeRefusal::reason`]: the suggested text is what the line is already.
pub const REFUSED_NOTHING_CHANGED: &str = "nothing_changed";
/// [`MergeRefusal::reason`]: whether the suggestion was applied already could not be told, because the source branch's
/// history does not hold the comment's revision, is too long down to it or could not be read.
pub const REFUSED_HISTORY_UNREAD: &str = "history_unread";

/// The answer of [`crate::User::apply_suggestion`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestionAnswer {
    /// One of the `SUGGESTION_*` constants.
    pub state: String,
    /// The revision that holds the suggestion, only when applied, now or before.
    #[serde(default)]
    pub revision: String,
    /// The source branch's head after the call, only when applied, now or before. The merge request takes it with the
    /// push event, a moment later.
    #[serde(default)]
    pub head: String,
    /// Whether the comment's thread is resolved now. False beside an applied suggestion when that failed; the same call
    /// again resolves it.
    #[serde(default)]
    pub thread_resolved: bool,
    /// Only when refused. `reason` is one of the `REFUSED_*` constants or one of a merge's reasons; `kind`,
    /// `by_handle` and `at` are empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<MergeRefusal>,
}
