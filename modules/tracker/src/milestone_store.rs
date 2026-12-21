//! The milestone writes and reads, one statement each on the pgpipe handle (`milestone_schema.rs`). Every project,
//! milestone and user id is a canonical uuid; an empty `on_behalf_of` is none. A read keeps to the items whose
//! project the caller's [`Scope`] reads.

use std::collections::BTreeMap;

use opsapi::Error as OpsError;
use pgpipe::tokio_postgres::types::Type;
use pgpipe::tokio_postgres::Row;
use pgpipe::{Error, Pipe};
use trackerapi::{MilestoneItem, MILESTONE_ACTIVITY, MILESTONE_TOP_ITEMS};

use crate::history_store::{history_row, HistoryRow};
use crate::item_store::{self, Written};
use crate::link_store::Scope;
use crate::service::internal;

const COLUMNS: &str =
    "out_status, out_detail, out_id, out_project, out_title, out_description, out_due_date, out_state, \
                       out_version, out_created_by, out_created_at, out_updated_at, out_roadmap, out_roadmap_name";

/// A milestone as `tracker.milestone_columns` reads it; `created_by` is `None` for a purged user, `roadmap` the
/// id and name of its roadmap, `None` for none.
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
    pub(crate) roadmap: Option<(String, String)>,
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
    /// The roadmap to put the milestone on is not in the project.
    GoneRoadmap,
    /// The roadmap to put the milestone on is archived.
    ArchivedRoadmap,
    /// The milestone is at this version.
    Stale(i64),
    Unchanged,
    /// The project holds the most milestones.
    Cap,
    Unexpected(String),
}

/// The milestone in the `tracker.milestone_columns` columns of `row` from `at` on.
fn milestone_at(row: &Row, at: usize) -> MilestoneRow {
    MilestoneRow {
        id: row.get(at),
        project: row.get(at + 1),
        title: row.get(at + 2),
        description: row.get(at + 3),
        due_date: row.get(at + 4),
        state: row.get(at + 5),
        version: row.get(at + 6),
        created_by: row.get(at + 7),
        created_at: row.get(at + 8),
        updated_at: row.get(at + 9),
        roadmap: row
            .get::<_, Option<String>>(at + 10)
            .zip(row.get::<_, Option<String>>(at + 11)),
    }
}

fn written(row: &Row) -> MilestoneWritten {
    let status: String = row.get(0);
    let detail: Option<String> = row.get(1);
    match status.as_str() {
        "ok" if row.len() == 2 => MilestoneWritten::Deleted,
        "ok" => MilestoneWritten::Row(Box::new(milestone_at(row, 2))),
        "purged" => MilestoneWritten::Purged(detail.unwrap_or_default()),
        "gone" => MilestoneWritten::Gone,
        "gone-roadmap" => MilestoneWritten::GoneRoadmap,
        "archived-roadmap" => MilestoneWritten::ArchivedRoadmap,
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

/// The fields of a new milestone; an empty `due_date` or `roadmap` is none.
pub(crate) struct New<'a> {
    pub(crate) title: &'a str,
    pub(crate) description: &'a str,
    pub(crate) due_date: &'a str,
    pub(crate) roadmap: &'a str,
}

pub(crate) async fn create(
    pipe: &Pipe,
    project: &str,
    fields: &New<'_>,
    by: &Writer,
    cap: i32,
) -> Result<MilestoneWritten, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM tracker.create_milestone($1::uuid, $2, $3, NULLIF($4, '')::date, \
         NULLIF($5, '')::uuid, $6::uuid, NULLIF($7, '')::uuid, $8, $9)"
    );
    let row = pipe
        .query_one(
            &sql,
            &[
                (&project, Type::TEXT),
                (&fields.title, Type::TEXT),
                (&fields.description, Type::TEXT),
                (&fields.due_date, Type::TEXT),
                (&fields.roadmap, Type::TEXT),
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
    pub(crate) roadmap: &'a str,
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
         NULLIF($6, '')::date, NULLIF($7, '')::uuid, $8::text[], $9::uuid, NULLIF($10, '')::uuid, $11)"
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
                (&fields.roadmap, Type::TEXT),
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

/// Puts the item `item` keyed `key` of `project` on `milestone`, an empty one taking it off its milestone, in
/// `tracker.set_item_milestone`'s one transaction.
pub(crate) async fn set_item(
    pipe: &Pipe,
    item: &str,
    key: &str,
    project: &str,
    expected_version: i64,
    milestone: &str,
    by: &Writer,
) -> Result<Written, Error> {
    let sql = "SELECT * FROM tracker.set_item_milestone($1::uuid, $2::uuid, $3, NULLIF($4, '')::uuid, $5::uuid, \
               NULLIF($6, '')::uuid, $7)";
    let row = pipe
        .query_one(
            sql,
            &[
                (&item, Type::TEXT),
                (&project, Type::TEXT),
                (&expected_version, Type::INT8),
                (&milestone, Type::TEXT),
                (&by.actor, Type::TEXT),
                (&by.on_behalf_of, Type::TEXT),
                (&by.model, Type::TEXT),
            ],
        )
        .await?;
    Ok(item_store::written(&row, key, project))
}

/// A milestone with the counts of `tracker.milestone_rows` over the items on it the caller reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CountedRow {
    pub(crate) milestone: MilestoneRow,
    pub(crate) done: i64,
    pub(crate) total: i64,
    /// The not-done items of `total` by state.
    pub(crate) not_done: BTreeMap<String, i64>,
    pub(crate) top: Vec<MilestoneItem>,
}

fn unparsed(what: &'static str) -> impl Fn(serde_json::Error) -> OpsError {
    move |e| OpsError::internal(format!("tracker: the milestone {what} do not parse: {e}"))
}

/// The milestones of `project` in list order, only `milestone` when it is not empty.
pub(crate) async fn counted(
    pipe: &Pipe,
    project: &str,
    milestone: &str,
    scope: &Scope,
) -> Result<Vec<CountedRow>, OpsError> {
    let sql = "SELECT r.*, r.out_not_done::text, r.out_top::text \
               FROM tracker.milestone_rows($1::uuid, NULLIF($2, '')::uuid, $3, $4::text[]::uuid[], $5) r";
    let top = MILESTONE_TOP_ITEMS as i32;
    let rows = pipe
        .query(
            sql,
            &[
                (&project, Type::TEXT),
                (&milestone, Type::TEXT),
                (&scope.all, Type::BOOL),
                (&scope.readable, Type::TEXT_ARRAY),
                (&top, Type::INT4),
            ],
        )
        .await
        .map_err(internal)?;
    rows.iter()
        .map(|row| {
            let not_done: String = row.get(16);
            let top: String = row.get(17);
            Ok(CountedRow {
                milestone: milestone_at(row, 0),
                done: row.get(12),
                total: row.get(13),
                not_done: serde_json::from_str(&not_done).map_err(unparsed("state counts"))?,
                top: serde_json::from_str(&top).map_err(unparsed("top items"))?,
            })
        })
        .collect()
}

/// The items of `project` in no closed state that are on no milestone.
pub(crate) async fn unassigned_open(pipe: &Pipe, project: &str) -> Result<i64, OpsError> {
    let sql = "SELECT count(*) FROM tracker.items i \
               WHERE i.project_id = $1::uuid AND i.state NOT IN ('done', 'obsolete', 'duplicate') \
                 AND NOT EXISTS (SELECT 1 FROM tracker.links l \
                                 WHERE l.from_kind = 'item' AND l.from_id = i.id::text AND l.kind = 'milestone')";
    let row = pipe.query_one(sql, &[(&project, Type::TEXT)]).await.map_err(internal)?;
    Ok(row.get(0))
}

/// The titles of the milestones of `project`, by lowercase title.
pub(crate) async fn titles(pipe: &Pipe, project: &str) -> Result<Vec<String>, OpsError> {
    let sql = "SELECT title FROM tracker.milestones WHERE project_id = $1::uuid ORDER BY lower(title)";
    let rows = pipe.query(sql, &[(&project, Type::TEXT)]).await.map_err(internal)?;
    Ok(rows.iter().map(|row| row.get(0)).collect())
}

/// The items on `milestone` whose project `scope` reads.
const ON_MILESTONE: &str = "SELECT i.id, i.n, p.key AS project_key, p.id AS project_id \
    FROM tracker.links ml \
    JOIN tracker.items i ON i.id = CASE WHEN ml.from_kind = 'item' THEN ml.from_id::uuid END \
    JOIN tracker.projects p ON p.id = i.project_id \
    WHERE ml.to_kind = 'milestone' AND ml.to_id = $1 AND ml.kind = 'milestone' AND ml.from_kind = 'item' \
      AND tracker.project_readable(p.granted, p.public, p.id, $2, $3::text[]::uuid[])";

/// A plan with `addresses` links to items on a milestone, as [`plans`] reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlanRow {
    pub(crate) slug: String,
    pub(crate) title: String,
    pub(crate) status: String,
    pub(crate) done_steps: i64,
    pub(crate) total_steps: i64,
    pub(crate) addressed: Vec<String>,
}

/// The plans the caller reads whose `addresses` links name an item on `milestone` it reads, by slug, each with its
/// `part-of` step tasks the caller reads and the keys it addresses on the milestone, by key number.
pub(crate) async fn plans(pipe: &Pipe, milestone: &str, scope: &Scope) -> Result<Vec<PlanRow>, OpsError> {
    let sql = format!(
        "WITH on_it AS ({ON_MILESTONE}), \
         addressed AS ( \
             SELECT DISTINCT d.id AS document_id, o.project_key, o.n \
             FROM on_it o \
             JOIN tracker.links a ON a.to_kind = 'item' AND a.to_id = o.id::text AND a.kind = 'addresses' \
                                 AND a.from_kind = 'document' \
             JOIN tracker.documents d ON d.id = CASE WHEN a.from_kind = 'document' THEN a.from_id::uuid END \
             JOIN tracker.projects dp ON dp.id = d.project_id \
             WHERE d.doc_type = 'plan' \
               AND tracker.project_readable(dp.granted, dp.public, dp.id, $2, $3::text[]::uuid[])), \
         steps AS ( \
             SELECT s.to_id AS document_id, count(*) FILTER (WHERE t.state = 'done') AS done, count(*) AS total \
             FROM tracker.links s \
             JOIN tracker.items t ON t.id = CASE WHEN s.from_kind = 'item' THEN s.from_id::uuid END \
             JOIN tracker.projects tp ON tp.id = t.project_id \
             WHERE s.to_kind = 'document' AND s.kind = 'part-of' AND s.from_kind = 'item' \
               AND s.to_id IN (SELECT document_id::text FROM addressed) \
               AND tracker.project_readable(tp.granted, tp.public, tp.id, $2, $3::text[]::uuid[]) \
             GROUP BY s.to_id) \
         SELECT d.slug, d.title, d.status, coalesce(max(st.done), 0), coalesce(max(st.total), 0), \
                array_agg(x.project_key || '-' || x.n ORDER BY x.n, x.project_key) \
         FROM addressed x \
         JOIN tracker.documents d ON d.id = x.document_id \
         LEFT JOIN steps st ON st.document_id = d.id::text \
         GROUP BY d.id, d.slug, d.title, d.status \
         ORDER BY d.slug, d.id"
    );
    let rows = pipe
        .query(
            &sql,
            &[
                (&milestone, Type::TEXT),
                (&scope.all, Type::BOOL),
                (&scope.readable, Type::TEXT_ARRAY),
            ],
        )
        .await
        .map_err(internal)?;
    Ok(rows
        .iter()
        .map(|row| PlanRow {
            slug: row.get(0),
            title: row.get(1),
            status: row.get(2),
            done_steps: row.get(3),
            total_steps: row.get(4),
            addressed: row.get(5),
        })
        .collect())
}

/// A history row of a milestone (`item` and `project` empty) or of an item on it (`item` its key, `project` its
/// project's id).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActivityRow {
    pub(crate) item: String,
    pub(crate) project: String,
    pub(crate) row: HistoryRow,
}

/// The newest [`MILESTONE_ACTIVITY`] rows of the history of `milestone` and of the items on it the caller reads,
/// newest first.
pub(crate) async fn activity(pipe: &Pipe, milestone: &str, scope: &Scope) -> Result<Vec<ActivityRow>, OpsError> {
    let sql = format!(
        "WITH on_it AS ({ON_MILESTONE}), \
         rows AS ( \
             (SELECT '' AS item, '' AS project, h.version, h.actor, h.on_behalf_of, h.on_behalf_of_deleted, h.model, h.at, h.reason, \
                     h.changes, NULL::text AS operator \
              FROM tracker.milestone_history h WHERE h.milestone_id = $1::uuid \
              ORDER BY h.at DESC, h.version DESC LIMIT $4) \
             UNION ALL \
             (SELECT o.project_key || '-' || o.n, o.project_id::text, h.version, h.actor, h.on_behalf_of, h.on_behalf_of_deleted, h.model, \
                     h.at, h.reason, h.changes, h.operator \
              FROM on_it o JOIN tracker.item_history h ON h.item_id = o.id \
              ORDER BY h.at DESC, h.version DESC LIMIT $4)) \
         SELECT r.item, r.project, r.version, r.actor::text, r.on_behalf_of::text, r.on_behalf_of_deleted, r.model, \
                tracker.utc_text(r.at), r.reason, r.changes::text, r.operator \
         FROM rows r ORDER BY r.at DESC, r.item, r.version DESC LIMIT $4"
    );
    let limit = MILESTONE_ACTIVITY as i64;
    let rows = pipe
        .query(
            &sql,
            &[
                (&milestone, Type::TEXT),
                (&scope.all, Type::BOOL),
                (&scope.readable, Type::TEXT_ARRAY),
                (&limit, Type::INT8),
            ],
        )
        .await
        .map_err(internal)?;
    rows.iter()
        .map(|row| {
            Ok(ActivityRow {
                item: row.get(0),
                project: row.get(1),
                row: history_row(row, 2)?,
            })
        })
        .collect()
}
