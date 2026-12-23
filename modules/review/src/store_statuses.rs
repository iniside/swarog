//! The `review.revision_statuses` and `review.required_checks` statements.

use std::collections::HashMap;

use reviewapi::{RequiredChecks, RevisionStatus, STATUS_RETENTION_DAYS};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};

use crate::statuses::Report;
use crate::store::{rfc3339, Store};

/// Whether status `s` is on the source head of an open merge request. `OFFSET 0` keeps it one lookup in
/// `merge_requests_open_head_idx` per status: as a join, statistics older than the rows make it compare every
/// status with every open merge request.
const ON_OPEN_HEAD: &str = "EXISTS (SELECT 1 FROM review.merge_requests m \
     WHERE m.repository = s.repository AND m.state = 'open' AND m.source_head = s.revision OFFSET 0)";

fn status(row: &PgRow) -> Result<RevisionStatus, sqlx::Error> {
    Ok(RevisionStatus {
        context: row.try_get("context")?,
        state: row.try_get("state")?,
        description: row.try_get("description")?,
        url: row.try_get("url")?,
        reporter_handle: row.try_get("reporter_handle")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// The `(context, state)` pairs of one revision.
pub(crate) type States = Vec<(String, String)>;

impl Store {
    /// Every status of `revision`, by context.
    pub(crate) async fn statuses(&self, repository: &str, revision: &str) -> Result<Vec<RevisionStatus>, sqlx::Error> {
        let sql = format!(
            "SELECT context, state, description, url, reporter_handle, {} AS updated_at \
             FROM review.revision_statuses WHERE repository = $1 AND revision = $2 ORDER BY context",
            rfc3339("updated_at"),
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(repository)
            .bind(revision)
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(status)
            .collect()
    }

    /// The states of the required contexts at each `(repository, revision)` of `heads`, in one query; a head
    /// without one is absent. `OFFSET 0` keeps the read one key lookup per head: without statistics the planner
    /// reads the whole repository for each.
    pub(crate) async fn required_states(
        &self,
        conn: impl sqlx::PgExecutor<'_>,
        heads: &[(&str, &str)],
    ) -> Result<HashMap<(String, String), States>, sqlx::Error> {
        let (repositories, revisions): (Vec<&str>, Vec<&str>) = heads.iter().copied().unzip();
        let rows: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT h.repository, h.revision, s.context, s.state \
             FROM (SELECT DISTINCT * FROM unnest($1::text[], $2::text[])) AS h (repository, revision) \
             JOIN review.required_checks c ON c.repository = h.repository \
             CROSS JOIN LATERAL (SELECT context, state FROM review.revision_statuses \
               WHERE repository = h.repository AND revision = h.revision OFFSET 0) s \
             WHERE s.context = ANY(c.contexts)",
        )
        .bind(repositories)
        .bind(revisions)
        .fetch_all(conn)
        .await?;
        let mut states: HashMap<(String, String), States> = HashMap::new();
        for (repository, revision, context, state) in rows {
            states.entry((repository, revision)).or_default().push((context, state));
        }
        Ok(states)
    }

    pub(crate) async fn status_exists_tx(
        &self,
        conn: &mut PgConnection,
        report: &Report<'_>,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM review.revision_statuses \
             WHERE repository = $1 AND revision = $2 AND context = $3)",
        )
        .bind(report.repository)
        .bind(report.revision)
        .bind(report.context)
        .fetch_one(conn)
        .await
    }

    /// The statuses on `revision` and in the whole of `repository`.
    pub(crate) async fn count_statuses_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        revision: &str,
    ) -> Result<(i64, i64), sqlx::Error> {
        sqlx::query_as(
            "SELECT count(*) FILTER (WHERE revision = $2), count(*) FROM review.revision_statuses WHERE repository = $1",
        )
        .bind(repository)
        .bind(revision)
        .fetch_one(conn)
        .await
    }

    pub(crate) async fn put_status_tx(
        &self,
        conn: &mut PgConnection,
        report: &Report<'_>,
        reporter_id: &str,
        reporter_handle: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO review.revision_statuses \
               (repository, revision, context, state, description, url, reporter_id, reporter_handle) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (repository, revision, context) DO UPDATE SET state = excluded.state, \
               description = excluded.description, url = excluded.url, reporter_id = excluded.reporter_id, \
               reporter_handle = excluded.reporter_handle, updated_at = clock_timestamp()",
        )
        .bind(report.repository)
        .bind(report.revision)
        .bind(report.context)
        .bind(report.state)
        .bind(report.description)
        .bind(report.url)
        .bind(reporter_id)
        .bind(reporter_handle)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Deletes up to `count` of `repository`'s oldest statuses not on an open merge request's head and answers
    /// how many went. It passes by a row the prune holds. The rows are found once and deleted by `ctid`: a join
    /// back to the table can run the search again for every row of it.
    pub(crate) async fn drop_oldest_statuses_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        count: i64,
    ) -> Result<i64, sqlx::Error> {
        let sql = format!(
            "DELETE FROM review.revision_statuses WHERE ctid = ANY(ARRAY(\
               SELECT s.ctid FROM review.revision_statuses s \
               WHERE s.repository = $1 AND NOT {ON_OPEN_HEAD} \
               ORDER BY s.updated_at, s.revision, s.context LIMIT $2 FOR UPDATE OF s SKIP LOCKED))"
        );
        let deleted = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(repository)
            .bind(count)
            .execute(conn)
            .await?;
        Ok(deleted.rows_affected() as i64)
    }

    /// Deletes up to `limit` statuses last reported more than [`STATUS_RETENTION_DAYS`] ago and not on an open
    /// merge request's head. It skips a row another transaction holds: a report under way renews it, and waiting
    /// for one while holding others could close a cycle.
    pub(crate) async fn prune_statuses_tx(&self, conn: &mut PgConnection, limit: i64) -> Result<i64, sqlx::Error> {
        let sql = format!(
            "DELETE FROM review.revision_statuses WHERE ctid = ANY(ARRAY(\
               SELECT s.ctid FROM review.revision_statuses s \
               WHERE s.updated_at < now() - make_interval(days => $1) AND NOT {ON_OPEN_HEAD} \
               ORDER BY s.updated_at LIMIT $2 FOR UPDATE OF s SKIP LOCKED))"
        );
        let deleted = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(STATUS_RETENTION_DAYS)
            .bind(limit)
            .execute(conn)
            .await?;
        Ok(deleted.rows_affected() as i64)
    }

    /// Writes `contexts` as revision `revision + 1` when the stored revision is `revision` (`0`: no row);
    /// `None` when it is not.
    pub(crate) async fn set_required_checks_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        contexts: &[String],
        revision: i64,
        updated_by: &str,
    ) -> Result<Option<RequiredChecks>, sqlx::Error> {
        let sql = if revision == 0 {
            "INSERT INTO review.required_checks (repository, contexts, revision, updated_by, updated_at) \
             VALUES ($1, $2, $3 + 1, $4, now()) ON CONFLICT (repository) DO NOTHING RETURNING contexts, revision"
        } else {
            "UPDATE review.required_checks SET contexts = $2, revision = $3 + 1, updated_by = $4, updated_at = now() \
             WHERE repository = $1 AND revision = $3 RETURNING contexts, revision"
        };
        let row: Option<(Vec<String>, i64)> = sqlx::query_as(sql)
            .bind(repository)
            .bind(contexts)
            .bind(revision)
            .bind(updated_by)
            .fetch_optional(conn)
            .await?;
        Ok(row.map(|(contexts, revision)| RequiredChecks { contexts, revision }))
    }
}
