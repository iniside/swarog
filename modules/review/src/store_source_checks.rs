//! The statements of the source-check queue (`review.source_checks`), one row per branch, and of the marks of
//! deleted branches (`review.deleted_branches`).

use std::time::Duration;

use reviewapi::{
    STATE_MERGED, STATE_OPEN, TIMELINE_BRANCH_DELETED, TIMELINE_BRANCH_DELETED_BY_RULE, TIMELINE_BRANCH_DELETION_ASKED,
    TIMELINE_BRANCH_DELETION_ASKED_BY_RULE, TIMELINE_SOURCE_DELETED, TIMELINE_SOURCE_RESTORED,
};
use sqlx::PgConnection;

use crate::store::Store;

/// The timeline kinds that say a source branch is gone.
const DELETIONS: [&str; 5] = [
    TIMELINE_SOURCE_DELETED,
    TIMELINE_BRANCH_DELETED,
    TIMELINE_BRANCH_DELETED_BY_RULE,
    TIMELINE_BRANCH_DELETION_ASKED,
    TIMELINE_BRANCH_DELETION_ASKED_BY_RULE,
];

/// Whether the latest word of the timeline of merge request `m` on its source branch is that it is gone; `$1`
/// binds [`DELETIONS`] and `$2` [`TIMELINE_SOURCE_RESTORED`].
const SHOWN_DELETED: &str = "coalesce((SELECT t.kind <> $2 FROM review.timeline_events t \
     WHERE t.merge_request_id = m.id AND (t.kind = ANY($1) OR t.kind = $2) \
     ORDER BY t.created_at DESC, t.id DESC LIMIT 1), false)";

/// What asks for a check of a source branch, and which requests make it worth one.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum CheckFor {
    /// A push event, which moved the source heads itself: checked for an open or closed request, a mark or a
    /// check already queued.
    Push,
    /// The branch was deleted, brought back, or may have been: checked for a request in any state, and the
    /// branch's head is taken with the answer.
    Existence,
}

/// A queued source check as a worker claimed it. `branch_name` is empty when nobody named the branch.
#[derive(sqlx::FromRow)]
pub(crate) struct SourceCheck {
    pub(crate) repository: String,
    pub(crate) branch: String,
    pub(crate) branch_name: String,
    pub(crate) take_head: bool,
    pub(crate) claim: String,
    pub(crate) attempts: i32,
}

/// An open or closed merge request whose source head moved: `(id, state, target_branch, base_head)`.
pub(crate) type MovedRequest = (String, String, String, String);

impl Store {
    /// Queues a check of `branch`, due now. A check already queued loses its claim, so a worker that asked
    /// lorehub before this call settles nothing and the branch is read again. The caller holds the
    /// repository's lock.
    pub(crate) async fn queue_source_check_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        branch: &str,
        branch_name: &str,
        check: CheckFor,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO review.source_checks (repository, branch, branch_name, take_head) \
             SELECT $1, $2, $3, $4 \
             WHERE EXISTS (SELECT 1 FROM review.merge_requests \
                           WHERE repository = $1 AND source_branch = $2 AND ($4 OR state <> $5)) \
                OR EXISTS (SELECT 1 FROM review.deleted_branches WHERE repository = $1 AND branch = $2) \
                OR EXISTS (SELECT 1 FROM review.source_checks WHERE repository = $1 AND branch = $2) \
             ON CONFLICT (repository, branch) DO UPDATE SET \
                branch_name = coalesce(nullif(EXCLUDED.branch_name, ''), review.source_checks.branch_name), \
                take_head = review.source_checks.take_head OR EXCLUDED.take_head, \
                claim = NULL, attempts = 0, not_before = now(), created_at = now()",
        )
        .bind(repository)
        .bind(branch)
        .bind(branch_name)
        .bind(check == CheckFor::Existence)
        .bind(STATE_MERGED)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Claims the next due check under a new claim token; it is not due again for `lease`.
    pub(crate) async fn claim_source_check(&self, lease: Duration) -> Result<Option<SourceCheck>, sqlx::Error> {
        sqlx::query_as(
            "UPDATE review.source_checks SET not_before = now() + make_interval(secs => $1), \
             attempts = attempts + 1, claim = gen_random_uuid() \
             WHERE (repository, branch) = (SELECT repository, branch FROM review.source_checks \
                 WHERE not_before <= now() ORDER BY not_before, repository, branch LIMIT 1 FOR UPDATE SKIP LOCKED) \
             RETURNING repository, branch, branch_name, take_head, claim::text, attempts",
        )
        .bind(lease.as_secs_f64())
        .fetch_optional(&self.pool)
        .await
    }

    /// Makes a check claimed under `claim` due again after `delay`; false once the claim is gone.
    pub(crate) async fn delay_source_check(&self, check: &SourceCheck, delay: Duration) -> Result<bool, sqlx::Error> {
        let delayed = sqlx::query(
            "UPDATE review.source_checks SET not_before = now() + make_interval(secs => $4) \
             WHERE repository = $1 AND branch = $2 AND claim = $3::uuid",
        )
        .bind(&check.repository)
        .bind(&check.branch)
        .bind(&check.claim)
        .bind(delay.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(delayed.rows_affected() == 1)
    }

    /// Deletes a check claimed under `claim`; false, touching nothing, once the claim is gone.
    pub(crate) async fn delete_source_check(
        &self,
        conn: impl sqlx::PgExecutor<'_>,
        check: &SourceCheck,
    ) -> Result<bool, sqlx::Error> {
        let deleted =
            sqlx::query("DELETE FROM review.source_checks WHERE repository = $1 AND branch = $2 AND claim = $3::uuid")
                .bind(&check.repository)
                .bind(&check.branch)
                .bind(&check.claim)
                .execute(conn)
                .await?;
        Ok(deleted.rows_affected() == 1)
    }

    /// Marks `branch` deleted; a mark that is there keeps its time, and its name unless `name` is set.
    pub(crate) async fn mark_deleted_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        branch: &str,
        name: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO review.deleted_branches (repository, branch, name) VALUES ($1, $2, $3) \
             ON CONFLICT (repository, branch) DO UPDATE SET name = EXCLUDED.name WHERE EXCLUDED.name <> ''",
        )
        .bind(repository)
        .bind(branch)
        .bind(name)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Clears the mark of `branch`; answers whether there was one.
    pub(crate) async fn clear_deleted_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        branch: &str,
    ) -> Result<bool, sqlx::Error> {
        let cleared = sqlx::query("DELETE FROM review.deleted_branches WHERE repository = $1 AND branch = $2")
            .bind(repository)
            .bind(branch)
            .execute(conn)
            .await?;
        Ok(cleared.rows_affected() == 1)
    }

    /// Sets `head` as the source head of every open or closed merge request from `branch` at another head,
    /// counting it as a push does; answers those requests.
    pub(crate) async fn take_source_head_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        branch: &str,
        head: &str,
    ) -> Result<Vec<MovedRequest>, sqlx::Error> {
        sqlx::query_as(
            "UPDATE review.merge_requests SET source_head = $3, source_pushes = source_pushes + 1, \
             updated_at = clock_timestamp() \
             WHERE repository = $1 AND source_branch = $2 AND state <> $4 AND source_head <> $3 \
             RETURNING id::text, state, target_branch, base_head",
        )
        .bind(repository)
        .bind(branch)
        .bind(head)
        .bind(STATE_MERGED)
        .fetch_all(conn)
        .await
    }

    /// Writes [`TIMELINE_SOURCE_DELETED`] on each open merge request from `branch` whose timeline does not show
    /// it gone yet.
    pub(crate) async fn note_source_deleted_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        branch: &str,
    ) -> Result<(), sqlx::Error> {
        let sql = format!(
            "INSERT INTO review.timeline_events (id, merge_request_id, kind) \
             SELECT gen_random_uuid(), m.id, $5 FROM review.merge_requests m \
             WHERE m.repository = $3 AND m.source_branch = $4 AND m.state = $6 AND NOT {SHOWN_DELETED}"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(DELETIONS.as_slice())
            .bind(TIMELINE_SOURCE_RESTORED)
            .bind(repository)
            .bind(branch)
            .bind(TIMELINE_SOURCE_DELETED)
            .bind(STATE_OPEN)
            .execute(conn)
            .await?;
        Ok(())
    }

    /// Writes [`TIMELINE_SOURCE_RESTORED`] at `head` on each merge request from `branch` whose timeline shows it
    /// gone.
    pub(crate) async fn note_source_restored_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        branch: &str,
        head: &str,
    ) -> Result<(), sqlx::Error> {
        let sql = format!(
            "INSERT INTO review.timeline_events (id, merge_request_id, kind, detail) \
             SELECT gen_random_uuid(), m.id, $2, $5 FROM review.merge_requests m \
             WHERE m.repository = $3 AND m.source_branch = $4 AND {SHOWN_DELETED}"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(DELETIONS.as_slice())
            .bind(TIMELINE_SOURCE_RESTORED)
            .bind(repository)
            .bind(branch)
            .bind(head)
            .execute(conn)
            .await?;
        Ok(())
    }

    /// Whether the timeline of merge request `id` shows its source branch gone.
    pub(crate) async fn shown_deleted_tx(&self, conn: &mut PgConnection, id: &str) -> Result<bool, sqlx::Error> {
        let sql = format!("SELECT {SHOWN_DELETED} FROM review.merge_requests m WHERE m.id = $3::uuid");
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(DELETIONS.as_slice())
            .bind(TIMELINE_SOURCE_RESTORED)
            .bind(id)
            .fetch_one(conn)
            .await
    }
}
