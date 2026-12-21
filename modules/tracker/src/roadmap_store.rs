//! The roadmap writes, one statement each on the pgpipe handle (`roadmap_schema.rs`), and the read of a project's
//! roadmaps. Every project, roadmap and
//! user id is a canonical uuid; an empty `on_behalf_of` is none.

use pgpipe::tokio_postgres::types::Type;
use pgpipe::tokio_postgres::Row;
use pgpipe::{Error, Pipe};

use crate::milestone_store::Writer;

const COLUMNS: &str =
    "out_status, out_detail, out_id, out_project, out_name, out_description, out_state, out_version, \
                       out_created_by, out_created_at, out_updated_at";

/// A roadmap as `tracker.roadmap_columns` reads it; `created_by` is `None` for a purged user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RoadmapRow {
    pub(crate) id: String,
    pub(crate) project: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) state: String,
    pub(crate) version: i64,
    pub(crate) created_by: Option<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

/// What a roadmap write answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RoadmapWritten {
    Row(Box<RoadmapRow>),
    /// The delete landed.
    Deleted,
    /// A user of the write has a tombstone.
    Purged(String),
    /// The project (create) or the roadmap in the project is not there.
    Gone,
    /// The roadmap is at this version.
    Stale(i64),
    Unchanged,
    /// The project holds the most roadmaps.
    Cap,
    Unexpected(String),
}

/// The roadmap in the `tracker.roadmap_columns` columns of `row` from `at` on.
fn roadmap_at(row: &Row, at: usize) -> RoadmapRow {
    RoadmapRow {
        id: row.get(at),
        project: row.get(at + 1),
        name: row.get(at + 2),
        description: row.get(at + 3),
        state: row.get(at + 4),
        version: row.get(at + 5),
        created_by: row.get(at + 6),
        created_at: row.get(at + 7),
        updated_at: row.get(at + 8),
    }
}

/// The roadmaps of `project`, only `roadmap` when it is not empty: open ones first by lowercase name, archived
/// ones after.
pub(crate) async fn listed(pipe: &Pipe, project: &str, roadmap: &str) -> Result<Vec<RoadmapRow>, Error> {
    let sql = "SELECT c.* FROM tracker.roadmaps r CROSS JOIN LATERAL tracker.roadmap_columns(r.id) c \
               WHERE r.project_id = $1::uuid AND ($2 = '' OR r.id = NULLIF($2, '')::uuid) \
               ORDER BY r.state = 'archived', lower(r.name), r.id";
    let rows = pipe
        .query(sql, &[(&project, Type::TEXT), (&roadmap, Type::TEXT)])
        .await?;
    Ok(rows.iter().map(|row| roadmap_at(row, 0)).collect())
}

fn written(row: &Row) -> RoadmapWritten {
    let status: String = row.get(0);
    let detail: Option<String> = row.get(1);
    match status.as_str() {
        "ok" if row.len() == 2 => RoadmapWritten::Deleted,
        "ok" => RoadmapWritten::Row(Box::new(roadmap_at(row, 2))),
        "purged" => RoadmapWritten::Purged(detail.unwrap_or_default()),
        "gone" => RoadmapWritten::Gone,
        "stale" => RoadmapWritten::Stale(detail.and_then(|d| d.parse().ok()).unwrap_or_default()),
        "unchanged" => RoadmapWritten::Unchanged,
        "cap" => RoadmapWritten::Cap,
        _ => RoadmapWritten::Unexpected(status),
    }
}

pub(crate) async fn create(
    pipe: &Pipe,
    project: &str,
    name: &str,
    description: &str,
    by: &Writer,
    cap: i32,
) -> Result<RoadmapWritten, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM tracker.create_roadmap($1::uuid, $2, $3, $4::uuid, NULLIF($5, '')::uuid, $6, $7)"
    );
    let row = pipe
        .query_one(
            &sql,
            &[
                (&project, Type::TEXT),
                (&name, Type::TEXT),
                (&description, Type::TEXT),
                (&by.actor, Type::TEXT),
                (&by.on_behalf_of, Type::TEXT),
                (&by.model, Type::TEXT),
                (&cap, Type::INT4),
            ],
        )
        .await?;
    Ok(written(&row))
}

/// The fields an edit changes; an empty one is not given and `clear` names the ones it clears.
pub(crate) struct Edit<'a> {
    pub(crate) name: &'a str,
    pub(crate) description: &'a str,
    pub(crate) clear: &'a [String],
}

pub(crate) async fn edit(
    pipe: &Pipe,
    project: &str,
    roadmap: &str,
    expected_version: i64,
    fields: &Edit<'_>,
    by: &Writer,
) -> Result<RoadmapWritten, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM tracker.edit_roadmap($1::uuid, $2::uuid, $3, NULLIF($4, ''), NULLIF($5, ''), \
         $6::text[], $7::uuid, NULLIF($8, '')::uuid, $9)"
    );
    let clear = fields.clear.to_vec();
    let row = pipe
        .query_one(
            &sql,
            &[
                (&project, Type::TEXT),
                (&roadmap, Type::TEXT),
                (&expected_version, Type::INT8),
                (&fields.name, Type::TEXT),
                (&fields.description, Type::TEXT),
                (&clear, Type::TEXT_ARRAY),
                (&by.actor, Type::TEXT),
                (&by.on_behalf_of, Type::TEXT),
                (&by.model, Type::TEXT),
            ],
        )
        .await?;
    Ok(written(&row))
}

pub(crate) async fn set_state(
    pipe: &Pipe,
    project: &str,
    roadmap: &str,
    expected_version: i64,
    state: &str,
    by: &Writer,
) -> Result<RoadmapWritten, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM tracker.set_roadmap_state($1::uuid, $2::uuid, $3, $4, $5::uuid, \
         NULLIF($6, '')::uuid, $7)"
    );
    let row = pipe
        .query_one(
            &sql,
            &[
                (&project, Type::TEXT),
                (&roadmap, Type::TEXT),
                (&expected_version, Type::INT8),
                (&state, Type::TEXT),
                (&by.actor, Type::TEXT),
                (&by.on_behalf_of, Type::TEXT),
                (&by.model, Type::TEXT),
            ],
        )
        .await?;
    Ok(written(&row))
}

pub(crate) async fn delete(
    pipe: &Pipe,
    project: &str,
    roadmap: &str,
    expected_version: i64,
    by: &Writer,
) -> Result<RoadmapWritten, Error> {
    let sql = "SELECT out_status, out_detail FROM tracker.delete_roadmap($1::uuid, $2::uuid, $3, $4::uuid, \
               NULLIF($5, '')::uuid, $6)";
    let row = pipe
        .query_one(
            sql,
            &[
                (&project, Type::TEXT),
                (&roadmap, Type::TEXT),
                (&expected_version, Type::INT8),
                (&by.actor, Type::TEXT),
                (&by.on_behalf_of, Type::TEXT),
                (&by.model, Type::TEXT),
            ],
        )
        .await?;
    Ok(written(&row))
}
