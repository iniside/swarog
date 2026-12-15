use serde::{Deserialize, Serialize};

/// Patterns one area holds.
pub const MAX_AREA_PATHS: usize = 64;
/// Bytes of one area path pattern.
pub const MAX_AREA_PATH_BYTES: usize = 256;

/// The repository-relative path globs of one area (`portal/**`, `docs/reference/tracker-cli.md`), in the order
/// [`crate::User::set_area_paths`] set them; `area` is the area's id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaPaths {
    pub area: String,
    pub patterns: Vec<String>,
}
