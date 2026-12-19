//! The area rows of a project, one autocommit statement per function on the pgpipe handle. Every
//! `project` and `area` is a canonical uuid.

use std::collections::HashMap;

use pgpipe::tokio_postgres::types::Type;
use pgpipe::tokio_postgres::Row;
use pgpipe::{Error, Pipe};

const COLUMNS: &str = "id::text, name, archived";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AreaRow {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) archived: bool,
}

impl AreaRow {
    fn from_row(row: &Row) -> AreaRow {
        AreaRow {
            id: row.get(0),
            name: row.get(1),
            archived: row.get(2),
        }
    }
}

pub(crate) async fn list(pipe: &Pipe, project: &str) -> Result<Vec<AreaRow>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM tracker.areas WHERE project_id = $1::uuid ORDER BY name COLLATE \"C\"");
    let rows = pipe.query(&sql, &[(&project, Type::TEXT)]).await?;
    Ok(rows.iter().map(AreaRow::from_row).collect())
}

/// The names of the areas `(project, area)` that are areas of their project, keyed by the pair.
pub(crate) async fn names(pipe: &Pipe, areas: &[(String, String)]) -> Result<HashMap<(String, String), String>, Error> {
    let (projects, ids): (Vec<&str>, Vec<&str>) = areas.iter().map(|(p, a)| (p.as_str(), a.as_str())).unzip();
    let sql = "SELECT a.project_id::text, a.id::text, a.name FROM tracker.areas a \
               JOIN unnest($1::text[]::uuid[], $2::text[]::uuid[]) AS w(project, id) \
               ON a.project_id = w.project AND a.id = w.id";
    let rows = pipe
        .query(sql, &[(&projects, Type::TEXT_ARRAY), (&ids, Type::TEXT_ARRAY)])
        .await?;
    Ok(rows.iter().map(|r| ((r.get(0), r.get(1)), r.get(2))).collect())
}

/// Adds an area to the granted project; `None` when the project is not one. A name the project
/// already holds is the unique violation of `areas_project_name_idx`.
pub(crate) async fn insert(pipe: &Pipe, project: &str, name: &str) -> Result<Option<AreaRow>, Error> {
    let sql = format!(
        "INSERT INTO tracker.areas (id, project_id, name) \
         SELECT gen_random_uuid(), id, $2 FROM tracker.projects WHERE id = $1::uuid AND granted RETURNING {COLUMNS}"
    );
    let row = pipe
        .query_opt(&sql, &[(&project, Type::TEXT), (&name, Type::TEXT)])
        .await?;
    Ok(row.as_ref().map(AreaRow::from_row))
}

pub(crate) async fn by_id(pipe: &Pipe, project: &str, area: &str) -> Result<Option<AreaRow>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM tracker.areas WHERE id = $2::uuid AND project_id = $1::uuid");
    let row = pipe
        .query_opt(&sql, &[(&project, Type::TEXT), (&area, Type::TEXT)])
        .await?;
    Ok(row.as_ref().map(AreaRow::from_row))
}

/// Renames the area while it is not archived; `None` when it is archived or the project lacks it.
pub(crate) async fn rename(pipe: &Pipe, project: &str, area: &str, name: &str) -> Result<Option<AreaRow>, Error> {
    let sql = format!(
        "UPDATE tracker.areas SET name = $3 WHERE id = $2::uuid AND project_id = $1::uuid AND NOT archived \
         RETURNING {COLUMNS}"
    );
    let row = pipe
        .query_opt(
            &sql,
            &[(&project, Type::TEXT), (&area, Type::TEXT), (&name, Type::TEXT)],
        )
        .await?;
    Ok(row.as_ref().map(AreaRow::from_row))
}

/// Archives the area; false when the project lacks it.
pub(crate) async fn archive(pipe: &Pipe, project: &str, area: &str) -> Result<bool, Error> {
    let updated = pipe
        .execute(
            "UPDATE tracker.areas SET archived = true WHERE id = $2::uuid AND project_id = $1::uuid",
            &[(&project, Type::TEXT), (&area, Type::TEXT)],
        )
        .await?;
    Ok(updated == 1)
}
