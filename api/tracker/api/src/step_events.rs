use serde::{Deserialize, Serialize};

/// The `tracker step` commands a step event records.
pub const STEP_COMMANDS: &[&str] = &["start", "submit", "finish", "status"];
/// The kinds of a scope extension: one path outside the task's area, or a whole other area.
pub const STEP_EXTENSION_KINDS: &[&str] = &["path", "area"];
/// Bytes of a step event's `detail`, serialized as compact JSON.
pub const MAX_STEP_DETAIL_BYTES: usize = 16 * 1024;
/// Extensions one step event carries.
pub const MAX_STEP_EXTENSIONS: usize = 32;
/// Bytes of an extension's `why`.
pub const MAX_STEP_WHY_BYTES: usize = 1024;
/// Bytes of an extension's `value` (a repository-relative path or an area name).
pub const MAX_STEP_VALUE_BYTES: usize = 512;
/// Bytes of a step event's `state`.
pub const MAX_STEP_STATE_BYTES: usize = 64;
/// The highest exit code a step event records.
pub const MAX_STEP_EXIT_CODE: i32 = 255;

/// A scope extension a step command recorded: `kind` one of [`STEP_EXTENSION_KINDS`], `value` the path or the
/// area name, `why` the reason given for it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepExtension {
    pub kind: String,
    pub value: String,
    pub why: String,
}

/// One page of [`crate::User::step_events`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepEventPage {
    pub events: Vec<StepEvent>,
    /// The cursor of the next (older) page; empty on the last.
    pub next: String,
}

/// One logged `tracker step` command on a task item, as [`crate::User::record_step_event`] wrote it. `detail` is
/// an immutable measurement record (a JSON object) nothing reads to act; `recorded_by` and `on_behalf_of` are
/// handles, empty for none or a deleted user.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepEvent {
    pub id: i64,
    pub item: String,
    pub command: String,
    pub exit_code: i32,
    pub state: String,
    pub detail: serde_json::Value,
    pub extensions: Vec<StepExtension>,
    pub recorded_by: String,
    pub on_behalf_of: String,
    pub model: String,
    pub at: String,
}
