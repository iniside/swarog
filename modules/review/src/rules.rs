//! Per-repository merge rules (`review.repository_rules`), required checks (`review.required_checks`), the branch
//! cleanup rule (`review.branch_cleanup`), the check every settings write starts with, and the merge gate `get` and `list` compute from them.

use lorehubapi::{ADMIN_ACTION, OWNER_ACTION, READ_ACTION};
use opsapi::Error;
use reviewapi::{
    BranchCleanup, MergeRequest, RepositoryRules, RequiredChecks, Reviewer, LIFTED_BY_NO_REVIEW, LIFTED_BY_OVERRIDE,
    LIFTED_BY_ROUND_LIMIT, MAX_APPROVALS_REQUIRED, MAX_ROUND_LIMIT, REVIEWER_APPROVED, REVIEWER_CHANGES_REQUESTED,
    STATE_OPEN, STATUS_FAILURE, STATUS_PENDING, STATUS_SUCCESS,
};
use sqlx::{Postgres, Transaction};

use crate::branch_approvals::approvals_in_force;
use crate::checks::{
    check_lore_id, CHECKS_MOVED, CLEANUP_MOVED, MAY_NOT_SET_CHECKS, MAY_NOT_SET_CLEANUP, MAY_NOT_SET_RULES,
    NO_REPOSITORY, RULES_MOVED,
};
use crate::internal;
use crate::owner_gate::{OwnersAnswer, Rights};
use crate::service::Service;
use crate::statuses::check_required;

impl Service {
    pub(crate) async fn repository_rules(&self, caller: &str, repository: &str) -> Result<RepositoryRules, Error> {
        check_lore_id("repository", repository)?;
        let held = self.held_actions(caller, repository).await?;
        if !held.iter().any(|action| action == READ_ACTION) {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        let (mut rules, owners) = self.store.rules_and_owners(repository).await.map_err(internal)?;
        if changes_settings(&held) {
            rules.path_owners = self.owners_with_rights(repository, &owners).await;
        }
        Ok(rules)
    }

    /// Compare-and-set on `revision` under the caller's and the repository's locks, so a purged
    /// caller or repository writes nothing.
    pub(crate) async fn set_repository_rules(
        &self,
        caller: &str,
        repository: &str,
        rules: &RepositoryRules,
        revision: i64,
    ) -> Result<RepositoryRules, Error> {
        check_lore_id("repository", repository)?;
        check_rules(rules, revision)?;
        let mut tx = self.begin_settings(caller, repository, MAY_NOT_SET_RULES).await?;
        if !self
            .store
            .set_rules_tx(&mut tx, repository, rules, revision, caller)
            .await
            .map_err(internal)?
        {
            return Err(Error::conflict(RULES_MOVED));
        }
        let stored = self.store.rules_tx(&mut tx, repository).await.map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(stored)
    }

    /// Compare-and-set on `revision`, as [`Service::set_repository_rules`].
    pub(crate) async fn set_repository_checks(
        &self,
        caller: &str,
        repository: &str,
        contexts: &[String],
        revision: i64,
    ) -> Result<RequiredChecks, Error> {
        check_lore_id("repository", repository)?;
        check_required(contexts, revision)?;
        let mut tx = self.begin_settings(caller, repository, MAY_NOT_SET_CHECKS).await?;
        let stored = self
            .store
            .set_required_checks_tx(&mut tx, repository, contexts, revision, caller)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::conflict(CHECKS_MOVED))?;
        tx.commit().await.map_err(internal)?;
        Ok(stored)
    }

    /// Compare-and-set on `revision`, as [`Service::set_repository_rules`].
    pub(crate) async fn set_repository_cleanup(
        &self,
        caller: &str,
        repository: &str,
        enabled: bool,
        revision: i64,
    ) -> Result<BranchCleanup, Error> {
        check_lore_id("repository", repository)?;
        if revision < 0 {
            return Err(Error::invalid("revision must not be negative"));
        }
        let mut tx = self.begin_settings(caller, repository, MAY_NOT_SET_CLEANUP).await?;
        let stored = self
            .store
            .set_branch_cleanup_tx(&mut tx, repository, enabled, revision, caller)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::conflict(CLEANUP_MOVED))?;
        tx.commit().await.map_err(internal)?;
        Ok(stored)
    }

    /// Whether `caller` holds lorehub `admin` or `owner` on `repository`: Forbidden `refusal` for another reader,
    /// NotFound without `read`.
    pub(crate) async fn may_change_settings(&self, caller: &str, repository: &str, refusal: &str) -> Result<(), Error> {
        let held = self.held_actions(caller, repository).await?;
        if !held.iter().any(|action| action == READ_ACTION) {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        if !changes_settings(&held) {
            return Err(Error::forbidden(refusal));
        }
        Ok(())
    }

    /// Opens the transaction of a settings write: [`Service::may_change_settings`], then the caller's and the
    /// repository's locks and tombstones.
    pub(crate) async fn begin_settings(
        &self,
        caller: &str,
        repository: &str,
        refusal: &str,
    ) -> Result<Transaction<'static, Postgres>, Error> {
        let (tx, _) = self.begin_settings_naming(caller, repository, refusal, &[]).await?;
        Ok(tx)
    }

    /// [`Service::begin_settings`] of a write that stores the users `named`: their locks are taken with the
    /// caller's, and the purged ones among them are answered.
    pub(crate) async fn begin_settings_naming(
        &self,
        caller: &str,
        repository: &str,
        refusal: &str,
        named: &[&str],
    ) -> Result<(Transaction<'static, Postgres>, Vec<String>), Error> {
        self.may_change_settings(caller, repository, refusal).await?;

        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        let users: Vec<&str> = std::iter::once(caller).chain(named.iter().copied()).collect();
        let purged = self.store.lock_users_tx(&mut tx, &users).await.map_err(internal)?;
        if purged.iter().any(|user| user == caller) {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        self.store
            .lock_repository_tx(&mut tx, repository)
            .await
            .map_err(internal)?;
        if self
            .store
            .repository_purged_tx(&mut tx, repository)
            .await
            .map_err(internal)?
        {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        Ok((tx, purged))
    }
}

/// Whether the lorehub actions `held` let their holder change a repository's settings.
fn changes_settings(held: &[String]) -> bool {
    held.iter()
        .any(|action| action == ADMIN_ACTION || action == OWNER_ACTION)
}

fn check_rules(rules: &RepositoryRules, revision: i64) -> Result<(), Error> {
    if !(1..=MAX_ROUND_LIMIT).contains(&rules.round_limit) {
        return Err(Error::invalid(format!("round_limit must be 1 to {MAX_ROUND_LIMIT}")));
    }
    if !(0..=MAX_APPROVALS_REQUIRED).contains(&rules.approvals_required) {
        return Err(Error::invalid(format!(
            "approvals_required must be 0 to {MAX_APPROVALS_REQUIRED}"
        )));
    }
    if revision < 0 {
        return Err(Error::invalid("revision must not be negative"));
    }
    Ok(())
}

/// The reviewers who approved the current source head.
pub(crate) fn approvals_at_head(reviewers: &[Reviewer]) -> i64 {
    reviewers
        .iter()
        .filter(|r| r.current && r.state == REVIEWER_APPROVED)
        .count() as i64
}

/// How an answer names a user whose handle is empty: a purged user keeps only an id, and an id is not
/// shown in place of a name.
pub(crate) const UNKNOWN_USER: &str = "unknown user";

/// The name shown for `handle`, [`UNKNOWN_USER`] when it is empty.
pub(crate) fn user_label(handle: &str) -> &str {
    if handle.is_empty() {
        UNKNOWN_USER
    } else {
        handle
    }
}

/// Why the author may not merge yet.
#[derive(Debug, Default)]
pub(crate) struct MergeBlockers {
    /// Empty when the merge is allowed.
    pub(crate) lines: Vec<String>,
    /// Whether the review is among them, the code owners included.
    pub(crate) review: bool,
    /// Whether the code owners are among them.
    pub(crate) owners: bool,
    /// [`approvals_in_force`] for the target branch, in every state of the merge request.
    pub(crate) approvals_required: Option<i64>,
    /// Approvals are missing and not waited for, since nobody may give them.
    pub(crate) approvals_waived: bool,
}

/// What lifts a part of the review.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Lifts<'a> {
    /// The source head the author last overrode the review at, empty for none.
    pub(crate) override_head: &'a str,
    /// Nobody but the author may review ([`Service::nobody_else_reviews`]): lifts the missing approvals alone.
    pub(crate) nobody_else: bool,
}

/// Why the author may not merge yet under `rules`. `reviewers` are the rows that count, the reviewers who may
/// review now (`Service::gates`); `states` holds the `(context, state)` pairs of the current source head.
/// Review, the code owners included, blocks only while `review_required` is on and the author's override is not at
/// the current source head. A reviewer who counts is somebody who may review, whatever `lifts` says. A deleted source
/// branch and the required checks of an open merge request block whatever the review says. The code owners' lines take `rights` as [`OwnersAnswer::blockers`] does.
pub(crate) fn merge_blockers(
    merge_request: &MergeRequest,
    reviewers: &[Reviewer],
    rules: &RepositoryRules,
    lifts: Lifts<'_>,
    states: &[(String, String)],
    owners: &OwnersAnswer<'_>,
    rights: Option<&Rights>,
) -> MergeBlockers {
    let approvals_required = approvals_in_force(rules, &merge_request.target_branch);
    if merge_request.state != STATE_OPEN {
        return MergeBlockers {
            lines: vec![format!("the merge request is {}", merge_request.state)],
            approvals_required,
            ..MergeBlockers::default()
        };
    }
    let mut lines = Vec::new();
    if !merge_request.source_deleted_at.is_empty() {
        lines.push("the source branch was deleted".to_string());
    }
    if merge_request.draft != 0 {
        lines.push("the merge request is a draft".to_string());
    }
    let before_review = lines.len();
    let lifted = lifted_by(merge_request, reviewers, rules, lifts.override_head);
    if !matches!(lifted, LIFTED_BY_OVERRIDE | LIFTED_BY_NO_REVIEW) {
        lines.extend(changes_requested(reviewers));
    }
    let mut owners_block = false;
    let mut approvals_waived = false;
    if let ("", Some(required)) = (lifted, approvals_required) {
        let missing = missing_approvals(reviewers, required);
        approvals_waived = missing.is_some() && lifts.nobody_else && reviewers.is_empty();
        lines.extend(missing.filter(|_| !approvals_waived));
        let owners = owners.blockers(rights);
        owners_block = !owners.is_empty();
        lines.extend(owners);
    }
    let review_blocks = lines.len() > before_review;
    lines.extend(check_blockers(&rules.required_checks.contexts, states));
    MergeBlockers {
        lines,
        review: review_blocks,
        owners: owners_block,
        approvals_required,
        approvals_waived,
    }
}

/// Whether the merge gate depends on who else may review: approvals are missing, nothing lifts them, and no reviewer
/// counts, which would answer it.
pub(crate) fn asks_who_else_reviews(
    merge_request: &MergeRequest,
    reviewers: &[Reviewer],
    rules: &RepositoryRules,
    override_head: &str,
) -> bool {
    merge_request.state == STATE_OPEN
        && reviewers.is_empty()
        && lifted_by(merge_request, reviewers, rules, override_head).is_empty()
        && approvals_in_force(rules, &merge_request.target_branch).is_some_and(|required| required > 0)
}

/// Why neither approvals nor code owners are waited for, as `reviewapi::CodeOwnersGate::lifted`; empty while they
/// are. The round limit counts the rounds of `reviewers`, those who may review now, and does not lift changes
/// they requested at the current head.
pub(crate) fn lifted_by(
    merge_request: &MergeRequest,
    reviewers: &[Reviewer],
    rules: &RepositoryRules,
    override_head: &str,
) -> &'static str {
    if !override_head.is_empty() && override_head == merge_request.source_head {
        LIFTED_BY_OVERRIDE
    } else if approvals_in_force(rules, &merge_request.target_branch).is_none() {
        LIFTED_BY_NO_REVIEW
    } else if reviewers.iter().any(|r| r.rounds >= rules.round_limit) {
        LIFTED_BY_ROUND_LIMIT
    } else {
        ""
    }
}

fn changes_requested(reviewers: &[Reviewer]) -> impl Iterator<Item = String> + '_ {
    reviewers
        .iter()
        .filter(|r| r.current && r.state == REVIEWER_CHANGES_REQUESTED)
        .map(|reviewer| format!("{} requested changes at the current head", user_label(&reviewer.handle)))
}

fn missing_approvals(reviewers: &[Reviewer], required: i64) -> Option<String> {
    let approvals = approvals_at_head(reviewers);
    (approvals < required).then(|| format!("{approvals} of {required} required approvals at the current head"))
}

/// One line per required context whose state at the head is not success.
fn check_blockers(required: &[String], states: &[(String, String)]) -> Vec<String> {
    required
        .iter()
        .filter_map(|context| {
            let state = states.iter().find(|(c, _)| c == context).map(|(_, s)| s.as_str());
            let why = match state {
                Some(STATUS_SUCCESS) => return None,
                None => "is missing",
                Some(STATUS_PENDING) => "is pending",
                Some(STATUS_FAILURE) => "failed",
                Some(_) => "reported an error",
            };
            Some(format!("required check {context} {why} at the current head"))
        })
        .collect()
}
