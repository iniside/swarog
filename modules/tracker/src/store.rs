//! The project rows, one autocommit statement per function on the pgpipe handle.

use pgpipe::tokio_postgres::types::Type;
use pgpipe::tokio_postgres::Row;
use pgpipe::{Error, Pipe};

const COLUMNS: &str = "id::text, key, name, description, public, registered_by::text, granted";

/// A `tracker.projects` row; `granted` false is a registration of `registered_by` whose
/// creator grant has not been marked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectRow {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) public: bool,
    pub(crate) registered_by: String,
    pub(crate) granted: bool,
}

impl ProjectRow {
    fn from_row(row: &Row) -> ProjectRow {
        ProjectRow {
            id: row.get(0),
            key: row.get(1),
            name: row.get(2),
            description: row.get(3),
            public: row.get(4),
            registered_by: row.get(5),
            granted: row.get(6),
        }
    }
}

/// What a create asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewProject {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) public: bool,
}

/// Inserts a pending row of `by`; `None` when another row holds the key.
pub(crate) async fn insert(pipe: &Pipe, new: &NewProject, by: &str) -> Result<Option<ProjectRow>, Error> {
    let sql = format!(
        "INSERT INTO tracker.projects (id, key, name, description, public, registered_by) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5::uuid) ON CONFLICT (key) DO NOTHING RETURNING {COLUMNS}"
    );
    let row = pipe
        .query_opt(
            &sql,
            &[
                (&new.key, Type::TEXT),
                (&new.name, Type::TEXT),
                (&new.description, Type::TEXT),
                (&new.public, Type::BOOL),
                (&by, Type::TEXT),
            ],
        )
        .await?;
    Ok(row.as_ref().map(ProjectRow::from_row))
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

/// Marks the row granted; `None` when it is gone.
pub(crate) async fn mark_granted(pipe: &Pipe, id: &str) -> Result<Option<ProjectRow>, Error> {
    let sql = format!("UPDATE tracker.projects SET granted = true WHERE id = $1::uuid RETURNING {COLUMNS}");
    let row = pipe.query_opt(&sql, &[(&id, Type::TEXT)]).await?;
    Ok(row.as_ref().map(ProjectRow::from_row))
}

/// Sets the fields of `new` but its key on the row while it is a pending registration of `by`;
/// `None` when it is not.
pub(crate) async fn update_pending(pipe: &Pipe, id: &str, by: &str, new: &NewProject) -> Result<Option<ProjectRow>, Error> {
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
    let deleted = pipe.execute("DELETE FROM tracker.projects WHERE id = $1::uuid", &[(&id, Type::TEXT)]).await?;
    Ok(deleted == 1)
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

/// Up to `limit` granted rows with a key after `after`, by key: every one when `all`, else the
/// public ones and those in `ids` (canonical uuids).
pub(crate) async fn page(pipe: &Pipe, all: bool, ids: &[String], after: &str, limit: i64) -> Result<Vec<ProjectRow>, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM tracker.projects \
         WHERE granted AND ($1 OR public OR id = ANY($2::uuid[])) AND key COLLATE \"C\" > $3 \
         ORDER BY key COLLATE \"C\" LIMIT $4"
    );
    let ids = ids.to_vec();
    let rows = pipe
        .query(
            &sql,
            &[(&all, Type::BOOL), (&ids, Type::TEXT_ARRAY), (&after, Type::TEXT), (&limit, Type::INT8)],
        )
        .await?;
    Ok(rows.iter().map(ProjectRow::from_row).collect())
}
