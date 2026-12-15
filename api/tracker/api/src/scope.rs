use serde::{Deserialize, Serialize};

/// Patterns one area holds.
pub const MAX_AREA_PATHS: usize = 64;
/// Bytes of one area path pattern.
pub const MAX_AREA_PATH_BYTES: usize = 256;
/// The scope modes of a project: `off` checks no path, `warn` names the changed files outside the task's area,
/// `enforce` refuses them.
pub const SCOPE_MODES: &[&str] = &["off", "warn", "enforce"];
/// The scope mode of a project that never set one.
pub const DEFAULT_SCOPE_MODE: &str = "warn";

/// The repository-relative path globs of one area (`portal/**`, `docs/reference/tracker-cli.md`), in the order
/// [`crate::User::set_area_paths`] set them; `area` is the area's id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaPaths {
    pub area: String,
    pub patterns: Vec<String>,
}

/// A project's scope mode, as [`crate::User::set_scope_mode`] set it; `updated_by` (a handle) and `updated_at`
/// are empty while the project holds [`DEFAULT_SCOPE_MODE`] unset, and `updated_by` empty for a deleted user.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeMode {
    pub mode: String,
    pub updated_by: String,
    pub updated_at: String,
}

/// One live area of a project with its path patterns in their order; `area` is the area's id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaScope {
    pub area: String,
    pub name: String,
    pub patterns: Vec<String>,
}

/// What a step's scope check reads: the project's scope mode and its live areas by name, archived ones left out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepScope {
    pub mode: ScopeMode,
    pub areas: Vec<AreaScope>,
}
