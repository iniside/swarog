//! The saved view statements on the pgpipe handle (`saved_view_schema.rs`). Every project, view and user id is a
//! canonical uuid; an empty `user` is the anonymous caller.

use pgpipe::tokio_postgres::types::Type;
use pgpipe::tokio_postgres::Row;
use pgpipe::{Error, Pipe};

const COLUMNS: &str = "out_status, out_detail, out_id, out_project, out_name, out_query, out_columns, out_shared, \
                       out_created_by, out_version, out_created_at, out_updated_at";

/// A view as `tracker.saved_view_columns` reads it; `created_by` is `None` for a purged user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ViewRow {
    pub(crate) id: String,
    pub(crate) project: String,
    pub(crate) name: String,
    pub(crate) query: String,
    pub(crate) columns: Vec<String>,
    pub(crate) shared: bool,
    pub(crate) created_by: Option<String>,
    pub(crate) version: i64,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

/// What a view write answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ViewWritten {
    Row(Box<ViewRow>),
    /// The delete landed.
    Deleted,
    /// The user has a tombstone.
    Purged,
    /// The project (create) is not there, or holds no such view the user sees.
    Gone,
    /// The view is shared, or to be, and the user may not write.
    Forbidden,
    /// The view is at this version.
    Stale(i64),
    /// An edit equal to the view, or a share of a shared one.
    Unchanged,
    Cap,
    Unexpected(String),
}

/// What a write to an existing view names: `may_write` says whether `user` holds `write` on the project.
pub(crate) struct Target<'a> {
    pub(crate) project: &'a str,
    pub(crate) view: &'a str,
    pub(crate) expected_version: i64,
    pub(crate) user: &'a str,
    pub(crate) may_write: bool,
}

/// The fields a create or an edit stores.
pub(crate) struct Fields<'a> {
    pub(crate) name: &'a str,
    pub(crate) query: &'a str,
    pub(crate) columns: &'a [String],
}

/// The view in the `tracker.saved_view_columns` columns of `row` from `at` on.
fn view_at(row: &Row, at: usize) -> ViewRow {
    ViewRow {
        id: row.get(at),
        project: row.get(at + 1),
        name: row.get(at + 2),
        query: row.get(at + 3),
        columns: row.get(at + 4),
        shared: row.get(at + 5),
        created_by: row.get(at + 6),
        version: row.get(at + 7),
        created_at: row.get(at + 8),
        updated_at: row.get(at + 9),
    }
}

fn written(row: &Row) -> ViewWritten {
    let status: String = row.get(0);
    let detail: Option<String> = row.get(1);
    match status.as_str() {
        "ok" if row.len() == 2 => ViewWritten::Deleted,
        "ok" => ViewWritten::Row(Box::new(view_at(row, 2))),
        "purged" => ViewWritten::Purged,
        "gone" => ViewWritten::Gone,
        "forbidden" => ViewWritten::Forbidden,
        "stale" => ViewWritten::Stale(detail.and_then(|d| d.parse().ok()).unwrap_or_default()),
        "unchanged" => ViewWritten::Unchanged,
        "cap" => ViewWritten::Cap,
        _ => ViewWritten::Unexpected(status),
    }
}

/// The shared views of `project`, then `user`'s private ones there, each by lowercase name.
pub(crate) async fn listed(pipe: &Pipe, project: &str, user: &str) -> Result<Vec<ViewRow>, Error> {
    let sql = "SELECT c.* FROM tracker.saved_views v CROSS JOIN LATERAL tracker.saved_view_columns(v.id) c \
               WHERE v.project_id = $1::uuid \
                 AND (v.owner_user_id IS NULL OR v.owner_user_id = NULLIF($2, '')::uuid) \
               ORDER BY v.owner_user_id IS NOT NULL, lower(v.name), v.id";
    let rows = pipe.query(sql, &[(&project, Type::TEXT), (&user, Type::TEXT)]).await?;
    Ok(rows.iter().map(|row| view_at(row, 0)).collect())
}

pub(crate) async fn create(
    pipe: &Pipe,
    project: &str,
    user: &str,
    shared: bool,
    fields: &Fields<'_>,
    cap: i32,
) -> Result<ViewWritten, Error> {
    let sql =
        format!("SELECT {COLUMNS} FROM tracker.create_saved_view($1::uuid, $2::uuid, $3, $4, $5, $6::text[], $7)");
    let row = pipe
        .query_one(
            &sql,
            &[
                (&project, Type::TEXT),
                (&user, Type::TEXT),
                (&shared, Type::BOOL),
                (&fields.name, Type::TEXT),
                (&fields.query, Type::TEXT),
                (&fields.columns, Type::TEXT_ARRAY),
                (&cap, Type::INT4),
            ],
        )
        .await?;
    Ok(written(&row))
}

pub(crate) async fn edit(pipe: &Pipe, target: &Target<'_>, fields: &Fields<'_>) -> Result<ViewWritten, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM tracker.edit_saved_view($1::uuid, $2::uuid, $3, $4::uuid, $5, $6, $7, $8::text[])"
    );
    let row = pipe
        .query_one(
            &sql,
            &[
                (&target.project, Type::TEXT),
                (&target.view, Type::TEXT),
                (&target.expected_version, Type::INT8),
                (&target.user, Type::TEXT),
                (&target.may_write, Type::BOOL),
                (&fields.name, Type::TEXT),
                (&fields.query, Type::TEXT),
                (&fields.columns, Type::TEXT_ARRAY),
            ],
        )
        .await?;
    Ok(written(&row))
}

pub(crate) async fn delete(pipe: &Pipe, target: &Target<'_>) -> Result<ViewWritten, Error> {
    let sql = "SELECT out_status, out_detail FROM tracker.delete_saved_view($1::uuid, $2::uuid, $3, $4::uuid, $5)";
    let row = pipe
        .query_one(
            sql,
            &[
                (&target.project, Type::TEXT),
                (&target.view, Type::TEXT),
                (&target.expected_version, Type::INT8),
                (&target.user, Type::TEXT),
                (&target.may_write, Type::BOOL),
            ],
        )
        .await?;
    Ok(written(&row))
}

pub(crate) async fn share(pipe: &Pipe, target: &Target<'_>, cap: i32) -> Result<ViewWritten, Error> {
    let sql = format!("SELECT {COLUMNS} FROM tracker.share_saved_view($1::uuid, $2::uuid, $3, $4::uuid, $5, $6)");
    let row = pipe
        .query_one(
            &sql,
            &[
                (&target.project, Type::TEXT),
                (&target.view, Type::TEXT),
                (&target.expected_version, Type::INT8),
                (&target.user, Type::TEXT),
                (&target.may_write, Type::BOOL),
                (&cap, Type::INT4),
            ],
        )
        .await?;
    Ok(written(&row))
}
