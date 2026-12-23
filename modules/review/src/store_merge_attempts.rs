//! The statements of the merge attempts (`review.merge_attempts`).

use std::time::Duration;

use sqlx::PgConnection;

use crate::merge_attempts::NewAttempt;
use crate::store::Store;

const ONE_OPEN_INDEX: &str = "merge_attempts_open_idx";

/// `e` is the refusal of a second open attempt for one request.
pub(crate) fn is_second_open_attempt(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db)
        if db.code().as_deref() == Some("23505") && db.constraint() == Some(ONE_OPEN_INDEX))
}

/// One push of a merge a person asked for, with what settling it needs.
#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct Attempt {
    pub(crate) id: String,
    pub(crate) merge_request_id: String,
    pub(crate) repository: String,
    pub(crate) target_branch: String,
    /// The source head that is merged.
    pub(crate) source_head: String,
    /// The target head the revision was built on.
    pub(crate) target_head: String,
    pub(crate) revision: String,
    /// Who merges; `None` once that account is purged.
    pub(crate) person_id: Option<String>,
    pub(crate) person_handle: String,
    /// Milliseconds of Unix time by the database's clock after which the push is not started, for
    /// `lorehubapi::PushMerge::start_by`.
    pub(crate) start_by_ms: i64,
    /// Read failures in a row.
    pub(crate) failures: i32,
    /// No push of it could still land when it was read here.
    pub(crate) waited_out: bool,
    pub(crate) closed: bool,
}

/// `$1` is the seconds after `start_by` in which a push may still land.
const COLUMNS: &str = "a.id::text, a.merge_request_id::text, a.repository, m.target_branch, a.source_head, \
     a.target_head, a.revision, a.person_id, a.person_handle, \
     (extract(epoch FROM a.start_by) * 1000)::bigint AS start_by_ms, a.failures, \
     a.start_by + make_interval(secs => $1) <= now() AS waited_out, a.state = 'closed' AS closed";

impl Store {
    /// Writes an open attempt whose push starts within `start_within`, first looked at after `first_look`.
    pub(crate) async fn insert_attempt_tx(
        &self,
        conn: &mut PgConnection,
        new: &NewAttempt<'_>,
        lands_within: Duration,
        start_within: Duration,
        first_look: Duration,
    ) -> Result<Attempt, sqlx::Error> {
        let sql = format!(
            "WITH a AS (INSERT INTO review.merge_attempts \
                 (id, merge_request_id, repository, kind, source_head, target_head, revision, person_id, \
                  person_handle, start_by, not_before) \
                 VALUES (gen_random_uuid(), $2::uuid, $3, $4, $5, $6, $7, $8, $9, \
                         clock_timestamp() + make_interval(secs => $10), \
                         clock_timestamp() + make_interval(secs => $11)) RETURNING *) \
             SELECT {COLUMNS} FROM a JOIN review.merge_requests m ON m.id = a.merge_request_id"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(lands_within.as_secs_f64())
            .bind(&new.merge_request.id)
            .bind(&new.merge_request.repository)
            .bind(new.kind.name())
            .bind(new.source_head)
            .bind(new.target_head)
            .bind(new.revision)
            .bind(new.person)
            .bind(new.person_handle)
            .bind(start_within.as_secs_f64())
            .bind(first_look.as_secs_f64())
            .fetch_one(conn)
            .await
    }

    /// The next attempt that is due, open or closed and not proven dead, in a repository that is not purged; it is not
    /// due again for `lease`.
    pub(crate) async fn claim_attempt(
        &self,
        lands_within: Duration,
        lease: Duration,
    ) -> Result<Option<Attempt>, sqlx::Error> {
        let sql = format!(
            "WITH a AS (UPDATE review.merge_attempts SET not_before = now() + make_interval(secs => $2) \
                 WHERE id = (SELECT id FROM review.merge_attempts w WHERE state <> 'merged' AND sent AND not_before <= now() \
                               AND NOT EXISTS (SELECT 1 FROM review.purged_repositories p \
                                               WHERE p.repository = w.repository) \
                             ORDER BY not_before, id LIMIT 1 FOR UPDATE SKIP LOCKED) RETURNING *) \
             SELECT {COLUMNS} FROM a JOIN review.merge_requests m ON m.id = a.merge_request_id"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(lands_within.as_secs_f64())
            .bind(lease.as_secs_f64())
            .fetch_optional(&self.pool)
            .await
    }

    /// The closed attempts of a request that nothing proved dead, newest first.
    pub(crate) async fn sent_attempts(
        &self,
        merge_request_id: &str,
        lands_within: Duration,
    ) -> Result<Vec<Attempt>, sqlx::Error> {
        let sql = format!(
            "SELECT {COLUMNS} FROM review.merge_attempts a JOIN review.merge_requests m ON m.id = a.merge_request_id \
             WHERE a.merge_request_id = $2::uuid AND a.state = 'closed' AND a.sent ORDER BY a.created_at DESC, a.id"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(lands_within.as_secs_f64())
            .bind(merge_request_id)
            .fetch_all(&self.pool)
            .await
    }

    /// Whether a closed attempt that nothing proved dead was built on another head than `target_head`, so a revision
    /// built on that one may stand on top of it.
    pub(crate) async fn unproven_elsewhere_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
        target_head: &str,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM review.merge_attempts WHERE merge_request_id = $1::uuid \
                              AND state = 'closed' AND sent AND target_head <> $2)",
        )
        .bind(merge_request_id)
        .bind(target_head)
        .fetch_one(conn)
        .await
    }

    /// Keeps that a closed attempt can never land.
    pub(crate) async fn never_lands(&self, id: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE review.merge_attempts SET sent = false WHERE id = $1::uuid AND state = 'closed'")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub(crate) async fn attempt_open_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM review.merge_attempts WHERE merge_request_id = $1::uuid AND state = 'open')",
        )
        .bind(merge_request_id)
        .fetch_one(conn)
        .await
    }

    /// Makes an attempt due again after `delay`, with its read failures in a row.
    pub(crate) async fn delay_attempt(&self, id: &str, failures: i32, delay: Duration) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE review.merge_attempts SET failures = $2, not_before = now() + make_interval(secs => $3) \
             WHERE id = $1::uuid AND state <> 'merged' AND sent",
        )
        .bind(id)
        .bind(failures)
        .bind(delay.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Keeps why loreserver refused an open attempt that may still land.
    pub(crate) async fn note_refusal(&self, id: &str, reason: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE review.merge_attempts SET reason = $2 WHERE id = $1::uuid AND state = 'open'")
            .bind(id)
            .bind(reason)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Closes an open attempt, for the refusal kept on it or else for `reason`; answers the reason, `None` when
    /// it is not open any more. One that is `unproven` may have landed or still land.
    pub(crate) async fn close_attempt(
        &self,
        id: &str,
        reason: &str,
        unproven: bool,
    ) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar(
            "UPDATE review.merge_attempts SET state = 'closed', sent = $3, settled_at = clock_timestamp(), \
             reason = CASE WHEN reason = '' THEN $2 ELSE reason END \
             WHERE id = $1::uuid AND state = 'open' RETURNING reason",
        )
        .bind(id)
        .bind(reason)
        .bind(unproven)
        .fetch_optional(&self.pool)
        .await
    }

    /// Settles an attempt as merged by `revision`, a closed one too; false when it is merged already or gone.
    pub(crate) async fn merge_attempt_tx(
        &self,
        conn: &mut PgConnection,
        id: &str,
        revision: &str,
    ) -> Result<bool, sqlx::Error> {
        let merged = sqlx::query(
            "UPDATE review.merge_attempts SET state = 'merged', landed_revision = $2, reason = '', \
             refused_paths = '{}', refused_kinds = '{}', refused_owner_ids = '{}', refused_owners = '{}', \
             refused_total = 0, settled_at = clock_timestamp() WHERE id = $1::uuid AND state <> 'merged'",
        )
        .bind(id)
        .bind(revision)
        .execute(conn)
        .await?;
        Ok(merged.rows_affected() == 1)
    }

    /// The state and reason of an attempt.
    pub(crate) async fn attempt_state(&self, id: &str) -> Result<Option<(String, String)>, sqlx::Error> {
        sqlx::query_as("SELECT state, reason FROM review.merge_attempts WHERE id = $1::uuid")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
    }
}
