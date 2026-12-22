//! The approvals per target branch (`review.branch_approvals`): one row per repository holding the whole list, and
//! the number the merge gate asks of a request into a branch. A save checks the caller's right, reads the stored
//! list, asks lorehub about the branches that list does not have, and only then opens its transaction.

use std::collections::BTreeSet;
use std::time::Duration;

use futures::{StreamExt, TryStreamExt};
use lorehubapi::{NO_HEAD, UNKNOWN_BRANCH};
use opsapi::{Error, Status};
use reviewapi::{BranchApproval, BranchApprovals, RepositoryRules, MAX_APPROVALS_REQUIRED, MAX_BRANCH_APPROVALS};

use crate::checks::{
    check_lore_id, APPROVALS_MOVED, BRANCHES_UNREADABLE, BRANCH_NAMED_TWICE, MAY_NOT_SET_APPROVALS, NO_SUCH_BRANCH,
};
use crate::internal;
use crate::service::Service;

/// How many added branches lorehub is asked about at once.
pub(crate) const AT_ONCE: usize = 4;

/// How long the added branches of one save may take together.
const READ_BUDGET: Duration = Duration::from_secs(8);

/// The approvals `rules` ask of a merge request into `target`; `None` while no review is required.
pub(crate) fn approvals_in_force(rules: &RepositoryRules, target: &str) -> Option<i64> {
    if !rules.review_required {
        return None;
    }
    let own = rules.branch_approvals.branches.iter().find(|b| b.branch == target);
    Some(own.map_or(rules.approvals_required, |b| b.approvals))
}

fn check_branches(branches: &[BranchApproval], revision: i64) -> Result<(), Error> {
    if branches.len() > MAX_BRANCH_APPROVALS {
        return Err(Error::invalid(format!(
            "at most {MAX_BRANCH_APPROVALS} branches can have a number of approvals"
        )));
    }
    let mut seen = BTreeSet::new();
    for BranchApproval { branch, approvals } in branches {
        check_lore_id("branch", branch)?;
        if !(0..=MAX_APPROVALS_REQUIRED).contains(approvals) {
            return Err(Error::invalid(format!(
                "approvals must be 0 to {MAX_APPROVALS_REQUIRED}"
            )));
        }
        if !seen.insert(branch) {
            return Err(Error::invalid(BRANCH_NAMED_TWICE));
        }
    }
    if revision < 0 {
        return Err(Error::invalid("revision must not be negative"));
    }
    Ok(())
}

impl Service {
    /// Compare-and-set on `revision`, as [`Service::set_repository_rules`]. The right is checked first, so a caller
    /// without it causes no read, and again after the branches were read.
    pub(crate) async fn set_repository_approvals(
        &self,
        caller: &str,
        repository: &str,
        branches: &[BranchApproval],
        revision: i64,
    ) -> Result<BranchApprovals, Error> {
        check_lore_id("repository", repository)?;
        check_branches(branches, revision)?;
        self.may_change_settings(caller, repository, MAY_NOT_SET_APPROVALS)
            .await?;
        let stored = self.store.rules(repository).await.map_err(internal)?.branch_approvals;
        // Against another list than the caller saw, a branch it only kept would look like an added one.
        if stored.revision != revision {
            return Err(Error::conflict(APPROVALS_MOVED));
        }
        let added: Vec<&str> = branches
            .iter()
            .map(|b| b.branch.as_str())
            .filter(|branch| !stored.branches.iter().any(|b| b.branch == *branch))
            .collect();
        self.check_added_branches(repository, &added, READ_BUDGET).await?;

        let mut tx = self.begin_settings(caller, repository, MAY_NOT_SET_APPROVALS).await?;
        let stored = self
            .store
            .set_branch_approvals_tx(&mut tx, repository, branches, revision, caller)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::conflict(APPROVALS_MOVED))?;
        tx.commit().await.map_err(internal)?;
        Ok(stored)
    }

    /// Invalid for a branch lorehub does not know or knows as deleted; Unavailable when it did not say so of each
    /// of `added` within `budget`.
    pub(crate) async fn check_added_branches(
        &self,
        repository: &str,
        added: &[&str],
        budget: Duration,
    ) -> Result<(), Error> {
        let reads: Vec<_> = added
            .iter()
            .map(|&branch| self.check_branch_exists(repository, branch))
            .collect();
        let all = futures::stream::iter(reads).buffered(AT_ONCE).try_collect::<Vec<()>>();
        match tokio::time::timeout(budget, all).await {
            Ok(checked) => checked.map(|_| ()),
            Err(_) => {
                tracing::warn!(repository, "review: reading the added branches took too long");
                Err(Error::unavailable(BRANCHES_UNREADABLE))
            }
        }
    }

    async fn check_branch_exists(&self, repository: &str, branch: &str) -> Result<(), Error> {
        let asked = self
            .revisions()
            .branch_head(repository.to_string(), branch.to_string())
            .await;
        match asked {
            Ok(_) => Ok(()),
            // A branch without a revision is there all the same.
            Err(e) if e.status == Status::NotFound && e.msg == NO_HEAD => Ok(()),
            Err(e) if e.status == Status::NotFound && e.msg == UNKNOWN_BRANCH => {
                Err(Error::invalid(format!("{NO_SUCH_BRANCH} {branch}")))
            }
            Err(e) => {
                tracing::warn!(repository, branch, error = %e.msg, "review: an added branch could not be read");
                Err(Error::unavailable(BRANCHES_UNREADABLE))
            }
        }
    }
}
