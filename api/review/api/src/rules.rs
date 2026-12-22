//! The merge rules of a repository, its required checks and its branch cleanup.

use serde::{Deserialize, Serialize};

use crate::BranchCleanup;

/// [`RepositoryRules::round_limit`] of a repository without stored rules.
pub const DEFAULT_ROUND_LIMIT: i64 = 2;

/// [`RepositoryRules::approvals_required`] of a repository without stored rules.
pub const DEFAULT_APPROVALS_REQUIRED: i64 = 1;

/// Highest [`RepositoryRules::round_limit`]; the lowest is `1`.
pub const MAX_ROUND_LIMIT: i64 = 20;

/// Highest [`RepositoryRules::approvals_required`]; the lowest is `0`.
pub const MAX_APPROVALS_REQUIRED: i64 = 10;

/// The merge rules of one repository. A repository without stored rules answers
/// [`RepositoryRules::default`]: review required, [`DEFAULT_ROUND_LIMIT`],
/// [`DEFAULT_APPROVALS_REQUIRED`], override allowed, `revision` `0`, no required check,
/// branch cleanup off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryRules {
    /// Whether a merge needs `approvals_required` approvals at the current head.
    pub review_required: bool,
    /// The verdicts one reviewer may give before the gate stops waiting for approvals: once the
    /// [`crate::Reviewer::rounds`] of any reviewer holding `write` reach it, missing approvals no longer
    /// block. Changes requested at the current head still block at any round.
    pub round_limit: i64,
    pub approvals_required: i64,
    /// Whether the author may merge despite changes requested.
    pub override_allowed: bool,
    /// Raised by every [`crate::User::set_rules`]; `0` while the repository has no stored rules.
    pub revision: i64,
    /// The checks a merge needs, with a revision of their own. [`crate::User::set_rules`] ignores it: only
    /// [`crate::User::set_required_checks`] changes the list.
    #[serde(default)]
    pub required_checks: RequiredChecks,
    /// The deletion of merged source branches, with a revision of its own. [`crate::User::set_rules`] ignores
    /// it: only [`crate::User::set_branch_cleanup`] changes it.
    #[serde(default)]
    pub branch_cleanup: BranchCleanup,
}

impl Default for RepositoryRules {
    fn default() -> Self {
        RepositoryRules {
            review_required: true,
            round_limit: DEFAULT_ROUND_LIMIT,
            approvals_required: DEFAULT_APPROVALS_REQUIRED,
            override_allowed: true,
            revision: 0,
            required_checks: RequiredChecks::default(),
            branch_cleanup: BranchCleanup::default(),
        }
    }
}

/// Most contexts one repository requires.
pub const MAX_REQUIRED_CHECKS: usize = 20;

/// The status contexts a merge into any branch of one repository needs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequiredChecks {
    /// In the order they were set, each once.
    pub contexts: Vec<String>,
    /// Raised by every [`crate::User::set_required_checks`]; `0` while the repository never had a list.
    pub revision: i64,
}
