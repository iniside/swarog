//! `review.draft_comments`. Every statement names the author, so no caller reaches another user's draft.

use std::sync::LazyLock;

use reviewapi::DraftComment;
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};

use crate::store::{rfc3339, Store};

/// The columns [`draft`] reads, from a row aliased `d`.
static DRAFT_COLUMNS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "d.id::text AS id, d.body, d.file, d.line, d.side, d.revision, \
         coalesce(d.thread_root::text, '') AS thread_root, {} AS created_at",
        rfc3339("d.created_at"),
    )
});

fn draft(row: &PgRow) -> Result<DraftComment, sqlx::Error> {
    Ok(DraftComment {
        id: row.try_get("id")?,
        body: row.try_get("body")?,
        file: row.try_get("file")?,
        line: row.try_get("line")?,
        side: row.try_get("side")?,
        revision: row.try_get("revision")?,
        thread_root: row.try_get("thread_root")?,
        created_at: row.try_get("created_at")?,
    })
}

/// What a new draft holds; `thread_root` is `None` for a top-level comment.
pub(crate) struct NewDraft<'a> {
    pub(crate) merge_request_id: &'a str,
    pub(crate) author_id: &'a str,
    pub(crate) body: &'a str,
    pub(crate) file: &'a str,
    pub(crate) line: i64,
    pub(crate) side: &'a str,
    pub(crate) revision: &'a str,
    pub(crate) thread_root: Option<&'a str>,
}

impl Store {
    /// Oldest first.
    pub(crate) async fn drafts(
        &self,
        merge_request_id: &str,
        author_id: &str,
    ) -> Result<Vec<DraftComment>, sqlx::Error> {
        let sql = format!(
            "SELECT {} FROM review.draft_comments d WHERE d.merge_request_id = $1::uuid AND d.author_id = $2 \
             ORDER BY d.created_at, d.id",
            *DRAFT_COLUMNS
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(merge_request_id)
            .bind(author_id)
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(draft).collect()
    }

    pub(crate) async fn count_drafts_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
        author_id: &str,
    ) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT count(*) FROM review.draft_comments WHERE merge_request_id = $1::uuid AND author_id = $2",
        )
        .bind(merge_request_id)
        .bind(author_id)
        .fetch_one(conn)
        .await
    }

    pub(crate) async fn insert_draft_tx(
        &self,
        conn: &mut PgConnection,
        new: &NewDraft<'_>,
    ) -> Result<DraftComment, sqlx::Error> {
        let sql = format!(
            "INSERT INTO review.draft_comments AS d (id, merge_request_id, author_id, body, file, line, side, \
             revision, thread_root) VALUES (gen_random_uuid(), $1::uuid, $2, $3, $4, $5, $6, $7, $8::uuid) \
             RETURNING {}",
            *DRAFT_COLUMNS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(new.merge_request_id)
            .bind(new.author_id)
            .bind(new.body)
            .bind(new.file)
            .bind(new.line)
            .bind(new.side)
            .bind(new.revision)
            .bind(new.thread_root)
            .fetch_one(conn)
            .await?;
        draft(&row)
    }

    /// `None` when `draft_id` is no draft of `author_id` on the merge request.
    pub(crate) async fn edit_draft_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
        author_id: &str,
        draft_id: &str,
        body: &str,
    ) -> Result<Option<DraftComment>, sqlx::Error> {
        let sql = format!(
            "UPDATE review.draft_comments AS d SET body = $4 \
             WHERE d.id = $3::uuid AND d.merge_request_id = $1::uuid AND d.author_id = $2 RETURNING {}",
            *DRAFT_COLUMNS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(merge_request_id)
            .bind(author_id)
            .bind(draft_id)
            .bind(body)
            .fetch_optional(conn)
            .await?;
        row.as_ref().map(draft).transpose()
    }

    /// Deletes those of `draft_ids` that are `author_id`'s on the merge request and answers them, oldest first;
    /// fewer than asked means that the others are gone or not theirs.
    pub(crate) async fn take_drafts_tx(
        &self,
        conn: &mut PgConnection,
        merge_request_id: &str,
        author_id: &str,
        draft_ids: &[String],
    ) -> Result<Vec<DraftComment>, sqlx::Error> {
        let sql = format!(
            "WITH d AS (DELETE FROM review.draft_comments \
               WHERE merge_request_id = $1::uuid AND author_id = $2 AND id = ANY($3::uuid[]) RETURNING *) \
             SELECT {} FROM d ORDER BY d.created_at, d.id",
            *DRAFT_COLUMNS
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(merge_request_id)
            .bind(author_id)
            .bind(draft_ids)
            .fetch_all(conn)
            .await?;
        rows.iter().map(draft).collect()
    }
}
