//! The statements of the draft auto-open queue (`review.auto_opens`).

use std::time::Duration;

use sqlx::PgConnection;

use crate::store::Store;

/// A queued auto-open as a worker claimed it. `claim` is the token of this claim: a delay or
/// delete under another token touches nothing.
#[derive(sqlx::FromRow)]
pub(crate) struct AutoOpen {
    pub(crate) id: String,
    pub(crate) repository: String,
    pub(crate) source_branch: String,
    pub(crate) pushed_by: String,
    pub(crate) claim: String,
    pub(crate) attempts: i32,
}

/// Inserts an auto-open of `$2` in `$1` pushed by `$3`, none in a purged repository or for a
/// branch a merge request was ever from; ends in its WHERE clause.
macro_rules! insert_auto_open {
    () => {
        "INSERT INTO review.auto_opens (id, repository, source_branch, pushed_by) \
         SELECT gen_random_uuid(), $1, $2, $3 \
         WHERE NOT EXISTS (SELECT 1 FROM review.purged_repositories WHERE repository = $1) \
           AND NOT EXISTS (SELECT 1 FROM review.merge_requests WHERE repository = $1 AND source_branch = $2)"
    };
}

impl Store {
    /// Queues a draft for the new branch `source_branch` pushed by `pushed_by`, under the pusher's
    /// and the repository's locks, unless the pusher or the repository is purged or a merge request
    /// from that branch ever existed; a queued one stays as it is. Answers whether a row was added.
    pub(crate) async fn queue_auto_open_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        source_branch: &str,
        pushed_by: &str,
    ) -> Result<bool, sqlx::Error> {
        if !self.lock_players_tx(conn, &[pushed_by]).await?.is_empty() {
            return Ok(false);
        }
        self.lock_repository_tx(conn, repository).await?;
        let queued = sqlx::query(concat!(insert_auto_open!(), " ON CONFLICT (repository, source_branch) DO NOTHING"))
            .bind(repository)
            .bind(source_branch)
            .bind(pushed_by)
            .execute(conn)
            .await?;
        Ok(queued.rows_affected() == 1)
    }

    /// Records the new branch `branch`, created with no known pusher, as awaiting its first push,
    /// under the repository's lock, unless the repository is purged; a recorded one stays as it is.
    pub(crate) async fn await_first_push_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        branch: &str,
    ) -> Result<bool, sqlx::Error> {
        self.lock_repository_tx(conn, repository).await?;
        let recorded = sqlx::query(
            "INSERT INTO review.awaiting_pushes (repository, branch) SELECT $1, $2 \
             WHERE NOT EXISTS (SELECT 1 FROM review.purged_repositories WHERE repository = $1) \
             ON CONFLICT (repository, branch) DO NOTHING",
        )
        .bind(repository)
        .bind(branch)
        .execute(conn)
        .await?;
        Ok(recorded.rows_affected() == 1)
    }

    /// A push of `branch`: when the branch awaits its first push, removes that record and, when the
    /// push names a pusher, queues a draft as [`Store::queue_auto_open_tx`] does, under the same
    /// locks. Answers whether a row was queued.
    pub(crate) async fn first_push_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        branch: &str,
        pushed_by: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let awaited: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM review.awaiting_pushes WHERE repository = $1 AND branch = $2)",
        )
        .bind(repository)
        .bind(branch)
        .fetch_one(&mut *conn)
        .await?;
        if !awaited {
            return Ok(false);
        }
        let pusher = match pushed_by {
            Some(pusher) if self.lock_players_tx(conn, &[pusher]).await?.is_empty() => Some(pusher),
            _ => None,
        };
        self.lock_repository_tx(conn, repository).await?;
        // A data-modifying WITH runs to completion whether or not the INSERT adds a row.
        let queued = sqlx::query(concat!(
            "WITH awaited AS (DELETE FROM review.awaiting_pushes WHERE repository = $1 AND branch = $2 RETURNING 1) ",
            insert_auto_open!(),
            " AND $3::text IS NOT NULL AND EXISTS (SELECT 1 FROM awaited) ON CONFLICT (repository, source_branch) DO NOTHING"
        ))
        .bind(repository)
        .bind(branch)
        .bind(pusher)
        .execute(conn)
        .await?;
        Ok(queued.rows_affected() == 1)
    }

    /// Deletes the branches awaiting their first push since longer than `max_age` ago.
    pub(crate) async fn drop_stale_awaiting_pushes(&self, max_age: Duration) -> Result<u64, sqlx::Error> {
        let dropped = sqlx::query("DELETE FROM review.awaiting_pushes WHERE created_at < now() - make_interval(secs => $1)")
            .bind(max_age.as_secs_f64())
            .execute(&self.pool)
            .await?;
        Ok(dropped.rows_affected())
    }

    /// Whether any merge request, in any state, is from `source_branch`.
    pub(crate) async fn ever_opened_from_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        source_branch: &str,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM review.merge_requests WHERE repository = $1 AND source_branch = $2)",
        )
        .bind(repository)
        .bind(source_branch)
        .fetch_one(conn)
        .await
    }

    /// Claims the next due auto-open under a new claim token; it is not due again for `lease`.
    pub(crate) async fn claim_auto_open(&self, lease: Duration) -> Result<Option<AutoOpen>, sqlx::Error> {
        sqlx::query_as(
            "UPDATE review.auto_opens SET not_before = now() + make_interval(secs => $1), \
             attempts = attempts + 1, claim = gen_random_uuid() \
             WHERE id = (SELECT id FROM review.auto_opens WHERE not_before <= now() \
                         ORDER BY not_before, id LIMIT 1 FOR UPDATE SKIP LOCKED) \
             RETURNING id::text, repository, source_branch, pushed_by, claim::text, attempts",
        )
        .bind(lease.as_secs_f64())
        .fetch_optional(&self.pool)
        .await
    }

    /// Makes an auto-open claimed under `claim` due again after `delay`; false, touching nothing,
    /// once another claim took the row or it is gone.
    pub(crate) async fn delay_auto_open(&self, id: &str, claim: &str, delay: Duration) -> Result<bool, sqlx::Error> {
        let delayed = sqlx::query(
            "UPDATE review.auto_opens SET not_before = now() + make_interval(secs => $3) \
             WHERE id = $1::uuid AND claim = $2::uuid",
        )
        .bind(id)
        .bind(claim)
        .bind(delay.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(delayed.rows_affected() == 1)
    }

    /// Deletes an auto-open claimed under `claim`; false, touching nothing, once another claim took
    /// the row or it is gone.
    pub(crate) async fn delete_auto_open(
        &self,
        conn: impl sqlx::PgExecutor<'_>,
        id: &str,
        claim: &str,
    ) -> Result<bool, sqlx::Error> {
        let deleted = sqlx::query("DELETE FROM review.auto_opens WHERE id = $1::uuid AND claim = $2::uuid")
            .bind(id)
            .bind(claim)
            .execute(conn)
            .await?;
        Ok(deleted.rows_affected() == 1)
    }

    /// Deletes the auto-opens queued longer than `max_age` ago; answers each one's repository,
    /// source branch and attempts.
    pub(crate) async fn drop_stale_auto_opens(&self, max_age: Duration) -> Result<Vec<(String, String, i32)>, sqlx::Error> {
        sqlx::query_as(
            "DELETE FROM review.auto_opens WHERE created_at < now() - make_interval(secs => $1) \
             RETURNING repository, source_branch, attempts",
        )
        .bind(max_age.as_secs_f64())
        .fetch_all(&self.pool)
        .await
    }
}
