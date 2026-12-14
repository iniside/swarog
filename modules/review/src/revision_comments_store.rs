use std::sync::LazyLock;

use opsapi::Error;
use reviewapi::{RevisionComment, RevisionCommentPage};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};

use crate::checks::{page, NO_REVISION_THREAD, REPLY_IS_NOT_A_THREAD};
use crate::internal;
use crate::store::{at_micros, rfc3339, Position, Store, MICROS};

static REVISION_COMMENT_COLUMNS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "id::text AS id, repository, revision, author_id, author_handle, body, file, line, side, \
         coalesce(thread_root::text, '') AS thread_root, {} AS created_at, {MICROS}",
        rfc3339("created_at"),
    )
});

fn revision_comment(row: &PgRow) -> Result<RevisionComment, sqlx::Error> {
    Ok(RevisionComment {
        id: row.try_get("id")?,
        repository: row.try_get("repository")?,
        revision: row.try_get("revision")?,
        author_id: row.try_get("author_id")?,
        author_handle: row.try_get("author_handle")?,
        body: row.try_get("body")?,
        file: row.try_get("file")?,
        line: row.try_get("line")?,
        side: row.try_get("side")?,
        thread_root: row.try_get("thread_root")?,
        created_at: row.try_get("created_at")?,
    })
}

pub(crate) struct NewRevisionComment<'a> {
    pub(crate) repository: &'a str,
    pub(crate) revision: &'a str,
    pub(crate) author_id: &'a str,
    pub(crate) author_handle: &'a str,
    pub(crate) body: &'a str,
    pub(crate) file: &'a str,
    pub(crate) line: i64,
    pub(crate) side: &'a str,
    pub(crate) thread_root: Option<&'a str>,
}

impl Store {
    pub(crate) async fn list_revision_comments(
        &self,
        repository: &str,
        revision: &str,
        after: Option<&Position>,
        limit: i64,
    ) -> Result<RevisionCommentPage, sqlx::Error> {
        let sql = format!(
            "SELECT {} FROM review.revision_comments \
             WHERE repository = $1 AND revision = $2 \
               AND ($3::int8 IS NULL OR (created_at, id) > ({}, $4::uuid)) \
             ORDER BY created_at ASC, id ASC LIMIT $5",
            *REVISION_COMMENT_COLUMNS,
            at_micros(3),
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(repository)
            .bind(revision)
            .bind(after.map(|p| p.0))
            .bind(after.map(|p| p.1.as_str()))
            .bind(limit + 1)
            .fetch_all(&self.pool)
            .await?;
        let positioned: Vec<(RevisionComment, Position)> = rows
            .iter()
            .map(|row| {
                let item = revision_comment(row)?;
                let micros: i64 = row.try_get("micros")?;
                let id = item.id.clone();
                Ok((item, (micros, id)))
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()?;
        let (items, next_cursor) = page(positioned, limit);
        Ok(RevisionCommentPage { items, next_cursor })
    }

    pub(crate) async fn check_revision_thread_root_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        revision: &str,
        thread_root: &str,
    ) -> Result<(), Error> {
        let is_reply: Option<bool> = sqlx::query_scalar(
            "SELECT thread_root IS NOT NULL FROM review.revision_comments \
             WHERE id = $1::uuid AND repository = $2 AND revision = $3",
        )
        .bind(thread_root)
        .bind(repository)
        .bind(revision)
        .fetch_optional(conn)
        .await
        .map_err(internal)?;
        match is_reply {
            None => Err(Error::invalid(NO_REVISION_THREAD)),
            Some(true) => Err(Error::invalid(REPLY_IS_NOT_A_THREAD)),
            Some(false) => Ok(()),
        }
    }

    pub(crate) async fn insert_revision_comment_tx(
        &self,
        conn: &mut PgConnection,
        new: &NewRevisionComment<'_>,
    ) -> Result<RevisionComment, sqlx::Error> {
        let sql = format!(
            "INSERT INTO review.revision_comments \
             (id, repository, revision, author_id, author_handle, body, file, line, side, thread_root) \
             VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, $8, $9::uuid) RETURNING {}",
            *REVISION_COMMENT_COLUMNS
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(new.repository)
            .bind(new.revision)
            .bind(new.author_id)
            .bind(new.author_handle)
            .bind(new.body)
            .bind(new.file)
            .bind(new.line)
            .bind(new.side)
            .bind(new.thread_root)
            .fetch_one(conn)
            .await?;
        revision_comment(&row)
    }
}
