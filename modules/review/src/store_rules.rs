//! The `review.repository_rules` statements.

use std::collections::HashMap;

use reviewapi::{BranchApproval, BranchApprovals, BranchCleanup, RepositoryRules, RequiredChecks};
use sqlx::PgConnection;

use crate::store::Store;
use crate::store_path_owners::{OwnersRow, StoredOwners};

/// The rules of repository `$1` with the lists that have a table of their own, always one row: each table may have
/// none.
const RULES: &str = "SELECT r.review_required, r.round_limit, r.approvals_required, r.override_allowed, r.revision, \
       c.contexts, c.revision AS checks_revision, b.enabled AS cleanup, b.revision AS cleanup_revision, \
       a.branches, a.approvals, a.revision AS approvals_revision, \
       o.patterns, o.owner_rules, o.owner_ids, o.owner_handles, o.revision AS owners_revision \
     FROM (SELECT $1::text AS repository) q \
     LEFT JOIN review.repository_rules r USING (repository) \
     LEFT JOIN review.required_checks c USING (repository) \
     LEFT JOIN review.branch_cleanup b USING (repository) \
     LEFT JOIN review.branch_approvals a USING (repository) \
     LEFT JOIN review.path_owners o USING (repository)";

#[derive(sqlx::FromRow)]
struct RulesRow {
    review_required: Option<bool>,
    round_limit: Option<i64>,
    approvals_required: Option<i64>,
    override_allowed: Option<bool>,
    revision: Option<i64>,
    contexts: Option<Vec<String>>,
    checks_revision: Option<i64>,
    cleanup: Option<bool>,
    cleanup_revision: Option<i64>,
    branches: Option<Vec<String>>,
    approvals: Option<Vec<i64>>,
    approvals_revision: Option<i64>,
    #[sqlx(flatten)]
    owners: OwnersRow,
}

fn branch_approvals(branches: Vec<String>, approvals: Vec<i64>, revision: i64) -> BranchApprovals {
    let pairs = branches.into_iter().zip(approvals);
    BranchApprovals {
        branches: pairs
            .map(|(branch, approvals)| BranchApproval { branch, approvals })
            .collect(),
        revision,
    }
}

fn rules(row: RulesRow) -> (RepositoryRules, StoredOwners) {
    let default = RepositoryRules::default();
    let owners = StoredOwners::from(row.owners);
    let rules = RepositoryRules {
        review_required: row.review_required.unwrap_or(default.review_required),
        round_limit: row.round_limit.unwrap_or(default.round_limit),
        approvals_required: row.approvals_required.unwrap_or(default.approvals_required),
        override_allowed: row.override_allowed.unwrap_or(default.override_allowed),
        revision: row.revision.unwrap_or(default.revision),
        required_checks: RequiredChecks {
            contexts: row.contexts.unwrap_or_default(),
            revision: row.checks_revision.unwrap_or_default(),
        },
        branch_cleanup: BranchCleanup {
            enabled: row.cleanup.unwrap_or_default(),
            revision: row.cleanup_revision.unwrap_or_default(),
        },
        branch_approvals: branch_approvals(
            row.branches.unwrap_or_default(),
            row.approvals.unwrap_or_default(),
            row.approvals_revision.unwrap_or_default(),
        ),
        path_owners: owners.answer(&HashMap::new()),
    };
    (rules, owners)
}

impl Store {
    /// The stored rules of `repository`, the defaults without a row, its required checks, its branch cleanup, the
    /// approvals of its branches and its code owners.
    pub(crate) async fn rules(&self, repository: &str) -> Result<RepositoryRules, sqlx::Error> {
        Ok(self.rules_and_owners(repository).await?.0)
    }

    /// [`Store::rules`] with the code owners as stored, their user ids among them.
    pub(crate) async fn rules_and_owners(
        &self,
        repository: &str,
    ) -> Result<(RepositoryRules, StoredOwners), sqlx::Error> {
        let row: RulesRow = sqlx::query_as(RULES).bind(repository).fetch_one(&self.pool).await?;
        Ok(rules(row))
    }

    /// [`Store::rules`] inside a write's transaction, after the repository's lock.
    pub(crate) async fn rules_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
    ) -> Result<RepositoryRules, sqlx::Error> {
        Ok(self.rules_and_owners_tx(conn, repository).await?.0)
    }

    /// [`Store::rules_and_owners`] on `conn`.
    pub(crate) async fn rules_and_owners_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
    ) -> Result<(RepositoryRules, StoredOwners), sqlx::Error> {
        let row: RulesRow = sqlx::query_as(RULES).bind(repository).fetch_one(conn).await?;
        Ok(rules(row))
    }

    /// Writes `new` as revision `revision + 1` when the stored revision is `revision` (`0`: no
    /// row); false when it is not. The settings of `new` with a revision of their own
    /// are not written.
    pub(crate) async fn set_rules_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        new: &RepositoryRules,
        revision: i64,
        updated_by: &str,
    ) -> Result<bool, sqlx::Error> {
        let sql = if revision == 0 {
            "INSERT INTO review.repository_rules \
                   (repository, review_required, round_limit, approvals_required, override_allowed, revision, updated_by, updated_at) \
                 VALUES ($1, $2, $3, $4, $5, $6 + 1, $7, now()) \
                 ON CONFLICT (repository) DO NOTHING"
        } else {
            "UPDATE review.repository_rules SET review_required = $2, round_limit = $3, approvals_required = $4, \
                   override_allowed = $5, revision = $6 + 1, updated_by = $7, updated_at = now() \
                 WHERE repository = $1 AND revision = $6"
        };
        let written = sqlx::query(sql)
            .bind(repository)
            .bind(new.review_required)
            .bind(new.round_limit)
            .bind(new.approvals_required)
            .bind(new.override_allowed)
            .bind(revision)
            .bind(updated_by)
            .execute(conn)
            .await?;
        Ok(written.rows_affected() == 1)
    }

    /// Writes the whole list of approvals per branch as revision `revision + 1` when the stored revision is
    /// `revision` (`0`: no row); `None` when it is not.
    pub(crate) async fn set_branch_approvals_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        new: &[BranchApproval],
        revision: i64,
        updated_by: &str,
    ) -> Result<Option<BranchApprovals>, sqlx::Error> {
        let sql = if revision == 0 {
            "INSERT INTO review.branch_approvals (repository, branches, approvals, revision, updated_by, updated_at) \
             VALUES ($1, $2, $3, $4 + 1, $5, now()) ON CONFLICT (repository) DO NOTHING \
             RETURNING branches, approvals, revision"
        } else {
            "UPDATE review.branch_approvals \
             SET branches = $2, approvals = $3, revision = $4 + 1, updated_by = $5, updated_at = now() \
             WHERE repository = $1 AND revision = $4 RETURNING branches, approvals, revision"
        };
        let (branches, approvals): (Vec<&str>, Vec<i64>) = new.iter().map(|b| (b.branch.as_str(), b.approvals)).unzip();
        let row: Option<(Vec<String>, Vec<i64>, i64)> = sqlx::query_as(sql)
            .bind(repository)
            .bind(branches)
            .bind(approvals)
            .bind(revision)
            .bind(updated_by)
            .fetch_optional(conn)
            .await?;
        Ok(row.map(|(branches, approvals, revision)| branch_approvals(branches, approvals, revision)))
    }

    /// Writes the branch cleanup rule as revision `revision + 1` when the stored revision is `revision` (`0`:
    /// no row); `None` when it is not.
    pub(crate) async fn set_branch_cleanup_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        enabled: bool,
        revision: i64,
        updated_by: &str,
    ) -> Result<Option<BranchCleanup>, sqlx::Error> {
        let sql = if revision == 0 {
            "INSERT INTO review.branch_cleanup (repository, enabled, revision, updated_by, updated_at) \
             VALUES ($1, $2, $3 + 1, $4, now()) ON CONFLICT (repository) DO NOTHING RETURNING enabled, revision"
        } else {
            "UPDATE review.branch_cleanup SET enabled = $2, revision = $3 + 1, updated_by = $4, updated_at = now() \
             WHERE repository = $1 AND revision = $3 RETURNING enabled, revision"
        };
        let row: Option<(bool, i64)> = sqlx::query_as(sql)
            .bind(repository)
            .bind(enabled)
            .bind(revision)
            .bind(updated_by)
            .fetch_optional(conn)
            .await?;
        Ok(row.map(|(enabled, revision)| BranchCleanup { enabled, revision }))
    }
}
