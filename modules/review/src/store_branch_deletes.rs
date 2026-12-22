//! The statements of the branch-deletion queue (`review.branch_deletes`) and the read of merged source branches.

use std::time::Duration;

use reviewapi::{MergeRequest, MergedSource, STATE_MERGED, STATE_OPEN};
use sqlx::PgConnection;

use crate::store::{merge_request, rfc3339, Store, MR_COLUMNS};

/// One wanted deletion of a merged request's source branch. A user's row is written, claimed, before lorehub is
/// asked, so an answer that is lost is still followed up; the rule's row is written by the merge.
#[derive(Clone, sqlx::FromRow)]
pub(crate) struct BranchDelete {
    pub(crate) id: String,
    pub(crate) merge_request_id: String,
    pub(crate) repository: String,
    pub(crate) by_rule: bool,
    /// Who asked; `None` for the rule, and once that account is purged.
    pub(crate) requested_by: Option<String>,
    pub(crate) requested_handle: String,
    pub(crate) claim: Option<String>,
    pub(crate) attempts: i32,
    /// lorehub was asked to delete the branch for this row, or was about to be, before it was read.
    pub(crate) asked: bool,
    /// Queued longer ago than the worker keeps asking.
    pub(crate) stale: bool,
}

const COLUMNS: &str = "id::text, merge_request_id::text, repository, by_rule, requested_by, requested_handle, \
     claim::text, attempts, asked, created_at < now() - make_interval(secs => $1) AS stale";

impl Store {
    pub(crate) async fn merge_requests(&self, ids: &[String]) -> Result<Vec<MergeRequest>, sqlx::Error> {
        let sql = format!(
            "SELECT {} FROM review.merge_requests WHERE id = ANY($1::uuid[])",
            *MR_COLUMNS
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ids)
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(merge_request).collect()
    }

    /// The number of an open merge request other than `except` with `branch` as its source or target.
    pub(crate) async fn open_request_using(
        &self,
        conn: impl sqlx::PgExecutor<'_>,
        repository: &str,
        branch: &str,
        except: &str,
    ) -> Result<Option<i64>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT min(number) FROM review.merge_requests \
             WHERE repository = $1 AND state = $4 AND (source_branch = $2 OR target_branch = $2) AND id <> $3::uuid",
        )
        .bind(repository)
        .bind(branch)
        .bind(except)
        .bind(STATE_OPEN)
        .fetch_one(conn)
        .await
    }

    /// Records that `user` asked for the deletion, claimed for `lease`: due for the worker only when the call
    /// about to be made brings no answer.
    pub(crate) async fn insert_branch_delete_tx(
        &self,
        conn: &mut PgConnection,
        merge_request: &MergeRequest,
        user: &str,
        handle: &str,
        lease: Duration,
    ) -> Result<BranchDelete, sqlx::Error> {
        let sql = format!(
            "INSERT INTO review.branch_deletes \
             (id, merge_request_id, repository, by_rule, requested_by, requested_handle, claim, attempts, asked, not_before) \
             VALUES (gen_random_uuid(), $2::uuid, $3, false, $4, $5, gen_random_uuid(), 1, true, \
                     now() + make_interval(secs => $1)) \
             RETURNING {COLUMNS}"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(lease.as_secs_f64())
            .bind(&merge_request.id)
            .bind(&merge_request.repository)
            .bind(user)
            .bind(handle)
            .fetch_one(conn)
            .await
    }

    /// Queues a deletion by the rule for each of the just merged `ids` whose repository has it on.
    pub(crate) async fn queue_rule_deletes_tx(
        &self,
        conn: &mut PgConnection,
        ids: &[String],
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO review.branch_deletes (id, merge_request_id, repository, by_rule) \
             SELECT gen_random_uuid(), m.id, m.repository, true FROM review.merge_requests m \
             JOIN review.branch_cleanup c ON c.repository = m.repository AND c.enabled \
             WHERE m.id = ANY($1::uuid[])",
        )
        .bind(ids)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Claims the next due deletion under a new claim token; it is not due again for `lease`. `stale` tells one
    /// queued longer than `max_age` ago.
    pub(crate) async fn claim_branch_delete(
        &self,
        lease: Duration,
        max_age: Duration,
    ) -> Result<Option<BranchDelete>, sqlx::Error> {
        let sql = format!(
            "UPDATE review.branch_deletes SET not_before = now() + make_interval(secs => $2), \
             attempts = attempts + 1, claim = gen_random_uuid() \
             WHERE id = (SELECT id FROM review.branch_deletes WHERE not_before <= now() \
                         ORDER BY not_before, id LIMIT 1 FOR UPDATE SKIP LOCKED) \
             RETURNING {COLUMNS}"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(max_age.as_secs_f64())
            .bind(lease.as_secs_f64())
            .fetch_optional(&self.pool)
            .await
    }

    /// Makes a claimed deletion due again after `delay`; false once another claim took it or it is gone.
    pub(crate) async fn delay_branch_delete(&self, row: &BranchDelete, delay: Duration) -> Result<bool, sqlx::Error> {
        let delayed = sqlx::query(
            "UPDATE review.branch_deletes SET not_before = now() + make_interval(secs => $3) \
             WHERE id = $1::uuid AND claim = $2::uuid",
        )
        .bind(&row.id)
        .bind(&row.claim)
        .bind(delay.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(delayed.rows_affected() == 1)
    }

    /// Records that lorehub is asked for a claimed deletion now, and renews its claim for `lease`; false once
    /// another claim took it or it is gone.
    pub(crate) async fn mark_asked_tx(
        &self,
        conn: &mut PgConnection,
        row: &BranchDelete,
        lease: Duration,
    ) -> Result<bool, sqlx::Error> {
        let marked = sqlx::query(
            "UPDATE review.branch_deletes SET asked = true, not_before = now() + make_interval(secs => $3) \
             WHERE id = $1::uuid AND claim = $2::uuid",
        )
        .bind(&row.id)
        .bind(&row.claim)
        .bind(lease.as_secs_f64())
        .execute(conn)
        .await?;
        Ok(marked.rows_affected() == 1)
    }

    /// Deletes a claimed row; false, touching nothing, once another claim took it or it is gone.
    pub(crate) async fn drop_branch_delete(
        &self,
        conn: impl sqlx::PgExecutor<'_>,
        row: &BranchDelete,
    ) -> Result<bool, sqlx::Error> {
        let deleted = sqlx::query("DELETE FROM review.branch_deletes WHERE id = $1::uuid AND claim = $2::uuid")
            .bind(&row.id)
            .bind(&row.claim)
            .execute(conn)
            .await?;
        Ok(deleted.rows_affected() == 1)
    }

    /// Who asked for a deletion of merge request `id` that is not settled.
    pub(crate) async fn delete_requesters_tx(
        &self,
        conn: &mut PgConnection,
        id: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT DISTINCT requested_by FROM review.branch_deletes \
             WHERE merge_request_id = $1::uuid AND requested_by IS NOT NULL",
        )
        .bind(id)
        .fetch_all(conn)
        .await
    }

    /// Deletes the rows of merge request `id` lorehub was asked for, oldest first, except one of a user
    /// not in `users`, whose lock the caller does not hold.
    pub(crate) async fn take_branch_deletes_tx(
        &self,
        conn: &mut PgConnection,
        id: &str,
        users: &[String],
    ) -> Result<Vec<BranchDelete>, sqlx::Error> {
        let sql = format!(
            "WITH taken AS (DELETE FROM review.branch_deletes \
                 WHERE merge_request_id = $2::uuid AND asked \
                   AND (requested_by IS NULL OR requested_by = ANY($3)) RETURNING *) \
             SELECT {COLUMNS} FROM taken ORDER BY created_at, id"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(0f64)
            .bind(id)
            .bind(users)
            .fetch_all(conn)
            .await
    }

    /// The latest merged request from each of `branches`, with an open request that uses the branch.
    pub(crate) async fn merged_by_source(
        &self,
        repository: &str,
        branches: &[String],
    ) -> Result<Vec<MergedSource>, sqlx::Error> {
        let sql = format!(
            "SELECT b.branch, m.id::text, m.number, m.source_head, {}, \
                    coalesce((SELECT min(o.number) FROM review.merge_requests o \
                              WHERE o.repository = $1 AND o.state = $4 \
                                AND (o.source_branch = b.branch OR o.target_branch = b.branch)), 0) \
             FROM unnest($2::text[]) WITH ORDINALITY AS b(branch, ord) \
             CROSS JOIN LATERAL (SELECT * FROM review.merge_requests s \
                 WHERE s.repository = $1 AND s.source_branch = b.branch AND s.state = $3 \
                 ORDER BY s.merged_at DESC, s.id DESC LIMIT 1) m \
             ORDER BY b.ord",
            rfc3339("m.merged_at")
        );
        let rows: Vec<(String, String, i64, String, String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(repository)
            .bind(branches)
            .bind(STATE_MERGED)
            .bind(STATE_OPEN)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(
                |(branch, merge_request_id, number, source_head, merged_at, in_use_by)| MergedSource {
                    branch,
                    merge_request_id,
                    number,
                    source_head,
                    merged_at,
                    in_use_by,
                },
            )
            .collect())
    }
}
