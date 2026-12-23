//! The statements of the merge-check queue (`review.merge_checks`) and merge tracking.

use std::time::Duration;

use reviewapi::{MergeRequest, STATE_CLOSED, STATE_MERGED, STATE_OPEN};
use sqlx::PgConnection;

use crate::merged::{Found, Merger};
use crate::store::{merge_request, Store, MR_COLUMNS};

/// A queued merge check as a worker claimed it; `previous_head` is where the walk stops. With a
/// `merge_request_id` it is a source re-check of that merge request instead, which sets the source
/// head lorehub reports only while the request's push counter is still `expected_pushes`, the count
/// `create` stored. `claim` is the token of this claim: a delay or delete under another token
/// touches nothing.
#[derive(sqlx::FromRow)]
pub(crate) struct MergeCheck {
    pub(crate) id: String,
    pub(crate) repository: String,
    pub(crate) target_branch: String,
    pub(crate) previous_head: String,
    pub(crate) head: String,
    pub(crate) merge_request_id: Option<String>,
    pub(crate) expected_pushes: Option<i64>,
    pub(crate) claim: String,
    pub(crate) attempts: i32,
    /// The pusher of a target push row; `None` on a source push or source re-check row.
    pub(crate) pushed_by: Option<String>,
}

impl Store {
    /// Queues a check of which open merge requests into `target_branch` its history holds, walked from
    /// `head` back to `stop_at`; an empty `head` is the head lorehub reports at check time. `pushed_by` is
    /// the pusher of a target push, credited with the merges the check finds; `None` otherwise.
    pub(crate) async fn queue_merge_check_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        target_branch: &str,
        stop_at: &str,
        head: &str,
        pushed_by: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO review.merge_checks (id, repository, target_branch, previous_head, head, pushed_by) \
             VALUES (gen_random_uuid(), $1, $2, $3, $4, $5)",
        )
        .bind(repository)
        .bind(target_branch)
        .bind(stop_at)
        .bind(head)
        .bind(pushed_by)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Queues a source re-check of `merge_request`, which holds the source head `create` read before
    /// its transaction; the row stores the request's push counter as `create` saw it.
    pub(crate) async fn queue_source_recheck_tx(
        &self,
        conn: &mut PgConnection,
        merge_request: &MergeRequest,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO review.merge_checks \
             (id, repository, target_branch, previous_head, head, merge_request_id, expected_pushes) \
             SELECT gen_random_uuid(), repository, target_branch, '', '', id, source_pushes \
             FROM review.merge_requests WHERE id = $1::uuid",
        )
        .bind(&merge_request.id)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Sets `head` as the source head of merge request `id` only while its push counter is still
    /// `expected` and it is not merged, so a push delivery since `create`, even one that moved the head
    /// back to the head `create` stored, is never overwritten by an older read; answers whether it moved.
    pub(crate) async fn recheck_source_tx(
        &self,
        conn: &mut PgConnection,
        id: &str,
        expected: i64,
        head: &str,
    ) -> Result<bool, sqlx::Error> {
        let moved = sqlx::query(
            "UPDATE review.merge_requests SET source_head = $3, source_pushes = source_pushes + 1, \
             updated_at = clock_timestamp() \
             WHERE id = $1::uuid AND source_pushes = $2 AND source_head <> $3 AND state <> $4",
        )
        .bind(id)
        .bind(expected)
        .bind(head)
        .bind(STATE_MERGED)
        .execute(conn)
        .await?;
        Ok(moved.rows_affected() == 1)
    }

    /// A push of `branch`: every open or closed merge request from it takes `head` as its source head
    /// and counts the push (a merged one never moves) and each open one queues a check of its target
    /// from its base head; a branch some open merge request targets queues a check of this push, the
    /// only row that carries `pushed_by`. Nothing in a purged repository.
    pub(crate) async fn track_push_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        branch: &str,
        previous_head: &str,
        head: &str,
        pushed_by: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        let actor_id = match pushed_by.filter(|p| !p.is_empty()) {
            Some(pusher) if self.lock_users_tx(conn, &[pusher]).await?.is_empty() => Some(pusher),
            _ => None,
        };
        self.lock_repository_tx(conn, repository).await?;
        if self.repository_purged_tx(conn, repository).await? {
            return Ok(());
        }
        let moved: Vec<(String, String, String, String)> = sqlx::query_as(
            "UPDATE review.merge_requests SET source_head = $3, source_pushes = source_pushes + 1, \
             updated_at = clock_timestamp() \
             WHERE repository = $1 AND source_branch = $2 AND state <> $4 \
             RETURNING id::text, state, target_branch, base_head",
        )
        .bind(repository)
        .bind(branch)
        .bind(head)
        .bind(STATE_MERGED)
        .fetch_all(&mut *conn)
        .await?;
        let mut open_ids = Vec::new();
        for (mr_id, state, target_branch, base_head) in &moved {
            if state == STATE_OPEN {
                self.queue_merge_check_tx(conn, repository, target_branch, base_head, "", None)
                    .await?;
                open_ids.push(mr_id.as_str());
            }
        }
        if !open_ids.is_empty() {
            self.insert_timeline_pushed_tx(conn, &open_ids, actor_id, head).await?;
        }
        let targeted: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM review.merge_requests \
             WHERE repository = $1 AND target_branch = $2 AND state = $3)",
        )
        .bind(repository)
        .bind(branch)
        .bind(STATE_OPEN)
        .fetch_one(&mut *conn)
        .await?;
        if targeted {
            self.queue_merge_check_tx(conn, repository, branch, previous_head, head, pushed_by)
                .await?;
        }
        Ok(())
    }

    /// Claims the next due check under a new claim token: it is not due again for `lease`, so another
    /// worker skips it until the lease runs out.
    pub(crate) async fn claim_merge_check(&self, lease: Duration) -> Result<Option<MergeCheck>, sqlx::Error> {
        sqlx::query_as(
            "UPDATE review.merge_checks SET not_before = now() + make_interval(secs => $1), \
             attempts = attempts + 1, claim = gen_random_uuid() \
             WHERE id = (SELECT id FROM review.merge_checks WHERE not_before <= now() \
                         ORDER BY not_before, id LIMIT 1 FOR UPDATE SKIP LOCKED) \
             RETURNING id::text, repository, target_branch, previous_head, head, merge_request_id::text, \
             expected_pushes, claim::text, attempts, pushed_by",
        )
        .bind(lease.as_secs_f64())
        .fetch_optional(&self.pool)
        .await
    }

    /// Makes a check claimed under `claim` due again after `delay` (a lease renewal or a backoff);
    /// answers false, touching nothing, once another claim took the row or it is gone.
    pub(crate) async fn delay_merge_check(&self, id: &str, claim: &str, delay: Duration) -> Result<bool, sqlx::Error> {
        let delayed = sqlx::query(
            "UPDATE review.merge_checks SET not_before = now() + make_interval(secs => $3) \
             WHERE id = $1::uuid AND claim = $2::uuid",
        )
        .bind(id)
        .bind(claim)
        .bind(delay.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(delayed.rows_affected() == 1)
    }

    /// Deletes a check claimed under `claim`; answers false, touching nothing, once another claim
    /// took the row or it is gone.
    pub(crate) async fn delete_merge_check(
        &self,
        conn: impl sqlx::PgExecutor<'_>,
        id: &str,
        claim: &str,
    ) -> Result<bool, sqlx::Error> {
        let deleted = sqlx::query("DELETE FROM review.merge_checks WHERE id = $1::uuid AND claim = $2::uuid")
            .bind(id)
            .bind(claim)
            .execute(conn)
            .await?;
        Ok(deleted.rows_affected() == 1)
    }

    /// Deletes the checks queued longer than `max_age` ago; answers each one's repository, target and
    /// attempts.
    pub(crate) async fn drop_stale_merge_checks(
        &self,
        max_age: Duration,
    ) -> Result<Vec<(String, String, i32)>, sqlx::Error> {
        sqlx::query_as(
            "DELETE FROM review.merge_checks WHERE created_at < now() - make_interval(secs => $1) \
             RETURNING repository, target_branch, attempts",
        )
        .bind(max_age.as_secs_f64())
        .fetch_all(&self.pool)
        .await
    }

    /// The distinct source heads of the open merge requests into `target_branch`, in byte order.
    pub(crate) async fn open_source_heads(
        &self,
        repository: &str,
        target_branch: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT DISTINCT source_head COLLATE \"C\" FROM review.merge_requests \
             WHERE repository = $1 AND target_branch = $2 AND state = $3 ORDER BY 1",
        )
        .bind(repository)
        .bind(target_branch)
        .bind(STATE_OPEN)
        .fetch_all(&self.pool)
        .await
    }

    /// Marks the open merge requests into `target_branch` that `found` tells merged, crediting `merger`, and a
    /// closed one whose attempt landed. One named by its id takes the source head it was merged at.
    pub(crate) async fn mark_merged_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        target_branch: &str,
        found: &[Found<'_>],
        merger: &Merger,
    ) -> Result<Vec<MergeRequest>, sqlx::Error> {
        if found.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<Option<&str>> = found.iter().map(|f| f.merge_request).collect();
        let heads: Vec<&str> = found.iter().map(|f| f.source_head).collect();
        let merge_revisions: Vec<&str> = found.iter().map(|f| f.merge_revision).collect();
        let landed: Vec<bool> = found.iter().map(|f| f.landed).collect();
        let sql = format!(
            "UPDATE review.merge_requests SET state = $5, merged_at = clock_timestamp(), updated_at = clock_timestamp(), \
             merged_by_id = $7, merged_by_handle = $8, merge_revision = m.matched_rev, source_head = m.matched_head \
             FROM unnest($3::text[], $4::text[], $9::uuid[], $10::bool[]) \
                    AS m(matched_head, matched_rev, matched_id, matched_landed) \
             WHERE repository = $1 AND target_branch = $2 AND (state = $6 OR (state = $11 AND m.matched_landed)) \
               AND (id = m.matched_id OR (m.matched_id IS NULL AND source_head = m.matched_head)) \
             RETURNING {}",
            *MR_COLUMNS
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(repository)
            .bind(target_branch)
            .bind(&heads)
            .bind(&merge_revisions)
            .bind(STATE_MERGED)
            .bind(STATE_OPEN)
            .bind(&merger.id)
            .bind(&merger.handle)
            .bind(&ids)
            .bind(&landed)
            .bind(STATE_CLOSED)
            .fetch_all(&mut *conn)
            .await?;
        let marked: Vec<MergeRequest> = rows.iter().map(merge_request).collect::<Result<Vec<_>, _>>()?;
        if !marked.is_empty() {
            self.insert_timeline_merged_tx(conn, &marked, merger.id.as_deref(), &merger.handle)
                .await?;
        }
        Ok(marked)
    }
}
