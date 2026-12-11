//! The item rows, one statement per function on the pgpipe handle. Every project, area and user id
//! is a canonical uuid.

use pgpipe::tokio_postgres::types::Type;
use pgpipe::{Error, Pipe};

use crate::store::ProjectRow;

/// What a create stores; an empty `priority`, `area`, `delegate` or `on_behalf_of` is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewItem {
    pub(crate) project: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) item_type: String,
    pub(crate) priority: String,
    pub(crate) flags: Vec<String>,
    pub(crate) area: String,
    pub(crate) owner: String,
    pub(crate) delegate: String,
    pub(crate) actor: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// What [`create`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Created {
    Item { id: String, key: String, at: String },
    /// A user of the write is deleted.
    Purged(String),
    /// The project is gone.
    Gone,
    /// The project's registration is pending.
    Pending,
    /// `what` is no live row; `live` lists the live ones, empty when there are none.
    Refused { what: Refusal, live: String },
    /// A status `tracker.create_item` does not answer.
    Unexpected(String),
}

/// The live-row check a create failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Type,
    Priority,
    Flags,
    Area,
    AreaArchived,
}

/// An item row with its users as ids, `None` for none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ItemRow {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) project: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) item_type: String,
    pub(crate) priority: String,
    pub(crate) flags: Vec<String>,
    pub(crate) area: String,
    pub(crate) state: String,
    pub(crate) owner: Option<String>,
    pub(crate) delegate: Option<String>,
    pub(crate) created_by: Option<String>,
    pub(crate) on_behalf_of: Option<String>,
    /// The sweep cleared `on_behalf_of`.
    pub(crate) on_behalf_of_deleted: bool,
    pub(crate) model: String,
    pub(crate) version: i64,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

/// Creates the item in `tracker.create_item`'s one transaction (`item_schema.rs`).
pub(crate) async fn create(pipe: &Pipe, new: &NewItem) -> Result<Created, Error> {
    let sql = "SELECT out_status, out_detail, out_id, out_key, out_at FROM tracker.create_item(\
               $1::uuid, $2, $3, $4, NULLIF($5, ''), $6::text[], NULLIF($7, '')::uuid, $8::uuid, NULLIF($9, '')::uuid, \
               $10::uuid, NULLIF($11, '')::uuid, $12)";
    let row = pipe
        .query_one(
            sql,
            &[
                (&new.project, Type::TEXT),
                (&new.title, Type::TEXT),
                (&new.body, Type::TEXT),
                (&new.item_type, Type::TEXT),
                (&new.priority, Type::TEXT),
                (&new.flags, Type::TEXT_ARRAY),
                (&new.area, Type::TEXT),
                (&new.owner, Type::TEXT),
                (&new.delegate, Type::TEXT),
                (&new.actor, Type::TEXT),
                (&new.on_behalf_of, Type::TEXT),
                (&new.model, Type::TEXT),
            ],
        )
        .await?;
    let status: String = row.get(0);
    let detail: Option<String> = row.get(1);
    let refused = |what| Created::Refused { what, live: detail.clone().unwrap_or_default() };
    Ok(match status.as_str() {
        "ok" => Created::Item { id: row.get(2), key: row.get(3), at: row.get(4) },
        "purged" => Created::Purged(detail.unwrap_or_default()),
        "gone" => Created::Gone,
        "pending" => Created::Pending,
        "type" => refused(Refusal::Type),
        "priority" => refused(Refusal::Priority),
        "flags" => refused(Refusal::Flags),
        "area" => refused(Refusal::Area),
        "area-archived" => refused(Refusal::AreaArchived),
        _ => Created::Unexpected(status),
    })
}

/// The item `n` of the project keyed `project_key`, with its project's row.
pub(crate) async fn by_key(pipe: &Pipe, project_key: &str, n: i64) -> Result<Option<(ProjectRow, ItemRow)>, Error> {
    let sql = "SELECT p.id::text, p.key, p.name, p.description, p.public, p.registered_by::text, p.granted, \
               i.id::text, i.title, i.body, i.type, coalesce(i.priority, ''), i.flags, coalesce(i.area_id::text, ''), \
               i.state, i.owner::text, i.delegate::text, i.created_by::text, i.on_behalf_of::text, i.model, i.version, \
               tracker.utc_text(i.created_at), tracker.utc_text(i.updated_at), i.on_behalf_of_deleted \
               FROM tracker.items i JOIN tracker.projects p ON p.id = i.project_id WHERE p.key = $1 AND i.n = $2";
    let Some(row) = pipe.query_opt(sql, &[(&project_key, Type::TEXT), (&n, Type::INT8)]).await? else {
        return Ok(None);
    };
    let project = ProjectRow::from_row(&row);
    let item = ItemRow {
        id: row.get(7),
        key: format!("{}-{n}", project.key),
        project: project.id.clone(),
        title: row.get(8),
        body: row.get(9),
        item_type: row.get(10),
        priority: row.get(11),
        flags: row.get(12),
        area: row.get(13),
        state: row.get(14),
        owner: row.get(15),
        delegate: row.get(16),
        created_by: row.get(17),
        on_behalf_of: row.get(18),
        on_behalf_of_deleted: row.get(23),
        model: row.get(19),
        version: row.get(20),
        created_at: row.get(21),
        updated_at: row.get(22),
    };
    Ok(Some((project, item)))
}
