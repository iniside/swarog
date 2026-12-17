//! The project rows, one autocommit statement per function on the pgpipe handle.

use pgpipe::tokio_postgres::error::SqlState;
use pgpipe::tokio_postgres::types::Type;
use pgpipe::tokio_postgres::Row;
use pgpipe::{Error, Pipe};

const COLUMNS: &str =
    "id::text, key, name, description, public, registered_by::text, granted, coalesce(repository, '')";

/// A `tracker.projects` row; `granted` false is a registration of `registered_by` whose
/// creator grant has not been marked, and `repository` empty is no linked repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectRow {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) public: bool,
    pub(crate) registered_by: String,
    pub(crate) granted: bool,
    pub(crate) repository: String,
}

impl ProjectRow {
    pub(crate) fn from_row(row: &Row) -> ProjectRow {
        ProjectRow {
            id: row.get(0),
            key: row.get(1),
            name: row.get(2),
            description: row.get(3),
            public: row.get(4),
            registered_by: row.get(5),
            granted: row.get(6),
            repository: row.get(7),
        }
    }
}

/// What a create asks for; `repository` empty links none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewProject {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) public: bool,
    pub(crate) repository: String,
}

/// What [`insert`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Inserted {
    Row(ProjectRow),
    /// Another row holds the key.
    Taken,
    /// `by` is a deleted user.
    Purged,
}

/// Inserts a pending row of `by` unless `by` is a deleted user.
pub(crate) async fn insert(pipe: &Pipe, new: &NewProject, by: &str) -> Result<Inserted, Error> {
    let sql = "SELECT out_id, out_key, out_name, out_description, out_public, out_registered_by, out_granted, ''::text, out_purged \
               FROM tracker.insert_project($1, $2, $3, $4, $5::uuid)";
    let row = pipe
        .query_opt(
            sql,
            &[
                (&new.key, Type::TEXT),
                (&new.name, Type::TEXT),
                (&new.description, Type::TEXT),
                (&new.public, Type::BOOL),
                (&by, Type::TEXT),
            ],
        )
        .await?;
    Ok(match row {
        None => Inserted::Taken,
        Some(row) if row.get::<_, bool>(8) => Inserted::Purged,
        Some(row) => Inserted::Row(ProjectRow::from_row(&row)),
    })
}

pub(crate) async fn by_key(pipe: &Pipe, key: &str) -> Result<Option<ProjectRow>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM tracker.projects WHERE key = $1");
    let row = pipe.query_opt(&sql, &[(&key, Type::TEXT)]).await?;
    Ok(row.as_ref().map(ProjectRow::from_row))
}

/// `id` must be a canonical uuid.
pub(crate) async fn by_id(pipe: &Pipe, id: &str) -> Result<Option<ProjectRow>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM tracker.projects WHERE id = $1::uuid");
    let row = pipe.query_opt(&sql, &[(&id, Type::TEXT)]).await?;
    Ok(row.as_ref().map(ProjectRow::from_row))
}

/// The granted project linked to `repository` (32 lowercase hex digits); `None` when unlinked or pending.
pub(crate) async fn by_repository(pipe: &Pipe, repository: &str) -> Result<Option<ProjectRow>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM tracker.projects WHERE repository = $1 AND granted");
    let row = pipe.query_opt(&sql, &[(&repository, Type::TEXT)]).await?;
    Ok(row.as_ref().map(ProjectRow::from_row))
}

/// Marks the row granted; `None` when it is gone or its registering user is deleted, which
/// leaves a pending row for the purge sweep.
pub(crate) async fn mark_granted(pipe: &Pipe, id: &str) -> Result<Option<ProjectRow>, Error> {
    let sql = format!(
        "UPDATE tracker.projects SET granted = true WHERE id = $1::uuid \
         AND NOT EXISTS (SELECT 1 FROM tracker.purged_users WHERE user_id = registered_by) RETURNING {COLUMNS}"
    );
    let row = pipe.query_opt(&sql, &[(&id, Type::TEXT)]).await?;
    Ok(row.as_ref().map(ProjectRow::from_row))
}

/// Sets the fields of `new` but its key on the row while it is a pending registration of `by`;
/// `None` when it is not.
pub(crate) async fn update_pending(
    pipe: &Pipe,
    id: &str,
    by: &str,
    new: &NewProject,
) -> Result<Option<ProjectRow>, Error> {
    let sql = format!(
        "UPDATE tracker.projects SET name = $3, description = $4, public = $5 \
         WHERE id = $1::uuid AND registered_by = $2::uuid AND NOT granted RETURNING {COLUMNS}"
    );
    let row = pipe
        .query_opt(
            &sql,
            &[
                (&id, Type::TEXT),
                (&by, Type::TEXT),
                (&new.name, Type::TEXT),
                (&new.description, Type::TEXT),
                (&new.public, Type::BOOL),
            ],
        )
        .await?;
    Ok(row.as_ref().map(ProjectRow::from_row))
}

/// What [`set_pending_repository`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PendingLinked {
    Row(ProjectRow),
    /// The row is gone, granted, or links another repository.
    Stale,
    /// Another project links the repository.
    Taken,
}

/// Links `repository` (32 lowercase hex digits) to the row while it is pending and links none
/// or that one.
pub(crate) async fn set_pending_repository(pipe: &Pipe, id: &str, repository: &str) -> Result<PendingLinked, Error> {
    let sql = format!(
        "UPDATE tracker.projects SET repository = $2 \
         WHERE id = $1::uuid AND NOT granted AND (repository IS NULL OR repository = $2) RETURNING {COLUMNS}"
    );
    match pipe
        .query_opt(&sql, &[(&id, Type::TEXT), (&repository, Type::TEXT)])
        .await
    {
        Ok(Some(row)) => Ok(PendingLinked::Row(ProjectRow::from_row(&row))),
        Ok(None) => Ok(PendingLinked::Stale),
        Err(e) if e.code() == Some(&SqlState::UNIQUE_VIOLATION) => Ok(PendingLinked::Taken),
        Err(e) => Err(e),
    }
}

/// Deletes the row while it is a pending registration of `by`.
pub(crate) async fn delete_pending(pipe: &Pipe, id: &str, by: &str) -> Result<bool, Error> {
    let deleted = pipe
        .execute(
            "DELETE FROM tracker.projects WHERE id = $1::uuid AND registered_by = $2::uuid AND NOT granted",
            &[(&id, Type::TEXT), (&by, Type::TEXT)],
        )
        .await?;
    Ok(deleted == 1)
}

pub(crate) async fn delete(pipe: &Pipe, id: &str) -> Result<bool, Error> {
    let row = pipe
        .query_one("SELECT tracker.delete_project($1::uuid)", &[(&id, Type::TEXT)])
        .await?;
    Ok(row.get(0))
}

/// Sets the visibility of a granted row while it is still `shown`; false when it is not.
pub(crate) async fn set_public(pipe: &Pipe, id: &str, public: bool, shown: bool) -> Result<bool, Error> {
    let updated = pipe
        .execute(
            "UPDATE tracker.projects SET public = $2 WHERE id = $1::uuid AND granted AND public = $3",
            &[(&id, Type::TEXT), (&public, Type::BOOL), (&shown, Type::BOOL)],
        )
        .await?;
    Ok(updated == 1)
}

/// What [`set_repository`] answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Relinked {
    Set,
    /// The row's link is no longer `shown` (or the row is gone or pending).
    Stale,
    /// Another project links the repository.
    Taken,
}

/// Sets the linked repository of a granted row (empty unlinks) while its link is still `shown`
/// (empty for none).
pub(crate) async fn set_repository(pipe: &Pipe, id: &str, shown: &str, repository: &str) -> Result<Relinked, Error> {
    let updated = pipe
        .execute(
            "UPDATE tracker.projects SET repository = NULLIF($2, '') \
             WHERE id = $1::uuid AND granted AND coalesce(repository, '') = $3",
            &[(&id, Type::TEXT), (&repository, Type::TEXT), (&shown, Type::TEXT)],
        )
        .await;
    match updated {
        Ok(1) => Ok(Relinked::Set),
        Ok(_) => Ok(Relinked::Stale),
        Err(e) if e.code() == Some(&SqlState::UNIQUE_VIOLATION) => Ok(Relinked::Taken),
        Err(e) => Err(e),
    }
}

/// Up to `limit` granted rows with a key after `after`, by key: every one when `all`, else the
/// public ones and those in `ids` (canonical uuids).
pub(crate) async fn page(
    pipe: &Pipe,
    all: bool,
    ids: &[String],
    after: &str,
    limit: i64,
) -> Result<Vec<ProjectRow>, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM tracker.projects \
         WHERE granted AND ($1 OR public OR id = ANY($2::uuid[])) AND key COLLATE \"C\" > $3 \
         ORDER BY key COLLATE \"C\" LIMIT $4"
    );
    let ids = ids.to_vec();
    let rows = pipe
        .query(
            &sql,
            &[
                (&all, Type::BOOL),
                (&ids, Type::TEXT_ARRAY),
                (&after, Type::TEXT),
                (&limit, Type::INT8),
            ],
        )
        .await?;
    Ok(rows.iter().map(ProjectRow::from_row).collect())
}
