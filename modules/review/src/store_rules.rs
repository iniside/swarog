//! The `review.repository_rules` statements.

use reviewapi::{RepositoryRules, RequiredChecks};
use sqlx::PgConnection;

use crate::store::Store;

/// The rules and the required checks of repository `$1`, always one row: either table may have none.
const RULES: &str = "SELECT r.review_required, r.round_limit, r.approvals_required, r.override_allowed, r.revision, \
       c.contexts, c.revision \
     FROM (SELECT $1::text AS repository) q \
     LEFT JOIN review.repository_rules r USING (repository) \
     LEFT JOIN review.required_checks c USING (repository)";

type RulesRow = (
    Option<bool>,
    Option<i64>,
    Option<i64>,
    Option<bool>,
    Option<i64>,
    Option<Vec<String>>,
    Option<i64>,
);

fn rules(row: RulesRow) -> RepositoryRules {
    let (review_required, round_limit, approvals_required, override_allowed, revision, contexts, checks_revision) = row;
    let default = RepositoryRules::default();
    RepositoryRules {
        review_required: review_required.unwrap_or(default.review_required),
        round_limit: round_limit.unwrap_or(default.round_limit),
        approvals_required: approvals_required.unwrap_or(default.approvals_required),
        override_allowed: override_allowed.unwrap_or(default.override_allowed),
        revision: revision.unwrap_or(default.revision),
        required_checks: RequiredChecks {
            contexts: contexts.unwrap_or_default(),
            revision: checks_revision.unwrap_or_default(),
        },
    }
}

impl Store {
    /// The stored rules of `repository`, the defaults without a row, and its required checks.
    pub(crate) async fn rules(&self, repository: &str) -> Result<RepositoryRules, sqlx::Error> {
        let row: RulesRow = sqlx::query_as(RULES).bind(repository).fetch_one(&self.pool).await?;
        Ok(rules(row))
    }

    /// [`Store::rules`] inside a write's transaction, after the repository's lock.
    pub(crate) async fn rules_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
    ) -> Result<RepositoryRules, sqlx::Error> {
        let row: RulesRow = sqlx::query_as(RULES).bind(repository).fetch_one(conn).await?;
        Ok(rules(row))
    }

    /// Writes `new` as revision `revision + 1` when the stored revision is `revision` (`0`: no
    /// row); false when it is not. The required checks of `new` are not written.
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
}
