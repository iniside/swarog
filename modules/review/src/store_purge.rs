//! The purge sweep's statements: tombstones, the repository and user sweeps.

use sqlx::PgConnection;

use crate::store::Store;

impl Store {
    pub(crate) async fn plant_purged_user_tx(&self, conn: &mut PgConnection, user_id: &str) -> Result<(), sqlx::Error> {
        sqlx::query("INSERT INTO review.purged_users (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING")
            .bind(user_id)
            .execute(conn)
            .await?;
        Ok(())
    }

    /// Tombstones an unregistered repository under its lock, to be swept and then kept, and raises
    /// its registration generation.
    pub(crate) async fn plant_purged_repository_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
    ) -> Result<(), sqlx::Error> {
        self.lock_repository_tx(conn, repository).await?;
        sqlx::query(
            "INSERT INTO review.purged_repositories (repository) VALUES ($1) \
             ON CONFLICT (repository) DO UPDATE SET clear_after_sweep = false, swept_at = NULL",
        )
        .bind(repository)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "INSERT INTO review.repository_generations (repository, generation) VALUES ($1, 1) \
             ON CONFLICT (repository) DO UPDATE SET generation = review.repository_generations.generation + 1",
        )
        .bind(repository)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// A re-registered repository's tombstone, under its lock: the sweep deletes it once the
    /// repository's rows are gone.
    pub(crate) async fn clear_after_sweep_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
    ) -> Result<(), sqlx::Error> {
        self.lock_repository_tx(conn, repository).await?;
        sqlx::query("UPDATE review.purged_repositories SET clear_after_sweep = true WHERE repository = $1")
            .bind(repository)
            .execute(conn)
            .await?;
        Ok(())
    }

    pub(crate) async fn pending_purged_repositories_tx(
        &self,
        conn: &mut PgConnection,
        limit: i64,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT repository FROM review.purged_repositories WHERE swept_at IS NULL OR clear_after_sweep \
             ORDER BY repository LIMIT $1",
        )
        .bind(limit)
        .fetch_all(conn)
        .await
    }

    /// Deletes `repository`'s merge checks, auto-opens, merge rules, required checks, branch cleanup rule, approvals per branch, code owners (the pause of their reads cascades), source checks, marks
    /// of deleted branches, queued branch deletions, merge attempts, changes on new branches, build statuses, revision comments and up to `limit` of its merge requests; once none is left it deletes a tombstone marked to clear,
    /// else stamps it swept. Answers the merge requests deleted. The caller holds the repository's
    /// lock.
    pub(crate) async fn sweep_repository_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        limit: i64,
    ) -> Result<i64, sqlx::Error> {
        sqlx::query("DELETE FROM review.merge_checks WHERE repository = $1")
            .bind(repository)
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM review.auto_opens WHERE repository = $1")
            .bind(repository)
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM review.repository_rules WHERE repository = $1")
            .bind(repository)
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM review.required_checks WHERE repository = $1")
            .bind(repository)
            .execute(&mut *conn)
            .await?;
        for sql in [
            "DELETE FROM review.source_checks WHERE repository = $1",
            "DELETE FROM review.deleted_branches WHERE repository = $1",
            "DELETE FROM review.branch_deletes WHERE repository = $1",
            "DELETE FROM review.merge_attempts WHERE repository = $1",
            "DELETE FROM review.branch_cleanup WHERE repository = $1",
            "DELETE FROM review.branch_approvals WHERE repository = $1",
            "DELETE FROM review.path_owners WHERE repository = $1",
            "DELETE FROM review.branch_changes WHERE repository = $1",
        ] {
            sqlx::query(sql).bind(repository).execute(&mut *conn).await?;
        }
        sqlx::query("DELETE FROM review.revision_statuses WHERE repository = $1")
            .bind(repository)
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM review.revision_comments WHERE repository = $1")
            .bind(repository)
            .execute(&mut *conn)
            .await?;
        let deleted = sqlx::query(
            "DELETE FROM review.merge_requests WHERE id IN \
             (SELECT id FROM review.merge_requests WHERE repository = $1 ORDER BY id LIMIT $2)",
        )
        .bind(repository)
        .bind(limit)
        .execute(&mut *conn)
        .await?
        .rows_affected() as i64;
        let left: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM review.merge_requests WHERE repository = $1)")
                .bind(repository)
                .fetch_one(&mut *conn)
                .await?;
        if !left {
            sqlx::query("DELETE FROM review.purged_repositories WHERE repository = $1 AND clear_after_sweep")
                .bind(repository)
                .execute(&mut *conn)
                .await?;
            sqlx::query("UPDATE review.purged_repositories SET swept_at = now() WHERE repository = $1")
                .bind(repository)
                .execute(&mut *conn)
                .await?;
        }
        Ok(deleted)
    }

    pub(crate) async fn pending_purged_users_tx(
        &self,
        conn: &mut PgConnection,
        limit: i64,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar("SELECT user_id FROM review.purged_users WHERE swept_at IS NULL ORDER BY user_id LIMIT $1")
            .bind(limit)
            .fetch_all(conn)
            .await
    }

    /// Up to `limit` merge requests `user_id` authored, as `(id, repository)`.
    pub(crate) async fn authored_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        limit: i64,
    ) -> Result<Vec<(String, String)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id::text, repository FROM review.merge_requests WHERE author_id = $1 ORDER BY id LIMIT $2",
        )
        .bind(user_id)
        .bind(limit)
        .fetch_all(conn)
        .await
    }

    /// Up to `limit` repositories, in order, holding a comment or reviewer row of `user_id` that
    /// still carries a handle, a build status `user_id` reported, a comment `user_id` resolved, a timeline event of
    /// `user_id`, a rule `user_id` owns, a merge attempt of `user_id` or one a lock of theirs was in the way of, or a
    /// merge request `user_id` closed or merged, on merge requests not authored by `user_id`.
    pub(crate) async fn handle_repositories_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        limit: i64,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT repository FROM (\
                SELECT m.repository FROM review.merge_requests m WHERE m.author_id <> $1 AND (m.id IN \
                   (SELECT merge_request_id FROM review.comments \
                    WHERE (author_id = $1 AND author_handle <> '') OR resolved_by_id = $1 \
                    UNION SELECT merge_request_id FROM review.reviewers WHERE user_id = $1 AND handle <> '') \
                    OR m.closed_by_id = $1 OR m.merged_by_id = $1 \
                    OR EXISTS (SELECT 1 FROM review.timeline_events t WHERE t.merge_request_id = m.id AND t.actor_id = $1)) \
                UNION \
                SELECT repository FROM review.revision_comments WHERE author_id = $1 AND author_handle <> '' \
                UNION \
                SELECT repository FROM review.revision_statuses WHERE reporter_id = $1 \
                UNION \
                SELECT a.repository FROM review.merge_attempts a \
                    JOIN review.merge_requests m ON m.id = a.merge_request_id \
                    WHERE (a.person_id = $1 OR $1 = ANY(a.refused_owner_ids)) AND m.author_id <> $1 \
                UNION \
                SELECT repository FROM review.path_owners WHERE $1 = ANY(owner_ids)\
             ) AS repos \
             ORDER BY 1 LIMIT $2",
        )
        .bind(user_id)
        .bind(limit)
        .fetch_all(conn)
        .await
    }

    /// Clears `user_id`'s handle on their comments and reviewer rows in `repositories` (the ids
    /// stay), and their id and handle as the resolver of a comment, the closer or merger of a merge
    /// request, the reporter of a build status or the person or a lock holder of a merge attempt there, and takes them out of the code owners. The caller holds those repositories' locks.
    pub(crate) async fn clear_handles_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        repositories: &[String],
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE review.comments c SET author_handle = '' FROM review.merge_requests m \
             WHERE c.merge_request_id = m.id AND m.repository = ANY($2) AND c.author_id = $1 AND c.author_handle <> ''",
        )
        .bind(user_id)
        .bind(repositories)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE review.comments c SET resolved_by_id = NULL, resolved_by_handle = '' \
             FROM review.merge_requests m \
             WHERE c.merge_request_id = m.id AND m.repository = ANY($2) AND c.resolved_by_id = $1",
        )
        .bind(user_id)
        .bind(repositories)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE review.reviewers r SET handle = '' FROM review.merge_requests m \
             WHERE r.merge_request_id = m.id AND m.repository = ANY($2) AND r.user_id = $1 AND r.handle <> ''",
        )
        .bind(user_id)
        .bind(repositories)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE review.merge_requests SET closed_by_id = NULL, closed_by_handle = '' \
             WHERE repository = ANY($2) AND closed_by_id = $1",
        )
        .bind(user_id)
        .bind(repositories)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE review.merge_requests SET merged_by_id = NULL, merged_by_handle = '' \
             WHERE repository = ANY($2) AND merged_by_id = $1",
        )
        .bind(user_id)
        .bind(repositories)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE review.timeline_events t SET actor_id = NULL, actor_handle = '' \
             FROM review.merge_requests m \
             WHERE t.merge_request_id = m.id AND m.repository = ANY($2) AND t.actor_id = $1",
        )
        .bind(user_id)
        .bind(repositories)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE review.revision_comments SET author_handle = '' \
             WHERE repository = ANY($2) AND author_id = $1 AND author_handle <> ''",
        )
        .bind(user_id)
        .bind(repositories)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE review.revision_statuses SET reporter_id = NULL, reporter_handle = '' \
             WHERE repository = ANY($2) AND reporter_id = $1",
        )
        .bind(user_id)
        .bind(repositories)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE review.merge_attempts SET person_id = NULL, person_handle = '' \
             WHERE repository = ANY($2) AND person_id = $1",
        )
        .bind(user_id)
        .bind(repositories)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE review.merge_attempts SET refused_owner_ids = array_replace(refused_owner_ids, $1, ''), \
             refused_owners = ARRAY(SELECT CASE WHEN held.id = $1 THEN '' ELSE held.handle END \
                 FROM unnest(refused_owner_ids, refused_owners) WITH ORDINALITY AS held (id, handle, at) ORDER BY held.at) \
             WHERE repository = ANY($2) AND $1 = ANY(refused_owner_ids)",
        )
        .bind(user_id)
        .bind(repositories)
        .execute(&mut *conn)
        .await?;
        self.remove_owner_tx(conn, user_id, repositories).await
    }

    pub(crate) async fn delete_merge_requests_tx(
        &self,
        conn: &mut PgConnection,
        ids: &[String],
    ) -> Result<i64, sqlx::Error> {
        let deleted = sqlx::query("DELETE FROM review.merge_requests WHERE id = ANY($1::uuid[])")
            .bind(ids)
            .execute(conn)
            .await?;
        Ok(deleted.rows_affected() as i64)
    }

    /// Deletes a purged user's viewed files, draft comments, changes on new branches and the auto-opens they pushed, clears them as the last
    /// writer of merge rules, required checks, branch cleanup, approvals per branch and code owners and as who asked for a queued branch deletion,
    /// and stamps the tombstone swept.
    pub(crate) async fn finish_purged_user_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM review.viewed_files WHERE user_id = $1")
            .bind(user_id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM review.draft_comments WHERE author_id = $1")
            .bind(user_id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM review.branch_changes WHERE person_id = $1")
            .bind(user_id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM review.auto_opens WHERE pushed_by = $1")
            .bind(user_id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("UPDATE review.repository_rules SET updated_by = '' WHERE updated_by = $1")
            .bind(user_id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("UPDATE review.required_checks SET updated_by = '' WHERE updated_by = $1")
            .bind(user_id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("UPDATE review.branch_cleanup SET updated_by = '' WHERE updated_by = $1")
            .bind(user_id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("UPDATE review.branch_approvals SET updated_by = '' WHERE updated_by = $1")
            .bind(user_id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("UPDATE review.path_owners SET updated_by = '' WHERE updated_by = $1")
            .bind(user_id)
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "UPDATE review.branch_deletes SET requested_by = NULL, requested_handle = '' WHERE requested_by = $1",
        )
        .bind(user_id)
        .execute(&mut *conn)
        .await?;
        sqlx::query("UPDATE review.purged_users SET swept_at = now() WHERE user_id = $1")
            .bind(user_id)
            .execute(conn)
            .await?;
        Ok(())
    }
}
