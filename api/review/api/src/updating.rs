//! What [`crate::User::update_branch`] answers.

use serde::{Deserialize, Serialize};

use crate::MergeRefusal;

/// [`UpdateAnswer::state`]: the source branch holds the target's changes, at [`UpdateAnswer::head`].
pub const UPDATE_DONE: &str = "updated";
/// [`UpdateAnswer::state`]: the target has nothing the source branch lacks; nothing was written.
pub const UPDATE_NOTHING_NEW: &str = "nothing_new";
/// [`UpdateAnswer::state`]: this update did not happen, for [`UpdateAnswer::refusal`].
pub const UPDATE_REFUSED: &str = "refused";
/// [`UpdateAnswer::state`]: the update was sent and no clear answer came back, so it may have landed or still land.
/// The source branch's current head tells; the same update sent again cannot land twice.
pub const UPDATE_UNKNOWN: &str = "unknown";

/// The answer of [`crate::User::update_branch`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAnswer {
    /// One of the `UPDATE_*` constants.
    pub state: String,
    /// The new head of the source branch, only when updated. The merge request takes it with the push event, a moment
    /// later.
    #[serde(default)]
    pub head: String,
    /// Only when refused. `reason` is [`crate::REFUSED_SOURCE_MOVED`] whenever the source branch is no longer at the
    /// head the caller saw; `kind`, `by_handle` and `at` are empty, since an update is not kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<MergeRefusal>,
}
