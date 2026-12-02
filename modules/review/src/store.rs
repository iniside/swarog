use std::sync::LazyLock;

use reviewapi::{MergeRequest, ReviewComment, Reviewer, ViewedFile, REVIEWER_REQUESTED, STATE_OPEN};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};

/// The advisory-lock namespace of a repository's lock (`pg_advisory_xact_lock(ns, key)`); the
/// key is `hashtext(repository)`.
const REPOSITORY_LOCK_NS: i32 = 0x7265_7669;

/// RFC3339 in UTC with microseconds; the workspace's `sqlx` carries no date/time feature.
fn rfc3339(column: &str) -> String {
    format!(r#"to_char({column} AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')"#)
}

/// A row's keyset position: `created_at` in microseconds since the epoch, exact
/// (`extract` answers `numeric` on PostgreSQL 14+).
const MICROS: &str = "(extract(epoch FROM created_at) * 1000000)::int8 AS micros";

/// The keyset bound `$n` micros back as a `timestamptz`. `decode_cursor` caps `$n` at
/// `MAX_CURSOR_MICROS`, so it never leaves PostgreSQL's range; the product goes through
/// `float8`, exact below 2^53 microseconds (about the year 2255), a few microseconds off above.
fn at_micros(param: usize) -> String {
    format!("('epoch'::timestamptz + ${param}::int8 * interval '1 microsecond')")
}

static MR_COLUMNS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "id::text AS id, repository, source_branch, target_branch, source_head, base_head, title, \
         description, author_id, author_handle, state, draft::int4::int8 AS draft, labels, \
         {} AS created_at, {} AS updated_at, coalesce({}, '') AS merged_at, {MICROS}",
        rfc3339("created_at"),
        rfc3339("updated_at"),
        rfc3339("merged_at"),
    )
});

static COMMENT_COLUMNS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "id::text AS id, author_id, author_handle, body, file, line, revision, \
         coalesce(thread_root::text, '') AS thread_root, resolved::int4::int8 AS resolved, \
         {} AS created_at, {MICROS}",
        rfc3339("created_at"),
    )
});

fn merge_request(row: &PgRow) -> Result<MergeRequest, sqlx::Error> {
    Ok(MergeRequest {
        id: row.try_get("id")?,
        repository: row.try_get("repository")?,
        source_branch: row.try_get("source_branch")?,
        target_branch: row.try_get("target_branch")?,
        source_head: row.try_get("source_head")?,
        base_head: row.try_get("base_head")?,
        title: row.try_get("title")?,
        description: row.try_get("description")?,
        author_id: row.try_get("author_id")?,
        author_handle: row.try_get("author_handle")?,
        state: row.try_get("state")?,
        draft: row.try_get("draft")?,
        labels: row.try_get("labels")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        merged_at: row.try_get("merged_at")?,
    })
}

fn comment(row: &PgRow) -> Result<ReviewComment, sqlx::Error> {
    Ok(ReviewComment {
        id: row.try_get("id")?,
        author_id: row.try_get("author_id")?,
        author_handle: row.try_get("author_handle")?,
        body: row.try_get("body")?,
        file: row.try_get("file")?,
        line: row.try_get("line")?,
        revision: row.try_get("revision")?,
        thread_root: row.try_get("thread_root")?,
        resolved: row.try_get("resolved")?,
        created_at: row.try_get("created_at")?,
    })
}

/// A keyset position: microseconds since the epoch and the row id.
pub(crate) type Position = (i64, String);

/// What `create` writes; the heads come from lore, the handles from the directory.
pub(crate) struct NewMergeRequest<'a> {
    pub(crate) repository: &'a str,
    pub(crate) source_branch: &'a str,
    pub(crate) target_branch: &'a str,
    pub(crate) source_head: &'a str,
    pub(crate) base_head: &'a str,
    pub(crate) title: &'a str,
    pub(crate) description: &'a str,
    pub(crate) author_id: &'a str,
    pub(crate) author_handle: &'a str,
    pub(crate) draft: bool,
    pub(crate) labels: &'a [String],
}

/// What `comment` and `review` write; `thread_root` is `None` for a top-level comment.
pub(crate) struct NewComment<'a> {
    pub(crate) merge_request_id: &'a str,
    pub(crate) author_id: &'a str,
    pub(crate) author_handle: &'a str,
    pub(crate) body: &'a str,
    pub(crate) file: &'a str,
    pub(crate) line: i64,
    pub(crate) revision: &'a str,
    pub(crate) thread_root: Option<&'a str>,
}

pub(crate) fn is_unique_violation(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

pub(crate) struct Store {
    pub(crate) pool: PgPool,
}

impl Store {
    /// The repository's lock, held to the end of the transaction. Every review write and the
    /// purge sweep take it, so a write never lands in a repository the sweep is dropping.
    pub(crate) async fn lock_repository_tx(&self, conn: &mut PgConnection, repository: &str) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT pg_advisory_xact_lock($1, hashtext($2))")
            .bind(REPOSITORY_LOCK_NS)
            .bind(repository)
            .execute(conn)
            .await?;
        Ok(())
    }

    pub(crate) async fn repository_purged_tx(&self, conn: &mut PgConnection, repository: &str) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM review.purged_repositories WHERE repository = $1)")
            .bind(repository)
            .fetch_one(conn)
            .await
    }

    /// The merge request's state, its row locked to the end of the transaction.
    pub(crate) async fn lock_state_tx(&self, conn: &mut PgConnection, id: &str) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar("SELECT state FROM review.merge_requests WHERE id = $1::uuid FOR UPDATE")
            .bind(id)
            .fetch_optional(conn)
            .await
    }

    /// Whether `comment_id` is a reply, or `None` when it is no comment of `merge_request_id`.
    pub(crate) async fn is_reply_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
        comment_id: &str,
    ) -> Result<Option<bool>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT thread_root IS NOT NULL FROM review.comments WHERE id = $1::uuid AND merge_request_id = $2::uuid",
        )
        .bind(comment_id)
        .bind(merge_request_id)
        .fetch_optional(conn)
        .await
    }

    pub(crate) async fn insert_comment_tx(&self, conn: &mut PgConnection, new: &NewComment<'_>) -> Result<ReviewComment, sqlx::Error> {
        let sql = format!(
            "INSERT INTO review.comments (id, merge_request_id, author_id, author_handle, body, file, line, revision, \
             thread_root) VALUES (gen_random_uuid(), $1::uuid, $2, $3, $4, $5, $6, $7, $8::uuid) RETURNING {}",
            *COMMENT_COLUMNS
        );
        let row = sqlx::query(&sql)
            .bind(new.merge_request_id)
            .bind(new.author_id)
            .bind(new.author_handle)
            .bind(new.body)
            .bind(new.file)
            .bind(new.line)
            .bind(new.revision)
            .bind(new.thread_root)
            .fetch_one(conn)
            .await?;
        comment(&row)
    }

    pub(crate) async fn resolve_tx(&self, conn: &mut PgConnection, comment_id: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE review.comments SET resolved = true WHERE id = $1::uuid")
            .bind(comment_id)
            .execute(conn)
            .await?;
        Ok(())
    }

    /// Sets a reviewer's state, adding the player after the other reviewers when not one yet; a
    /// reviewer already named keeps their handle snapshot and place.
    pub(crate) async fn set_reviewer_state_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
        player_id: &str,
        handle: &str,
        state: &str,
    ) -> Result<Reviewer, sqlx::Error> {
        let (player_id, handle, state): (String, String, String) = sqlx::query_as(
            "INSERT INTO review.reviewers (merge_request_id, player_id, handle, state, ord) \
             SELECT $1::uuid, $2, $3, $4, coalesce(max(ord), 0) + 1 FROM review.reviewers \
             WHERE merge_request_id = $1::uuid \
             ON CONFLICT (merge_request_id, player_id) DO UPDATE SET state = EXCLUDED.state \
             RETURNING player_id, handle, state",
        )
        .bind(merge_request_id)
        .bind(player_id)
        .bind(handle)
        .bind(state)
        .fetch_one(conn)
        .await?;
        Ok(Reviewer { player_id, handle, state })
    }

    /// How many files `player_id` marked viewed on the merge request, and whether `file` is one.
    pub(crate) async fn viewed_count_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
        player_id: &str,
        file: &str,
    ) -> Result<(i64, bool), sqlx::Error> {
        sqlx::query_as(
            "SELECT count(*), coalesce(bool_or(file = $3), false) FROM review.viewed_files \
             WHERE merge_request_id = $1::uuid AND player_id = $2",
        )
        .bind(merge_request_id)
        .bind(player_id)
        .bind(file)
        .fetch_one(conn)
        .await
    }

    pub(crate) async fn mark_viewed_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
        player_id: &str,
        file: &str,
        revision: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO review.viewed_files (merge_request_id, player_id, file, revision) \
             VALUES ($1::uuid, $2, $3, $4) \
             ON CONFLICT (merge_request_id, player_id, file) DO UPDATE SET revision = EXCLUDED.revision",
        )
        .bind(merge_request_id)
        .bind(player_id)
        .bind(file)
        .bind(revision)
        .execute(conn)
        .await?;
        Ok(())
    }

    pub(crate) async fn unmark_viewed_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
        player_id: &str,
        file: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM review.viewed_files WHERE merge_request_id = $1::uuid AND player_id = $2 AND file = $3")
            .bind(merge_request_id)
            .bind(player_id)
            .bind(file)
            .execute(conn)
            .await?;
        Ok(())
    }

    /// `player_id`'s marks in byte order of `file`, after `after`.
    pub(crate) async fn viewed_files(
        &self,
        merge_request_id: &str,
        player_id: &str,
        after: Option<&str>,
        limit: i64,
    ) -> Result<Vec<ViewedFile>, sqlx::Error> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT file, revision FROM review.viewed_files \
             WHERE merge_request_id = $1::uuid AND player_id = $2 \
               AND ($3::text IS NULL OR file > $3::text COLLATE \"C\") \
             ORDER BY file LIMIT $4",
        )
        .bind(merge_request_id)
        .bind(player_id)
        .bind(after)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(file, revision)| ViewedFile { file, revision }).collect())
    }

    pub(crate) async fn insert_merge_request_tx(
        &self,
        conn: &mut PgConnection,
        new: &NewMergeRequest<'_>,
    ) -> Result<MergeRequest, sqlx::Error> {
        let sql = format!(
            "INSERT INTO review.merge_requests (id, repository, source_branch, target_branch, source_head, \
             base_head, title, description, author_id, author_handle, state, draft, labels) \
             VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) RETURNING {}",
            *MR_COLUMNS
        );
        let row = sqlx::query(&sql)
            .bind(new.repository)
            .bind(new.source_branch)
            .bind(new.target_branch)
            .bind(new.source_head)
            .bind(new.base_head)
            .bind(new.title)
            .bind(new.description)
            .bind(new.author_id)
            .bind(new.author_handle)
            .bind(STATE_OPEN)
            .bind(new.draft)
            .bind(new.labels)
            .fetch_one(conn)
            .await?;
        merge_request(&row)
    }

    /// Sets the state of a merge request whose row the transaction holds locked.
    pub(crate) async fn set_state_tx(&self, conn: &mut PgConnection, id: &str, state: &str) -> Result<MergeRequest, sqlx::Error> {
        let sql = format!(
            "UPDATE review.merge_requests SET state = $2, updated_at = clock_timestamp() \
             WHERE id = $1::uuid RETURNING {}",
            *MR_COLUMNS
        );
        let row = sqlx::query(&sql).bind(id).bind(state).fetch_one(conn).await?;
        merge_request(&row)
    }

    /// Clears the draft flag; `None` when the merge request is not a draft.
    pub(crate) async fn clear_draft_tx(&self, conn: &mut PgConnection, id: &str) -> Result<Option<MergeRequest>, sqlx::Error> {
        let sql = format!(
            "UPDATE review.merge_requests SET draft = false, updated_at = clock_timestamp() \
             WHERE id = $1::uuid AND draft RETURNING {}",
            *MR_COLUMNS
        );
        let row = sqlx::query(&sql).bind(id).fetch_optional(conn).await?;
        row.as_ref().map(merge_request).transpose()
    }

    /// Stamps `updated_at` and answers the row as it now stands.
    pub(crate) async fn touch_tx(&self, conn: &mut PgConnection, id: &str) -> Result<MergeRequest, sqlx::Error> {
        let sql = format!(
            "UPDATE review.merge_requests SET updated_at = clock_timestamp() WHERE id = $1::uuid RETURNING {}",
            *MR_COLUMNS
        );
        let row = sqlx::query(&sql).bind(id).fetch_one(conn).await?;
        merge_request(&row)
    }

    /// Makes `reviewers` (`(player_id, handle)` in the order named) the whole reviewer list: a
    /// player left out loses their row, a new one is requested, and one who stays keeps their
    /// state and takes the named position and handle.
    pub(crate) async fn replace_reviewers_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
        reviewers: &[(String, String)],
    ) -> Result<(), sqlx::Error> {
        let (ids, handles): (Vec<String>, Vec<String>) = reviewers.iter().cloned().unzip();
        sqlx::query("DELETE FROM review.reviewers WHERE merge_request_id = $1::uuid AND NOT (player_id = ANY($2))")
            .bind(merge_request_id)
            .bind(&ids)
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "INSERT INTO review.reviewers (merge_request_id, player_id, handle, state, ord) \
             SELECT $1::uuid, r.player_id, r.handle, $4, r.ord::int4 \
             FROM unnest($2::text[], $3::text[]) WITH ORDINALITY AS r(player_id, handle, ord) \
             ON CONFLICT (merge_request_id, player_id) DO UPDATE SET handle = EXCLUDED.handle, ord = EXCLUDED.ord",
        )
        .bind(merge_request_id)
        .bind(&ids)
        .bind(&handles)
        .bind(REVIEWER_REQUESTED)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// `reviewers` are `(player_id, handle)` in the order the author named them.
    pub(crate) async fn insert_reviewers_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
        reviewers: &[(String, String)],
    ) -> Result<(), sqlx::Error> {
        let (ids, handles): (Vec<String>, Vec<String>) = reviewers.iter().cloned().unzip();
        sqlx::query(
            "INSERT INTO review.reviewers (merge_request_id, player_id, handle, state, ord) \
             SELECT $1::uuid, r.player_id, r.handle, $4, r.ord::int4 \
             FROM unnest($2::text[], $3::text[]) WITH ORDINALITY AS r(player_id, handle, ord)",
        )
        .bind(merge_request_id)
        .bind(&ids)
        .bind(&handles)
        .bind(REVIEWER_REQUESTED)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// `id` is a canonical uuid (the caller checked its shape).
    pub(crate) async fn merge_request(&self, id: &str) -> Result<Option<MergeRequest>, sqlx::Error> {
        let sql = format!("SELECT {} FROM review.merge_requests WHERE id = $1::uuid", *MR_COLUMNS);
        let row = sqlx::query(&sql).bind(id).fetch_optional(&self.pool).await?;
        row.as_ref().map(merge_request).transpose()
    }

    /// Newest first; `state` `None` lists every state. Answers up to `limit` rows with each
    /// one's position.
    pub(crate) async fn list(
        &self,
        repository: &str,
        state: Option<&str>,
        before: Option<&Position>,
        limit: i64,
    ) -> Result<Vec<(MergeRequest, Position)>, sqlx::Error> {
        let sql = format!(
            "SELECT {} FROM review.merge_requests \
             WHERE repository = $1 AND ($2::text IS NULL OR state = $2) \
               AND ($3::int8 IS NULL OR (created_at, id) < ({}, $4::uuid)) \
             ORDER BY created_at DESC, id DESC LIMIT $5",
            *MR_COLUMNS,
            at_micros(3),
        );
        let rows = sqlx::query(&sql)
            .bind(repository)
            .bind(state)
            .bind(before.map(|p| p.0))
            .bind(before.map(|p| p.1.as_str()))
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|row| {
                let mr = merge_request(row)?;
                let micros: i64 = row.try_get("micros")?;
                let id = mr.id.clone();
                Ok((mr, (micros, id)))
            })
            .collect()
    }

    /// In the order the reviewers were added.
    pub(crate) async fn reviewers(&self, merge_request_id: &str) -> Result<Vec<Reviewer>, sqlx::Error> {
        let mut conn = self.pool.acquire().await?;
        self.reviewers_tx(&mut conn, merge_request_id).await
    }

    /// [`Store::reviewers`] inside a write's transaction.
    pub(crate) async fn reviewers_tx(&self, conn: &mut PgConnection, merge_request_id: &str) -> Result<Vec<Reviewer>, sqlx::Error> {
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT player_id, handle, state FROM review.reviewers \
             WHERE merge_request_id = $1::uuid ORDER BY ord, player_id",
        )
        .bind(merge_request_id)
        .fetch_all(conn)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(player_id, handle, state)| Reviewer { player_id, handle, state })
            .collect())
    }

    /// Oldest first, after `after`.
    pub(crate) async fn comments(
        &self,
        merge_request_id: &str,
        after: Option<&Position>,
        limit: i64,
    ) -> Result<Vec<(ReviewComment, Position)>, sqlx::Error> {
        let sql = format!(
            "SELECT {} FROM review.comments WHERE merge_request_id = $1::uuid \
               AND ($2::int8 IS NULL OR (created_at, id) > ({}, $3::uuid)) \
             ORDER BY created_at, id LIMIT $4",
            *COMMENT_COLUMNS,
            at_micros(2),
        );
        let rows = sqlx::query(&sql)
            .bind(merge_request_id)
            .bind(after.map(|p| p.0))
            .bind(after.map(|p| p.1.as_str()))
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|row| {
                let c = comment(row)?;
                let micros: i64 = row.try_get("micros")?;
                let id = c.id.clone();
                Ok((c, (micros, id)))
            })
            .collect()
    }
}
