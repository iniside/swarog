//! The code owners of a repository: which users own which paths.

use serde::{Deserialize, Serialize};

/// Most rules in one list.
pub const MAX_OWNER_RULES: usize = 50;

/// Most owners of one rule.
pub const MAX_RULE_OWNERS: usize = 10;

/// Most different owners in one list, over all its rules.
pub const MAX_DIFFERENT_OWNERS: usize = 50;

/// Byte cap on [`SetOwnerRule::pattern`]; an empty pattern is Invalid.
pub const MAX_OWNER_PATTERN_BYTES: usize = 256;

/// One rule as [`crate::User::set_path_owners`] takes it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetOwnerRule {
    /// A path from the repository root, `/`-separated: `*` stays within one folder, `**` crosses folders, a
    /// trailing `/` is everything below. It has no other wildcard, and matching ignores case.
    pub pattern: String,
    /// Handles.
    pub owners: Vec<String>,
}

/// One stored rule.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerRule {
    /// As it was saved, see [`SetOwnerRule::pattern`].
    pub pattern: String,
    /// In the order they were set. Empty once the accounts of all of them were deleted.
    pub owners: Vec<RuleOwner>,
}

/// One owner of one rule.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleOwner {
    /// The handle the owner had when they were added.
    pub handle: String,
    /// Whether the owner may review the repository now. Only [`crate::User::rules`] answers it, and only to a
    /// caller who may change the rules; absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub may_review: Option<bool>,
}

/// The code owners of one repository. No user id is among them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathOwners {
    /// In the order they were set. A rule keeps its position and its pattern while `revision` is the same; its
    /// owners may get fewer, when an account is deleted.
    pub rules: Vec<OwnerRule>,
    /// Raised by every [`crate::User::set_path_owners`]; `0` while the repository never had a list.
    pub revision: i64,
}
