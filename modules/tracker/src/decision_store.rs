//! The decision rows `get` and `decisions` read, one statement per function on the pgpipe handle;
//! the writes are the functions of `decision_schema.rs`. A decision's `n` orders it.

use pgpipe::tokio_postgres::types::Type;
use pgpipe::tokio_postgres::Row;
use pgpipe::{Error, Pipe};
use trackerapi::MAX_SHOWN;

/// A decision row with its users as ids, `None` for none or a purged user, and its item's `n` or its document's slug.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DecisionRow {
    pub(crate) n: i64,
    /// `None` for a decision on a document.
    pub(crate) item_n: Option<i64>,
    /// `None` for a decision on an item.
    pub(crate) document: Option<String>,
    pub(crate) id: String,
    pub(crate) recorded_by: Option<String>,
    pub(crate) on_behalf_of: Option<String>,
    pub(crate) on_behalf_of_deleted: bool,
    pub(crate) model: String,
    pub(crate) decided_by: Option<String>,
    pub(crate) decided_at: String,
    pub(crate) what: String,
    pub(crate) quote: String,
}

/// The decisions of a project `decisions` keeps: an empty list is no filter, else every value must hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DecisionFilter {
    /// Item numbers in the project.
    pub(crate) items: Vec<i64>,
    /// Document slugs in the project.
    pub(crate) docs: Vec<String>,
    /// User ids.
    pub(crate) deciders: Vec<String>,
}

const COLUMNS: &str =
    "d.n, i.n, doc.slug, d.id::text, d.recorded_by::text, d.on_behalf_of::text, d.on_behalf_of_deleted, d.model, \
                       d.decided_by::text, tracker.utc_text(d.decided_at), d.what, d.quote \
                       FROM tracker.decisions d LEFT JOIN tracker.items i ON i.id = d.item_id \
                       LEFT JOIN tracker.documents doc ON doc.id = d.document_id";

fn row_of(row: &Row) -> DecisionRow {
    DecisionRow {
        n: row.get(0),
        item_n: row.get(1),
        document: row.get(2),
        id: row.get(3),
        recorded_by: row.get(4),
        on_behalf_of: row.get(5),
        on_behalf_of_deleted: row.get(6),
        model: row.get(7),
        decided_by: row.get(8),
        decided_at: row.get(9),
        what: row.get(10),
        quote: row.get(11),
    }
}

/// [`MAX_SHOWN`] and one more, to tell whether more exist.
const SHOWN_LIMIT: i64 = MAX_SHOWN as i64 + 1;

/// The newest [`MAX_SHOWN`] decisions of `item`, oldest first, and whether older ones exist.
pub(crate) async fn of_item(pipe: &Pipe, item: &str) -> Result<(Vec<DecisionRow>, bool), Error> {
    let sql = format!("SELECT {COLUMNS} WHERE d.item_id = $1::uuid ORDER BY d.n DESC LIMIT $2");
    let rows = pipe
        .query(&sql, &[(&item, Type::TEXT), (&SHOWN_LIMIT, Type::INT8)])
        .await?;
    let mut decisions: Vec<DecisionRow> = rows.iter().map(row_of).collect();
    let more = decisions.len() > MAX_SHOWN;
    decisions.truncate(MAX_SHOWN);
    decisions.reverse();
    Ok((decisions, more))
}

/// The newest [`MAX_SHOWN`] decisions of `document`, oldest first, and whether older ones exist.
pub(crate) async fn of_document(pipe: &Pipe, document: &str) -> Result<(Vec<DecisionRow>, bool), Error> {
    let sql = format!("SELECT {COLUMNS} WHERE d.document_id = $1::uuid ORDER BY d.n DESC LIMIT $2");
    let rows = pipe
        .query(&sql, &[(&document, Type::TEXT), (&SHOWN_LIMIT, Type::INT8)])
        .await?;
    let mut decisions: Vec<DecisionRow> = rows.iter().map(row_of).collect();
    let more = decisions.len() > MAX_SHOWN;
    decisions.truncate(MAX_SHOWN);
    decisions.reverse();
    Ok((decisions, more))
}

/// The decisions of `project` that `filter` keeps below `before`, newest first, at most `limit`.
pub(crate) async fn of_project(
    pipe: &Pipe,
    project: &str,
    filter: &DecisionFilter,
    before: i64,
    limit: i64,
) -> Result<Vec<DecisionRow>, Error> {
    let sql = format!(
        "SELECT {COLUMNS} WHERE d.project_id = $1::uuid AND d.n < $2 AND i.n = ALL($3::int8[]) \
         AND doc.slug = ALL($4::text[]) AND d.decided_by = ALL($5::text[]::uuid[]) ORDER BY d.n DESC LIMIT $6"
    );
    let rows = pipe
        .query(
            &sql,
            &[
                (&project, Type::TEXT),
                (&before, Type::INT8),
                (&filter.items, Type::INT8_ARRAY),
                (&filter.docs, Type::TEXT_ARRAY),
                (&filter.deciders, Type::TEXT_ARRAY),
                (&limit, Type::INT8),
            ],
        )
        .await?;
    Ok(rows.iter().map(row_of).collect())
}
