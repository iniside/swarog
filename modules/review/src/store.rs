use std::sync::LazyLock;
use std::time::Duration;

use reviewapi::{
    MergeRequest, ReviewComment, Reviewer, StateCounts, ViewedFile, REVIEWER_REQUESTED, STATE_CLOSED, STATE_MERGED,
    STATE_OPEN,
};
use sqlx::postgres::{PgArguments, PgRow};
use sqlx::query::Query;
use sqlx::{PgConnection, PgPool, Postgres, Row};

/// The advisory-lock namespace of a repository's lock (`pg_advisory_xact_lock(ns, key)`); the
/// key is `hashtext(repository)`.
const REPOSITORY_LOCK_NS: i32 = 0x7265_7669;

/// The advisory-lock namespace of a player's lock; the key is `hashtext(player_id)`.
const PLAYER_LOCK_NS: i32 = 0x7265_7670;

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

/// The filters [`Store::list`] and [`Store::counts`] share; `None` adds no term, so a set filter
/// alone can use its index.
pub(crate) struct ListFilter<'a> {
    pub repositories: Option<&'a [String]>,
    pub author_id: Option<&'a str>,
    pub reviewer_id: Option<&'a str>,
}

impl ListFilter<'_> {
    /// One term per set filter, its parameters numbered from `$1` in the order [`ListFilter::bind`] binds.
    fn terms(&self) -> Vec<String> {
        let mut terms = Vec::new();
        if self.repositories.is_some() {
            terms.push(format!("repository = ANY(${})", terms.len() + 1));
        }
        if self.author_id.is_some() {
            terms.push(format!("author_id = ${}", terms.len() + 1));
        }
        if self.reviewer_id.is_some() {
            terms.push(format!(
                "EXISTS (SELECT 1 FROM review.reviewers r \
                 WHERE r.merge_request_id = merge_requests.id AND r.player_id = ${})",
                terms.len() + 1,
            ));
        }
        terms
    }

    fn bind<'q>(&self, mut query: Query<'q, Postgres, PgArguments>) -> Query<'q, Postgres, PgArguments> {
        if let Some(repositories) = self.repositories {
            query = query.bind(repositories);
        }
        if let Some(author_id) = self.author_id {
            query = query.bind(author_id);
        }
        if let Some(reviewer_id) = self.reviewer_id {
            query = query.bind(reviewer_id);
        }
        query
    }
}

fn where_clause(terms: &[String]) -> String {
    if terms.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", terms.join(" AND "))
    }
}

static MR_COLUMNS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "id::text AS id, repository, source_branch, target_branch, source_head, base_head, title, \
         description, author_id, author_handle, state, draft::int4::int8 AS draft, labels, \
         {} AS created_at, {} AS updated_at, coalesce({}, '') AS merged_at, closed_by_handle, \
         coalesce({}, '') AS closed_at, merged_by_handle, \
         (SELECT count(*) FROM review.comments c WHERE c.merge_request_id = merge_requests.id) AS comment_count, \
         {MICROS}",
        rfc3339("created_at"),
        rfc3339("updated_at"),
        rfc3339("merged_at"),
        rfc3339("closed_at"),
    )
});

static COMMENT_COLUMNS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "id::text AS id, author_id, author_handle, body, file, line, side, revision, \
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
        closed_by_handle: row.try_get("closed_by_handle")?,
        closed_at: row.try_get("closed_at")?,
        merged_by_handle: row.try_get("merged_by_handle")?,
        comment_count: row.try_get("comment_count")?,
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
        side: row.try_get("side")?,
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
    pub(crate) side: &'a str,
    pub(crate) revision: &'a str,
    pub(crate) thread_root: Option<&'a str>,
}

pub(crate) fn is_unique_violation(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

/// A queued merge check as a worker claimed it; `previous_head` is where the walk stops. With a
/// `merge_request_id` it is a source re-check of that merge request instead, which sets the source
/// head lore reports only while the request's push counter is still `expected_pushes`, the count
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

    /// The players' locks, each lock key once and in ascending key order (two players whose ids hash
    /// alike share a key, so ordering by id could take shared keys in opposite orders), held to the end
    /// of the transaction and taken before any repository lock; answers which of `players` are
    /// purged. Every write storing a row attributed to a player and the player sweep take them, and
    /// the sweep reads a player's rows only under the lock, so a write that saw no tombstone commits
    /// before the sweep reads its rows.
    pub(crate) async fn lock_players_tx(&self, conn: &mut PgConnection, players: &[&str]) -> Result<Vec<String>, sqlx::Error> {
        let keys: Vec<i32> = sqlx::query_scalar("SELECT DISTINCT hashtext(p) FROM unnest($1::text[]) AS p ORDER BY 1")
            .bind(players)
            .fetch_all(&mut *conn)
            .await?;
        for key in keys {
            sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
                .bind(PLAYER_LOCK_NS)
                .bind(key)
                .execute(&mut *conn)
                .await?;
        }
        sqlx::query_scalar("SELECT player_id FROM review.purged_players WHERE player_id = ANY($1)")
            .bind(players)
            .fetch_all(conn)
            .await
    }

    pub(crate) async fn repository_purged_tx(&self, conn: &mut PgConnection, repository: &str) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM review.purged_repositories WHERE repository = $1)")
            .bind(repository)
            .fetch_one(conn)
            .await
    }

    /// `(swept, clear_after_sweep)` of the repository's tombstone, `None` without one.
    pub(crate) async fn repository_tombstone_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
    ) -> Result<Option<(bool, bool)>, sqlx::Error> {
        sqlx::query_as("SELECT swept_at IS NOT NULL, clear_after_sweep FROM review.purged_repositories WHERE repository = $1")
            .bind(repository)
            .fetch_optional(conn)
            .await
    }

    /// The repository's registration generation: `0` until its first unregister, which raises it.
    pub(crate) async fn registration_generation<'c>(
        &self,
        conn: impl sqlx::PgExecutor<'c>,
        repository: &str,
    ) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT COALESCE((SELECT generation FROM review.repository_generations WHERE repository = $1), 0)",
        )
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
            "INSERT INTO review.comments (id, merge_request_id, author_id, author_handle, body, file, line, side, \
             revision, thread_root) VALUES (gen_random_uuid(), $1::uuid, $2, $3, $4, $5, $6, $9, $7, $8::uuid) RETURNING {}",
            *COMMENT_COLUMNS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(new.merge_request_id)
            .bind(new.author_id)
            .bind(new.author_handle)
            .bind(new.body)
            .bind(new.file)
            .bind(new.line)
            .bind(new.revision)
            .bind(new.thread_root)
            .bind(new.side)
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
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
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

    /// Closes a merge request whose row the transaction holds locked, recording who closed it and when.
    pub(crate) async fn close_tx(
        &self,
        conn: &mut PgConnection,
        id: &str,
        closed_by_id: &str,
        closed_by_handle: &str,
    ) -> Result<MergeRequest, sqlx::Error> {
        let sql = format!(
            "UPDATE review.merge_requests SET state = $2, closed_by_id = $3, closed_by_handle = $4, \
             closed_at = clock_timestamp(), updated_at = clock_timestamp() \
             WHERE id = $1::uuid RETURNING {}",
            *MR_COLUMNS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(STATE_CLOSED)
            .bind(closed_by_id)
            .bind(closed_by_handle)
            .fetch_one(conn)
            .await?;
        merge_request(&row)
    }

    /// Sets the title and description of a merge request whose row the transaction holds locked,
    /// answering the row and whether it changed; the same values write nothing.
    pub(crate) async fn edit_tx(
        &self,
        conn: &mut PgConnection,
        id: &str,
        title: &str,
        description: &str,
    ) -> Result<(MergeRequest, bool), sqlx::Error> {
        let sql = format!(
            "WITH edited AS (UPDATE review.merge_requests SET title = $2, description = $3, \
             updated_at = clock_timestamp() \
             WHERE id = $1::uuid AND (title, description) IS DISTINCT FROM ($2, $3) RETURNING {cols}, true AS changed) \
             SELECT * FROM edited \
             UNION ALL SELECT {cols}, false AS changed FROM review.merge_requests \
             WHERE id = $1::uuid AND NOT EXISTS (SELECT 1 FROM edited)",
            cols = *MR_COLUMNS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(title)
            .bind(description)
            .fetch_one(conn)
            .await?;
        Ok((merge_request(&row)?, row.try_get("changed")?))
    }

    /// Clears the draft flag; `None` when the merge request is not a draft.
    pub(crate) async fn clear_draft_tx(&self, conn: &mut PgConnection, id: &str) -> Result<Option<MergeRequest>, sqlx::Error> {
        let sql = format!(
            "UPDATE review.merge_requests SET draft = false, updated_at = clock_timestamp() \
             WHERE id = $1::uuid AND draft RETURNING {}",
            *MR_COLUMNS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id).fetch_optional(conn).await?;
        row.as_ref().map(merge_request).transpose()
    }

    /// Stamps `updated_at` and answers the row as it now stands.
    pub(crate) async fn touch_tx(&self, conn: &mut PgConnection, id: &str) -> Result<MergeRequest, sqlx::Error> {
        let sql = format!(
            "UPDATE review.merge_requests SET updated_at = clock_timestamp() WHERE id = $1::uuid RETURNING {}",
            *MR_COLUMNS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id).fetch_one(conn).await?;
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
        let row = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id).fetch_optional(&self.pool).await?;
        row.as_ref().map(merge_request).transpose()
    }

    /// Newest first; `state` `None` lists every state. Answers up to `limit` rows with each
    /// one's position.
    pub(crate) async fn list(
        &self,
        filter: &ListFilter<'_>,
        state: Option<&str>,
        before: Option<&Position>,
        limit: i64,
    ) -> Result<Vec<(MergeRequest, Position)>, sqlx::Error> {
        let mut terms = filter.terms();
        let mut param = terms.len();
        if state.is_some() {
            param += 1;
            terms.push(format!("state = ${param}"));
        }
        if before.is_some() {
            terms.push(format!("(created_at, id) < ({}, ${}::uuid)", at_micros(param + 1), param + 2));
            param += 2;
        }
        let sql = format!(
            "SELECT {} FROM review.merge_requests{} ORDER BY created_at DESC, id DESC LIMIT ${}",
            *MR_COLUMNS,
            where_clause(&terms),
            param + 1,
        );
        let mut query = filter.bind(sqlx::query(sqlx::AssertSqlSafe(sql)));
        if let Some(state) = state {
            query = query.bind(state);
        }
        if let Some((micros, id)) = before {
            query = query.bind(*micros).bind(id.as_str());
        }
        let rows = query.bind(limit).fetch_all(&self.pool).await?;
        rows.iter()
            .map(|row| {
                let mr = merge_request(row)?;
                let micros: i64 = row.try_get("micros")?;
                let id = mr.id.clone();
                Ok((mr, (micros, id)))
            })
            .collect()
    }

    /// The merge requests [`Store::list`] finds under `filter` in each state.
    pub(crate) async fn counts(&self, filter: &ListFilter<'_>) -> Result<StateCounts, sqlx::Error> {
        let sql = format!(
            "SELECT state, count(*) AS n FROM review.merge_requests{} GROUP BY state",
            where_clause(&filter.terms()),
        );
        let rows = filter.bind(sqlx::query(sqlx::AssertSqlSafe(sql))).fetch_all(&self.pool).await?;
        let mut counts = StateCounts::default();
        for row in &rows {
            let n: i64 = row.try_get("n")?;
            match row.try_get::<String, _>("state")?.as_str() {
                STATE_OPEN => counts.open = n,
                STATE_MERGED => counts.merged = n,
                STATE_CLOSED => counts.closed = n,
                _ => {}
            }
        }
        Ok(counts)
    }

    /// In the order the reviewers were added.
    pub(crate) async fn reviewers(&self, merge_request_id: &str) -> Result<Vec<Reviewer>, sqlx::Error> {
        let mut conn = self.pool.acquire().await?;
        self.reviewers_tx(&mut conn, merge_request_id).await
    }

    /// The merge request's draft flag (`0`/`1`) and its reviewers' ids in list order, read inside a
    /// write's transaction after its row lock.
    pub(crate) async fn draft_and_reviewer_ids_tx(&self, conn: &mut PgConnection, merge_request_id: &str)
        -> Result<(i64, Vec<String>), sqlx::Error> {
        sqlx::query_as(
            "SELECT m.draft::int4::int8, \
                    COALESCE((SELECT array_agg(r.player_id ORDER BY r.ord, r.player_id) \
                              FROM review.reviewers r WHERE r.merge_request_id = m.id), '{}') \
             FROM review.merge_requests m WHERE m.id = $1::uuid",
        )
        .bind(merge_request_id)
        .fetch_one(conn)
        .await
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
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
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

    /// Sets a closed merge request open again and clears who closed it; its row is locked by the
    /// transaction.
    pub(crate) async fn reopen_tx(&self, conn: &mut PgConnection, id: &str) -> Result<MergeRequest, sqlx::Error> {
        let sql = format!(
            "UPDATE review.merge_requests SET state = $2, closed_by_id = NULL, closed_by_handle = '', \
             closed_at = NULL, updated_at = clock_timestamp() \
             WHERE id = $1::uuid RETURNING {}",
            *MR_COLUMNS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id).bind(STATE_OPEN).fetch_one(conn).await?;
        merge_request(&row)
    }

    /// Queues a check of which open merge requests into `target_branch` its history holds, walked from
    /// `head` back to `stop_at`; an empty `head` is the head lore reports at check time. `pushed_by` is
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
        self.lock_repository_tx(conn, repository).await?;
        if self.repository_purged_tx(conn, repository).await? {
            return Ok(());
        }
        let moved: Vec<(String, String, String)> = sqlx::query_as(
            "UPDATE review.merge_requests SET source_head = $3, source_pushes = source_pushes + 1, \
             updated_at = clock_timestamp() \
             WHERE repository = $1 AND source_branch = $2 AND state <> $4 RETURNING state, target_branch, base_head",
        )
        .bind(repository)
        .bind(branch)
        .bind(head)
        .bind(STATE_MERGED)
        .fetch_all(&mut *conn)
        .await?;
        for (_, target_branch, base_head) in moved.iter().filter(|(state, _, _)| state == STATE_OPEN) {
            self.queue_merge_check_tx(conn, repository, target_branch, base_head, "", None).await?;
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
            self.queue_merge_check_tx(conn, repository, branch, previous_head, head, pushed_by).await?;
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
    pub(crate) async fn drop_stale_merge_checks(&self, max_age: Duration) -> Result<Vec<(String, String, i32)>, sqlx::Error> {
        sqlx::query_as(
            "DELETE FROM review.merge_checks WHERE created_at < now() - make_interval(secs => $1) \
             RETURNING repository, target_branch, attempts",
        )
        .bind(max_age.as_secs_f64())
        .fetch_all(&self.pool)
        .await
    }

    /// The distinct source heads of the open merge requests into `target_branch`, in byte order.
    pub(crate) async fn open_source_heads(&self, repository: &str, target_branch: &str) -> Result<Vec<String>, sqlx::Error> {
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

    /// Marks merged the open merge requests into `target_branch` whose source head is in `heads`,
    /// crediting `merged_by_id` and `merged_by_handle` (`None` and empty for no pusher).
    pub(crate) async fn mark_merged_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        target_branch: &str,
        heads: &[String],
        merged_by_id: Option<&str>,
        merged_by_handle: &str,
    ) -> Result<Vec<MergeRequest>, sqlx::Error> {
        let sql = format!(
            "UPDATE review.merge_requests SET state = $4, merged_at = clock_timestamp(), updated_at = clock_timestamp(), \
             merged_by_id = $6, merged_by_handle = $7 \
             WHERE repository = $1 AND target_branch = $2 AND state = $5 AND source_head = ANY($3) RETURNING {}",
            *MR_COLUMNS
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(repository)
            .bind(target_branch)
            .bind(heads)
            .bind(STATE_MERGED)
            .bind(STATE_OPEN)
            .bind(merged_by_id)
            .bind(merged_by_handle)
            .fetch_all(conn)
            .await?;
        rows.iter().map(merge_request).collect()
    }

    pub(crate) async fn plant_purged_player_tx(&self, conn: &mut PgConnection, player_id: &str) -> Result<(), sqlx::Error> {
        sqlx::query("INSERT INTO review.purged_players (player_id) VALUES ($1) ON CONFLICT (player_id) DO NOTHING")
            .bind(player_id)
            .execute(conn)
            .await?;
        Ok(())
    }

    /// Tombstones an unregistered repository under its lock, to be swept and then kept, and raises
    /// its registration generation.
    pub(crate) async fn plant_purged_repository_tx(&self, conn: &mut PgConnection, repository: &str) -> Result<(), sqlx::Error> {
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
    pub(crate) async fn clear_after_sweep_tx(&self, conn: &mut PgConnection, repository: &str) -> Result<(), sqlx::Error> {
        self.lock_repository_tx(conn, repository).await?;
        sqlx::query("UPDATE review.purged_repositories SET clear_after_sweep = true WHERE repository = $1")
            .bind(repository)
            .execute(conn)
            .await?;
        Ok(())
    }

    pub(crate) async fn pending_purged_repositories_tx(&self, conn: &mut PgConnection, limit: i64) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT repository FROM review.purged_repositories WHERE swept_at IS NULL OR clear_after_sweep \
             ORDER BY repository LIMIT $1",
        )
        .bind(limit)
        .fetch_all(conn)
        .await
    }

    /// Deletes `repository`'s merge checks and up to `limit` of its merge requests; once none is
    /// left it deletes a tombstone marked to clear, else stamps it swept. Answers the merge requests
    /// deleted. The caller holds the repository's lock.
    pub(crate) async fn sweep_repository_tx(&self, conn: &mut PgConnection, repository: &str, limit: i64) -> Result<i64, sqlx::Error> {
        sqlx::query("DELETE FROM review.merge_checks WHERE repository = $1")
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
        let left: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM review.merge_requests WHERE repository = $1)")
            .bind(repository)
            .fetch_one(&mut *conn)
            .await?;
        if !left {
            sqlx::query(
                "DELETE FROM review.purged_repositories WHERE repository = $1 AND clear_after_sweep",
            )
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

    pub(crate) async fn pending_purged_players_tx(&self, conn: &mut PgConnection, limit: i64) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar("SELECT player_id FROM review.purged_players WHERE swept_at IS NULL ORDER BY player_id LIMIT $1")
            .bind(limit)
            .fetch_all(conn)
            .await
    }

    /// Up to `limit` merge requests `player_id` authored, as `(id, repository)`.
    pub(crate) async fn authored_tx(&self, conn: &mut PgConnection, player_id: &str, limit: i64) -> Result<Vec<(String, String)>, sqlx::Error> {
        sqlx::query_as("SELECT id::text, repository FROM review.merge_requests WHERE author_id = $1 ORDER BY id LIMIT $2")
            .bind(player_id)
            .bind(limit)
            .fetch_all(conn)
            .await
    }

    /// Up to `limit` repositories, in order, holding a comment or reviewer row of `player_id` that
    /// still carries a handle, or a merge request `player_id` closed or merged.
    pub(crate) async fn handle_repositories_tx(
        &self,
        conn: &mut PgConnection,
        player_id: &str,
        limit: i64,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT DISTINCT repository FROM review.merge_requests WHERE id IN \
               (SELECT merge_request_id FROM review.comments WHERE author_id = $1 AND author_handle <> '' \
                UNION SELECT merge_request_id FROM review.reviewers WHERE player_id = $1 AND handle <> '') \
                OR closed_by_id = $1 OR merged_by_id = $1 \
             ORDER BY repository LIMIT $2",
        )
        .bind(player_id)
        .bind(limit)
        .fetch_all(conn)
        .await
    }

    /// Clears `player_id`'s handle on their comments and reviewer rows in `repositories` (the ids
    /// stay), and their id and handle as the closer or merger of a merge request there. The caller
    /// holds those repositories' locks.
    pub(crate) async fn clear_handles_tx(
        &self,
        conn: &mut PgConnection,
        player_id: &str,
        repositories: &[String],
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE review.comments c SET author_handle = '' FROM review.merge_requests m \
             WHERE c.merge_request_id = m.id AND m.repository = ANY($2) AND c.author_id = $1 AND c.author_handle <> ''",
        )
        .bind(player_id)
        .bind(repositories)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE review.reviewers r SET handle = '' FROM review.merge_requests m \
             WHERE r.merge_request_id = m.id AND m.repository = ANY($2) AND r.player_id = $1 AND r.handle <> ''",
        )
        .bind(player_id)
        .bind(repositories)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE review.merge_requests SET closed_by_id = NULL, closed_by_handle = '' \
             WHERE repository = ANY($2) AND closed_by_id = $1",
        )
        .bind(player_id)
        .bind(repositories)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE review.merge_requests SET merged_by_id = NULL, merged_by_handle = '' \
             WHERE repository = ANY($2) AND merged_by_id = $1",
        )
        .bind(player_id)
        .bind(repositories)
        .execute(conn)
        .await?;
        Ok(())
    }

    pub(crate) async fn delete_merge_requests_tx(&self, conn: &mut PgConnection, ids: &[String]) -> Result<i64, sqlx::Error> {
        let deleted = sqlx::query("DELETE FROM review.merge_requests WHERE id = ANY($1::uuid[])")
            .bind(ids)
            .execute(conn)
            .await?;
        Ok(deleted.rows_affected() as i64)
    }

    /// Deletes a purged player's viewed files and stamps the tombstone swept.
    pub(crate) async fn finish_purged_player_tx(&self, conn: &mut PgConnection, player_id: &str) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM review.viewed_files WHERE player_id = $1")
            .bind(player_id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("UPDATE review.purged_players SET swept_at = now() WHERE player_id = $1")
            .bind(player_id)
            .execute(conn)
            .await?;
        Ok(())
    }
}
