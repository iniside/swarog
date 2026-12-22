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
    /// caller who may change the rules; absent otherwise, and beside `right_unread`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub may_review: Option<bool>,
    /// The caller may change the rules, but whether this owner may review could not be read just now: it says
    /// neither that they may nor that they lost the right.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub right_unread: bool,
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

/// [`CodeOwnersGate::state`] while the changed files were not read yet for this source head and list.
pub const OWNERS_READING: &str = "reading";

/// [`CodeOwnersGate::state`] after a failed read of the changed files; it is tried again with a growing pause.
pub const OWNERS_UNREADABLE: &str = "unreadable";

/// [`CodeOwnersGate::state`] once it is known which rules the changed files touch.
pub const OWNERS_KNOWN: &str = "known";

/// [`CodeOwnersGate::lifted`]: the author's override at the source head.
pub const LIFTED_BY_OVERRIDE: &str = "override";

/// [`CodeOwnersGate::lifted`]: a reviewer reached [`crate::RepositoryRules::round_limit`].
pub const LIFTED_BY_ROUND_LIMIT: &str = "round_limit";

/// [`CodeOwnersGate::lifted`]: [`crate::RepositoryRules::review_required`] is off.
pub const LIFTED_BY_NO_REVIEW: &str = "review_not_required";

/// [`TouchedRule::state`]: an owner who may review approved the source head, or the author is an owner.
pub const RULE_MET: &str = "met";

/// [`TouchedRule::state`]: an owner has to approve the source head.
pub const RULE_WAITING: &str = "waiting";

/// [`TouchedRule::state`]: no owner is left who may review, so an admin has to change the list.
pub const RULE_UNMEETABLE: &str = "unmeetable";

/// What the code owners have to do with one merge request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeOwnersGate {
    /// [`OWNERS_READING`], [`OWNERS_UNREADABLE`] or [`OWNERS_KNOWN`]; empty when the repository has no rules, when
    /// the merge request is not open and from a server without the gate.
    pub state: String,
    /// Whether the code owners are among [`crate::MergeRequestView::merge_blockers`]: a touched rule is not met, or
    /// the changed files are not known.
    pub awaited: bool,
    /// Why nothing waits for the code owners whatever `state` and `rules` say: [`LIFTED_BY_OVERRIDE`],
    /// [`LIFTED_BY_NO_REVIEW`] or [`LIFTED_BY_ROUND_LIMIT`]; empty while they count.
    pub lifted: String,
    /// The rules that match a changed path, in the order of the list; only with [`OWNERS_KNOWN`]. Always empty in
    /// [`crate::User::public_get`].
    pub rules: Vec<TouchedRule>,
}

/// A rule that matches a changed path of a merge request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TouchedRule {
    pub pattern: String,
    /// [`RULE_MET`], [`RULE_WAITING`] or [`RULE_UNMEETABLE`]. While `lifted` is set, a rule only its owners' rights
    /// make unmeetable reads as [`RULE_WAITING`]: they are not asked for then.
    pub state: String,
    /// How many changes the pattern covers, at least 1.
    pub count: i64,
    /// The start of one changed path it covers.
    pub example: String,
    /// In the order they were set.
    pub owners: Vec<TouchedRuleOwner>,
}

/// One owner of a [`TouchedRule`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TouchedRuleOwner {
    /// The handle the owner had when they were added.
    pub handle: String,
    /// The owner is the author of the merge request, which meets the rule.
    pub author: bool,
    /// The owner is a reviewer of the merge request, so has been asked.
    pub reviewer: bool,
    /// The owner approved the source head and may review: this meets the rule.
    pub approved: bool,
    /// Whether the owner may review the repository now; absent when it was not asked for, as with a rule that is
    /// met or lifted, and beside `right_unread`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub may_review: Option<bool>,
    /// The right was asked for and could not be read just now, see [`RuleOwner::right_unread`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub right_unread: bool,
}

/// [`OwnerNotAsked::reason`]: already a reviewer of the merge request.
pub const NOT_ASKED_REVIEWER: &str = "reviewer";

/// [`OwnerNotAsked::reason`]: may no longer review the repository, or the account was deleted.
pub const NOT_ASKED_NO_RIGHT: &str = "no_right";

/// [`OwnerNotAsked::reason`]: whether they may review could not be read just now.
pub const NOT_ASKED_RIGHT_UNREAD: &str = "right_unread";

/// [`OwnerNotAsked::reason`]: the merge request has [`crate::MAX_REVIEWERS`] reviewers.
pub const NOT_ASKED_FULL: &str = "full";

/// The answer of [`crate::User::ask_owners`]: each owner of the unmet rules once, by the handle the list has. Both are
/// empty when there is no owner to ask, which does not say that nothing waits: an unmet rule a purge emptied still
/// holds the merge, see [`CodeOwnersGate::awaited`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnersAsked {
    /// The owners added as reviewers.
    pub asked: Vec<String>,
    pub not_asked: Vec<OwnerNotAsked>,
}

/// An owner [`crate::User::ask_owners`] did not add.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerNotAsked {
    pub handle: String,
    /// [`NOT_ASKED_REVIEWER`], [`NOT_ASKED_NO_RIGHT`], [`NOT_ASKED_RIGHT_UNREAD`] or [`NOT_ASKED_FULL`].
    pub reason: String,
}
