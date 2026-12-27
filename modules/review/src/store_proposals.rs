//! The statements of the changes proposed on a new branch (`review.branch_changes`).

use std::time::Duration;

use sqlx::PgConnection;

use crate::store::Store;

/// A change on a new branch, from the commit before anything is built to its merge request.
#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct BranchChange {
    pub(crate) repository: String,
    pub(crate) branch: String,
    /// `open`, `opened` or `refused`.
    pub(crate) state: String,
    /// Why it was refused, else empty.
    pub(crate) reason: String,
    pub(crate) person_id: String,
    pub(crate) person_handle: String,
    pub(crate) name: String,
    pub(crate) start_revision: String,
    pub(crate) target_branch: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) digest: String,
    /// The built revision, empty until one is about to be pushed.
    pub(crate) revision: String,
    pub(crate) merge_request_id: Option<String>,
    pub(crate) number: Option<i64>,
    /// A call holds it.
    pub(crate) claimed: bool,
    /// No push of `revision` could still land when this was read.
    pub(crate) waited_out: bool,
    /// Its age in seconds.
    pub(crate) age_secs: f64,
    /// Read failures of the worker in a row.
    pub(crate) failures: i32,
}

/// What a change is inserted with.
pub(crate) struct NewBranchChange<'a> {
    pub(crate) repository: &'a str,
    pub(crate) branch: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) person_id: &'a str,
    pub(crate) person_handle: &'a str,
    pub(crate) name: &'a str,
    pub(crate) parent_branch: &'a str,
    pub(crate) start_revision: &'a str,
    pub(crate) target_branch: &'a str,
    pub(crate) title: &'a str,
    pub(crate) description: &'a str,
    pub(crate) digest: &'a str,
}

/// `$1` is the seconds after `start_by` in which a push may still land.
const COLUMNS: &str = "c.repository, c.branch, c.state, c.reason, c.person_id, c.person_handle, c.name, \
     c.start_revision, c.target_branch, c.title, c.description, c.digest, c.revision, c.merge_request_id::text, \
     m.number, coalesce(c.claimed_until > clock_timestamp(), false) AS claimed, \
     coalesce(c.start_by + make_interval(secs => $1) <= clock_timestamp(), true) AS waited_out, \
     extract(epoch FROM clock_timestamp() - c.created_at)::float8 AS age_secs, c.failures";

impl Store {
    pub(crate) async fn branch_change(
        &self,
        repository: &str,
        branch: &str,
        lands_within: Duration,
    ) -> Result<Option<BranchChange>, sqlx::Error> {
        let sql = format!(
            "SELECT {COLUMNS} FROM review.branch_changes c LEFT JOIN review.merge_requests m ON m.id = c.merge_request_id \
             WHERE c.repository = $2 AND c.branch = $3"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(lands_within.as_secs_f64())
            .bind(repository)
            .bind(branch)
            .fetch_optional(&self.pool)
            .await
    }

    /// The change of that branch under its row lock, `new` when there was none.
    pub(crate) async fn insert_or_lock_change_tx(
        &self,
        conn: &mut PgConnection,
        new: &NewBranchChange<'_>,
        lands_within: Duration,
    ) -> Result<BranchChange, sqlx::Error> {
        sqlx::query(
            "INSERT INTO review.branch_changes (repository, branch, kind, person_id, person_handle, name, parent_branch, \
                 start_revision, target_branch, title, description, digest) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) ON CONFLICT (repository, branch) DO NOTHING",
        )
        .bind(new.repository)
        .bind(new.branch)
        .bind(new.kind)
        .bind(new.person_id)
        .bind(new.person_handle)
        .bind(new.name)
        .bind(new.parent_branch)
        .bind(new.start_revision)
        .bind(new.target_branch)
        .bind(new.title)
        .bind(new.description)
        .bind(new.digest)
        .execute(&mut *conn)
        .await?;
        let sql = format!(
            "SELECT {COLUMNS} FROM review.branch_changes c LEFT JOIN review.merge_requests m ON m.id = c.merge_request_id \
             WHERE c.repository = $2 AND c.branch = $3 FOR UPDATE OF c"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(lands_within.as_secs_f64())
            .bind(new.repository)
            .bind(new.branch)
            .fetch_one(conn)
            .await
    }

    /// Gives the change to one call for `lease` and answers its claim. One without a revision is dropped at the
    /// earliest after `keep`.
    pub(crate) async fn claim_change_tx(
        &self,
        conn: &mut PgConnection,
        change: &BranchChange,
        lease: Duration,
        keep: Duration,
    ) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(
            "UPDATE review.branch_changes SET claim = gen_random_uuid(), \
                 claimed_until = clock_timestamp() + make_interval(secs => $3), \
                 not_before = CASE WHEN revision = '' THEN clock_timestamp() + make_interval(secs => $4) \
                                   ELSE not_before END \
             WHERE repository = $1 AND branch = $2 RETURNING claim::text",
        )
        .bind(&change.repository)
        .bind(&change.branch)
        .bind(lease.as_secs_f64())
        .bind(keep.as_secs_f64())
        .fetch_one(conn)
        .await
    }

    pub(crate) async fn release_change(&self, change: &BranchChange, claim: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE review.branch_changes SET claim = NULL, claimed_until = NULL \
             WHERE repository = $1 AND branch = $2 AND claim = $3::uuid",
        )
        .bind(&change.repository)
        .bind(&change.branch)
        .bind(claim)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Keeps `revision` before it is pushed, and that the push starts within `start_within`. Answers that deadline in
    /// milliseconds of Unix time by the database's clock; `None`, touching nothing, once the claim is lost, the change
    /// is settled or it has another revision.
    pub(crate) async fn send_change(
        &self,
        change: &BranchChange,
        claim: &str,
        revision: &str,
        start_within: Duration,
        first_look: Duration,
    ) -> Result<Option<i64>, sqlx::Error> {
        sqlx::query_scalar(
            "UPDATE review.branch_changes SET revision = $4, failures = 0, \
                 start_by = clock_timestamp() + make_interval(secs => $5), \
                 not_before = clock_timestamp() + make_interval(secs => $6) \
             WHERE repository = $1 AND branch = $2 AND claim = $3::uuid AND state = 'open' AND revision IN ('', $4) \
             RETURNING (extract(epoch FROM start_by) * 1000)::bigint",
        )
        .bind(&change.repository)
        .bind(&change.branch)
        .bind(claim)
        .bind(revision)
        .bind(start_within.as_secs_f64())
        .bind(first_look.as_secs_f64())
        .fetch_optional(&self.pool)
        .await
    }

    /// Keeps the revision loreserver holds instead of the pushed one.
    pub(crate) async fn change_landed_as(&self, change: &BranchChange, landed: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE review.branch_changes SET revision = $4 \
             WHERE repository = $1 AND branch = $2 AND state = 'open' AND revision = $3",
        )
        .bind(&change.repository)
        .bind(&change.branch)
        .bind(&change.revision)
        .bind(landed)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Locks the change; whether it is open and has `revision`.
    pub(crate) async fn lock_open_change_tx(
        &self,
        conn: &mut PgConnection,
        change: &BranchChange,
        revision: &str,
    ) -> Result<bool, sqlx::Error> {
        let open: Option<bool> = sqlx::query_scalar(
            "SELECT state = 'open' AND revision = $3 FROM review.branch_changes \
             WHERE repository = $1 AND branch = $2 FOR UPDATE",
        )
        .bind(&change.repository)
        .bind(&change.branch)
        .bind(revision)
        .fetch_optional(conn)
        .await?;
        Ok(open.unwrap_or(false))
    }

    /// The open merge request between two branches, by id and number.
    pub(crate) async fn open_between_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        source: &str,
        target: &str,
    ) -> Result<Option<(String, i64)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id::text, number FROM review.merge_requests \
             WHERE repository = $1 AND source_branch = $2 AND target_branch = $3 AND state = 'open'",
        )
        .bind(repository)
        .bind(source)
        .bind(target)
        .fetch_optional(conn)
        .await
    }

    pub(crate) async fn change_opened_tx(
        &self,
        conn: &mut PgConnection,
        change: &BranchChange,
        merge_request_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE review.branch_changes SET state = 'opened', merge_request_id = $3::uuid, title = '', \
                 description = '', claim = NULL, claimed_until = NULL, settled_at = clock_timestamp() \
             WHERE repository = $1 AND branch = $2",
        )
        .bind(&change.repository)
        .bind(&change.branch)
        .bind(merge_request_id)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Ends an open change that has `revision` as refused for `reason`, under `claim` when one is given; false,
    /// touching nothing, when it is not that any more.
    pub(crate) async fn refuse_change(
        &self,
        change: &BranchChange,
        revision: &str,
        claim: Option<&str>,
        reason: &str,
    ) -> Result<bool, sqlx::Error> {
        let refused = sqlx::query(
            "UPDATE review.branch_changes SET state = 'refused', reason = $5, title = '', description = '', \
                 claim = NULL, claimed_until = NULL, settled_at = clock_timestamp() \
             WHERE repository = $1 AND branch = $2 AND state = 'open' AND revision = $3 \
               AND ($4::uuid IS NULL OR claim = $4::uuid)",
        )
        .bind(&change.repository)
        .bind(&change.branch)
        .bind(revision)
        .bind(claim)
        .bind(reason)
        .execute(&self.pool)
        .await?;
        Ok(refused.rows_affected() == 1)
    }

    /// Ends an open change with a push as refused for `reason`, unless a call holds it or its push may still land; whether
    /// it did.
    pub(crate) async fn give_up_change(
        &self,
        change: &BranchChange,
        lands_within: Duration,
        reason: &str,
    ) -> Result<bool, sqlx::Error> {
        let ended = sqlx::query(
            "UPDATE review.branch_changes SET state = 'refused', reason = $5, title = '', description = '', \
                 claim = NULL, claimed_until = NULL, settled_at = clock_timestamp() \
             WHERE repository = $1 AND branch = $2 AND revision = $3 AND state = 'open' \
               AND start_by + make_interval(secs => $4) <= clock_timestamp() \
               AND (claimed_until IS NULL OR claimed_until <= clock_timestamp())",
        )
        .bind(&change.repository)
        .bind(&change.branch)
        .bind(&change.revision)
        .bind(lands_within.as_secs_f64())
        .bind(reason)
        .execute(&self.pool)
        .await?;
        Ok(ended.rows_affected() == 1)
    }

    /// Deletes a change nothing was pushed for, under its claim.
    pub(crate) async fn forget_change(&self, change: &BranchChange, claim: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "DELETE FROM review.branch_changes \
             WHERE repository = $1 AND branch = $2 AND claim = $3::uuid AND state = 'open' AND revision = ''",
        )
        .bind(&change.repository)
        .bind(&change.branch)
        .bind(claim)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Whether a merge request is still to come for `branch` from the change it was created for.
    pub(crate) async fn change_open_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        branch: &str,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM review.branch_changes WHERE repository = $1 AND branch = $2 AND state = 'open')",
        )
        .bind(repository)
        .bind(branch)
        .fetch_one(conn)
        .await
    }

    /// Deletes the changes no push was ever sent for that no call took up in time, and those settled longer than
    /// `max_age` ago; answers how many of each.
    pub(crate) async fn drop_old_changes(&self, max_age: Duration) -> Result<(u64, u64), sqlx::Error> {
        let unsent = sqlx::query(
            "DELETE FROM review.branch_changes WHERE state = 'open' AND revision = '' \
                 AND not_before <= clock_timestamp() \
                 AND (claimed_until IS NULL OR claimed_until <= clock_timestamp())",
        )
        .execute(&self.pool)
        .await?;
        let settled = sqlx::query(
            "DELETE FROM review.branch_changes WHERE settled_at < clock_timestamp() - make_interval(secs => $1)",
        )
        .bind(max_age.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok((unsent.rows_affected(), settled.rows_affected()))
    }

    /// The next open change with a push that is due for the worker, not due again for `lease`.
    pub(crate) async fn next_sent_change(
        &self,
        lands_within: Duration,
        lease: Duration,
    ) -> Result<Option<BranchChange>, sqlx::Error> {
        let sql = format!(
            "WITH c AS (UPDATE review.branch_changes SET not_before = clock_timestamp() + make_interval(secs => $2) \
                 WHERE (repository, branch) = (SELECT repository, branch FROM review.branch_changes w \
                     WHERE state = 'open' AND revision <> '' AND not_before <= clock_timestamp() \
                       AND NOT EXISTS (SELECT 1 FROM review.purged_repositories p WHERE p.repository = w.repository) \
                     ORDER BY not_before LIMIT 1 FOR UPDATE SKIP LOCKED) RETURNING *) \
             SELECT {COLUMNS} FROM c LEFT JOIN review.merge_requests m ON m.id = c.merge_request_id"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(lands_within.as_secs_f64())
            .bind(lease.as_secs_f64())
            .fetch_optional(&self.pool)
            .await
    }

    /// Makes a change due for the worker again after `delay`.
    pub(crate) async fn delay_change(
        &self,
        change: &BranchChange,
        failures: i32,
        delay: Duration,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE review.branch_changes SET not_before = clock_timestamp() + make_interval(secs => $4), failures = $5 \
             WHERE repository = $1 AND branch = $2 AND revision = $3 AND state = 'open'",
        )
        .bind(&change.repository)
        .bind(&change.branch)
        .bind(&change.revision)
        .bind(delay.as_secs_f64())
        .bind(failures)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Deletes a change whose push was not seen, unless a call holds it or pushed it again since; whether it did.
    pub(crate) async fn drop_unseen_change(
        &self,
        change: &BranchChange,
        lands_within: Duration,
    ) -> Result<bool, sqlx::Error> {
        let dropped = sqlx::query(
            "DELETE FROM review.branch_changes WHERE repository = $1 AND branch = $2 AND revision = $3 \
                 AND state = 'open' AND start_by + make_interval(secs => $4) <= clock_timestamp() \
                 AND (claimed_until IS NULL OR claimed_until <= clock_timestamp())",
        )
        .bind(&change.repository)
        .bind(&change.branch)
        .bind(&change.revision)
        .bind(lands_within.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(dropped.rows_affected() == 1)
    }
}
