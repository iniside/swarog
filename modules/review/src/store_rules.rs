//! The `review.repository_rules` statements.

use reviewapi::RepositoryRules;
use sqlx::PgConnection;

use crate::store::Store;

const RULES_COLUMNS: &str = "review_required, round_limit, approvals_required, override_allowed, revision";

type RulesRow = (bool, i64, i64, bool, i64);

fn rules((review_required, round_limit, approvals_required, override_allowed, revision): RulesRow) -> RepositoryRules {
    RepositoryRules {
        review_required,
        round_limit,
        approvals_required,
        override_allowed,
        revision,
    }
}

impl Store {
    /// The stored rules of `repository`, the defaults without a row.
    pub(crate) async fn rules(&self, repository: &str) -> Result<RepositoryRules, sqlx::Error> {
        let sql = format!("SELECT {RULES_COLUMNS} FROM review.repository_rules WHERE repository = $1");
        let row: Option<RulesRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(repository)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(rules).unwrap_or_default())
    }

    /// [`Store::rules`] inside a write's transaction, after the repository's lock.
    pub(crate) async fn rules_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
    ) -> Result<RepositoryRules, sqlx::Error> {
        let sql = format!("SELECT {RULES_COLUMNS} FROM review.repository_rules WHERE repository = $1");
        let row: Option<RulesRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(repository)
            .fetch_optional(conn)
            .await?;
        Ok(row.map(rules).unwrap_or_default())
    }

    /// Writes `new` as revision `revision + 1` when the stored revision is `revision` (`0`: no
    /// row); `None` when it is not.
    pub(crate) async fn set_rules_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        new: &RepositoryRules,
        revision: i64,
        updated_by: &str,
    ) -> Result<Option<RepositoryRules>, sqlx::Error> {
        let sql = if revision == 0 {
            format!(
                "INSERT INTO review.repository_rules \
                   (repository, review_required, round_limit, approvals_required, override_allowed, revision, updated_by, updated_at) \
                 VALUES ($1, $2, $3, $4, $5, $6 + 1, $7, now()) \
                 ON CONFLICT (repository) DO NOTHING RETURNING {RULES_COLUMNS}"
            )
        } else {
            format!(
                "UPDATE review.repository_rules SET review_required = $2, round_limit = $3, approvals_required = $4, \
                   override_allowed = $5, revision = $6 + 1, updated_by = $7, updated_at = now() \
                 WHERE repository = $1 AND revision = $6 RETURNING {RULES_COLUMNS}"
            )
        };
        let row: Option<RulesRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(repository)
            .bind(new.review_required)
            .bind(new.round_limit)
            .bind(new.approvals_required)
            .bind(new.override_allowed)
            .bind(revision)
            .bind(updated_by)
            .fetch_optional(conn)
            .await?;
        Ok(row.map(rules))
    }
}
