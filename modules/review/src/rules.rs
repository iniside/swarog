//! Per-repository merge rules (`review.repository_rules`) and the merge gate `get` computes
//! from them.

use lorehubapi::{ADMIN_ACTION, OWNER_ACTION, READ_ACTION};
use opsapi::Error;
use reviewapi::{
    MergeRequest, RepositoryRules, Reviewer, MAX_APPROVALS_REQUIRED, MAX_ROUND_LIMIT, REVIEWER_APPROVED,
    REVIEWER_CHANGES_REQUESTED, STATE_OPEN,
};

use crate::checks::{check_lore_id, MAY_NOT_SET_RULES, NO_REPOSITORY, RULES_MOVED};
use crate::internal;
use crate::service::Service;

impl Service {
    pub(crate) async fn repository_rules(&self, caller: &str, repository: &str) -> Result<RepositoryRules, Error> {
        check_lore_id("repository", repository)?;
        if !self.may_read(caller, repository).await? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        self.store.rules(repository).await.map_err(internal)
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
        let held = self.held_actions(caller, repository).await?;
        if !held.iter().any(|action| action == READ_ACTION) {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        if !held
            .iter()
            .any(|action| action == ADMIN_ACTION || action == OWNER_ACTION)
        {
            return Err(Error::forbidden(MAY_NOT_SET_RULES));
        }

        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        let purged = self.store.lock_users_tx(&mut tx, &[caller]).await.map_err(internal)?;
        if !purged.is_empty() {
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
        let Some(stored) = self
            .store
            .set_rules_tx(&mut tx, repository, rules, revision, caller)
            .await
            .map_err(internal)?
        else {
            return Err(Error::conflict(RULES_MOVED));
        };
        tx.commit().await.map_err(internal)?;
        Ok(stored)
    }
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

/// Why the author may not merge yet under `rules`; empty when the merge is allowed. `reviewers` are
/// the rows that count, the reviewers who may review now (`Service::gates`). Review blocks only
/// while `review_required` is on and the author's `override_head` is not the current source head;
/// then a counting reviewer's changes requested at the current head block at any round, and a
/// counting reviewer whose rounds reached the round limit lifts only the approvals requirement.
pub(crate) fn merge_blockers(
    merge_request: &MergeRequest,
    reviewers: &[Reviewer],
    rules: &RepositoryRules,
    override_head: &str,
) -> Vec<String> {
    if merge_request.state != STATE_OPEN {
        return vec![format!("the merge request is {}", merge_request.state)];
    }
    let mut blockers = Vec::new();
    if merge_request.draft != 0 {
        blockers.push("the merge request is a draft".to_string());
    }
    let overridden = !override_head.is_empty() && override_head == merge_request.source_head;
    if overridden || !rules.review_required {
        return blockers;
    }
    for reviewer in reviewers
        .iter()
        .filter(|r| r.current && r.state == REVIEWER_CHANGES_REQUESTED)
    {
        blockers.push(format!(
            "{} requested changes at the current head",
            user_label(&reviewer.handle)
        ));
    }
    let at_round_limit = reviewers.iter().any(|r| r.rounds >= rules.round_limit);
    let approvals = approvals_at_head(reviewers);
    if !at_round_limit && approvals < rules.approvals_required {
        blockers.push(format!(
            "{approvals} of {} required approvals at the current head",
            rules.approvals_required
        ));
    }
    blockers
}
