//! The milestone writes, one statement each on the pgpipe handle (`milestone_schema.rs`). Every project, milestone and
//! user id is a canonical uuid; an empty `on_behalf_of` is none.

use pgpipe::tokio_postgres::Row;
use pgpipe::tokio_postgres::types::Type;
use pgpipe::{Error, Pipe};

const COLUMNS: &str = "out_status, out_detail, out_id, out_project, out_title, out_description, out_due_date, out_state, \
                       out_version, out_created_by, out_created_at, out_updated_at";

/// A milestone as `tracker.milestone_columns` reads it; `created_by` is `None` for a purged user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MilestoneRow {
    pub(crate) id: String,
    pub(crate) project: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) due_date: String,
    pub(crate) state: String,
    pub(crate) version: i64,
    pub(crate) created_by: Option<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

/// What a milestone write answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MilestoneWritten {
    Row(Box<MilestoneRow>),
    /// The delete landed.
    Deleted,
    /// A user of the write has a tombstone.
    Purged(String),
    /// The project (create) or the milestone in the project is not there.
    Gone,
    /// The milestone is at this version.
    Stale(i64),
    Unchanged,
    /// The project holds the most milestones.
    Cap,
    Unexpected(String),
}

fn written(row: &Row) -> MilestoneWritten {
    let status: String = row.get(0);
    let detail: Option<String> = row.get(1);
    match status.as_str() {
        "ok" if row.len() == 2 => MilestoneWritten::Deleted,
        "ok" => MilestoneWritten::Row(Box::new(MilestoneRow {
            id: row.get(2),
            project: row.get(3),
            title: row.get(4),
            description: row.get(5),
            due_date: row.get(6),
            state: row.get(7),
            version: row.get(8),
            created_by: row.get(9),
            created_at: row.get(10),
            updated_at: row.get(11),
        })),
        "purged" => MilestoneWritten::Purged(detail.unwrap_or_default()),
        "gone" => MilestoneWritten::Gone,
        "stale" => MilestoneWritten::Stale(detail.and_then(|d| d.parse().ok()).unwrap_or_default()),
        "unchanged" => MilestoneWritten::Unchanged,
        "cap" => MilestoneWritten::Cap,
        _ => MilestoneWritten::Unexpected(status),
    }
}

/// What a write stores beside its fields.
pub(crate) struct Writer {
    pub(crate) actor: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// An empty `due_date` is none.
pub(crate) async fn create(
    pipe: &Pipe,
    project: &str,
    title: &str,
    description: &str,
    due_date: &str,
    by: &Writer,
    cap: i32,
) -> Result<MilestoneWritten, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM tracker.create_milestone($1::uuid, $2, $3, NULLIF($4, '')::date, $5::uuid, \
         NULLIF($6, '')::uuid, $7, $8)"
    );
    let row = pipe
        .query_one(
            &sql,
            &[
                (&project, Type::TEXT),
                (&title, Type::TEXT),
                (&description, Type::TEXT),
                (&due_date, Type::TEXT),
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
    pub(crate) title: &'a str,
    pub(crate) description: &'a str,
    pub(crate) due_date: &'a str,
    pub(crate) clear: &'a [String],
}

pub(crate) async fn edit(
    pipe: &Pipe,
    project: &str,
    milestone: &str,
    expected_version: i64,
    fields: &Edit<'_>,
    by: &Writer,
) -> Result<MilestoneWritten, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM tracker.edit_milestone($1::uuid, $2::uuid, $3, NULLIF($4, ''), NULLIF($5, ''), \
         NULLIF($6, '')::date, $7::text[], $8::uuid, NULLIF($9, '')::uuid, $10)"
    );
    let clear = fields.clear.to_vec();
    let row = pipe
        .query_one(
            &sql,
            &[
                (&project, Type::TEXT),
                (&milestone, Type::TEXT),
                (&expected_version, Type::INT8),
                (&fields.title, Type::TEXT),
                (&fields.description, Type::TEXT),
                (&fields.due_date, Type::TEXT),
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
    milestone: &str,
    expected_version: i64,
    state: &str,
    by: &Writer,
) -> Result<MilestoneWritten, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM tracker.set_milestone_state($1::uuid, $2::uuid, $3, $4, $5::uuid, \
         NULLIF($6, '')::uuid, $7)"
    );
    let row = pipe
        .query_one(
            &sql,
            &[
                (&project, Type::TEXT),
                (&milestone, Type::TEXT),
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
    milestone: &str,
    expected_version: i64,
    by: &Writer,
) -> Result<MilestoneWritten, Error> {
    let sql = "SELECT out_status, out_detail FROM tracker.delete_milestone($1::uuid, $2::uuid, $3, $4::uuid, \
               NULLIF($5, '')::uuid, $6)";
    let row = pipe
        .query_one(
            sql,
            &[
                (&project, Type::TEXT),
                (&milestone, Type::TEXT),
                (&expected_version, Type::INT8),
                (&by.actor, Type::TEXT),
                (&by.on_behalf_of, Type::TEXT),
                (&by.model, Type::TEXT),
            ],
        )
        .await?;
    Ok(written(&row))
}
