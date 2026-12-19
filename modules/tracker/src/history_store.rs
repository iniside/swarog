//! The item history rows (`trackerapi::Items::item_history`), one statement per function on the pgpipe handle.

use std::collections::{BTreeMap, HashMap};

use authzapi::Principal;
use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use pgpipe::tokio_postgres::Row;
use pgpipe::Pipe;
use trackerapi::{ItemHistoryEntry, ItemHistoryPage};

use crate::area_store;
use crate::link_store::Scope;
use crate::links::person;
use crate::members::UNKNOWN_USER_NAME;
use crate::query::{check_cursor_cap, decode_tagged_cursor, encode_cursor, page_limit};
use crate::service::{internal, is_uuid, Projects};

const HISTORY_CURSOR_TAG: &str = "history";
const HISTORY_USER_FIELDS: [&str; 4] = ["owner", "delegate", "claimed_by", "claimed_for"];

/// One row of `tracker.item_history` with users as raw ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryRow {
    pub(crate) version: i64,
    pub(crate) actor: Option<String>,
    pub(crate) on_behalf_of: Option<String>,
    pub(crate) on_behalf_of_deleted: bool,
    pub(crate) model: String,
    pub(crate) at: String,
    pub(crate) reason: String,
    pub(crate) changes: BTreeMap<String, Vec<serde_json::Value>>,
    pub(crate) operator: Option<String>,
}

/// Up to `limit` history rows of `item` below `before` (0 for the newest), newest version first.
pub(crate) async fn page(pipe: &Pipe, item: &str, before: i64, limit: i64) -> Result<Vec<HistoryRow>, Error> {
    let sql = "SELECT h.version, h.actor::text, h.on_behalf_of::text, h.on_behalf_of_deleted, h.model, \
               tracker.utc_text(h.at), h.reason, h.changes::text, h.operator \
               FROM tracker.item_history h \
               WHERE h.item_id = $1::uuid AND ($2 = 0 OR h.version < $2) \
               ORDER BY h.version DESC LIMIT $3";
    let rows = pipe
        .query(sql, &[(&item, Type::TEXT), (&before, Type::INT8), (&limit, Type::INT8)])
        .await
        .map_err(internal)?;
    rows.iter().map(|row| history_row(row, 0)).collect()
}

/// The history row whose version, actor, on_behalf_of, on_behalf_of_deleted, model, `utc_text` at, reason,
/// changes as text and operator are the columns of `row` from `at` on.
pub(crate) fn history_row(row: &Row, at: usize) -> Result<HistoryRow, Error> {
    let changes_text: String = row.get(at + 7);
    let changes: BTreeMap<String, Vec<serde_json::Value>> = serde_json::from_str(&changes_text)
        .map_err(|e| Error::internal(format!("tracker: stored history changes do not parse: {e}")))?;
    Ok(HistoryRow {
        version: row.get(at),
        actor: row.get(at + 1),
        on_behalf_of: row.get(at + 2),
        on_behalf_of_deleted: row.get(at + 3),
        model: row.get(at + 4),
        at: row.get(at + 5),
        reason: row.get(at + 6),
        changes,
        operator: row.get(at + 8),
    })
}

/// Maps readable item ids in `ids` to their `KEY-n` item keys; private or missing items are omitted.
pub(crate) async fn readable_item_keys(
    pipe: &Pipe,
    ids: &[String],
    scope: &Scope,
) -> Result<HashMap<String, String>, Error> {
    let valid: Vec<String> = ids.iter().filter(|id| is_uuid(id)).cloned().collect();
    if valid.is_empty() {
        return Ok(HashMap::new());
    }
    let sql = "SELECT i.id::text, p.key || '-' || i.n \
               FROM tracker.items i \
               JOIN tracker.projects p ON p.id = i.project_id \
               WHERE i.id = ANY($1::text[]::uuid[]) \
                 AND tracker.project_readable(p.granted, p.public, p.id, $2, $3::text[]::uuid[])";
    let rows = pipe
        .query(
            sql,
            &[
                (&valid, Type::TEXT_ARRAY),
                (&scope.all, Type::BOOL),
                (&scope.readable, Type::TEXT_ARRAY),
            ],
        )
        .await
        .map_err(internal)?;
    Ok(rows
        .iter()
        .map(|r| (r.get::<_, String>(0), r.get::<_, String>(1)))
        .collect())
}

/// Maps readable document ids in `ids` to their `slug`; private or missing documents are omitted.
pub(crate) async fn readable_doc_slugs(
    pipe: &Pipe,
    ids: &[String],
    scope: &Scope,
) -> Result<HashMap<String, String>, Error> {
    let valid: Vec<String> = ids.iter().filter(|id| is_uuid(id)).cloned().collect();
    if valid.is_empty() {
        return Ok(HashMap::new());
    }
    let sql = "SELECT d.id::text, d.slug \
               FROM tracker.documents d \
               JOIN tracker.projects p ON p.id = d.project_id \
               WHERE d.id = ANY($1::text[]::uuid[]) \
                 AND tracker.project_readable(p.granted, p.public, p.id, $2, $3::text[]::uuid[])";
    let rows = pipe
        .query(
            sql,
            &[
                (&valid, Type::TEXT_ARRAY),
                (&scope.all, Type::BOOL),
                (&scope.readable, Type::TEXT_ARRAY),
            ],
        )
        .await
        .map_err(internal)?;
    Ok(rows
        .iter()
        .map(|r| (r.get::<_, String>(0), r.get::<_, String>(1)))
        .collect())
}

impl Projects {
    /// One page of `key`'s history, newest version first; `None` is the anonymous caller.
    pub(crate) async fn item_history_page(
        &self,
        caller: Option<&Principal>,
        key: String,
        cursor: String,
        limit: i64,
    ) -> Result<ItemHistoryPage, Error> {
        check_cursor_cap(&cursor)?;
        let limit = page_limit(limit)?;
        let (project, held, item) = self.readable_item_to(caller, &key).await?;
        let before = decode_tagged_cursor(&cursor, &item.id, HISTORY_CURSOR_TAG)?.unwrap_or(0);
        let mut rows = page(&self.pipe, &item.id, before, limit + 1).await?;
        let has_more = rows.len() as i64 > limit;
        if has_more {
            rows.truncate(limit as usize);
        }
        let next = if has_more {
            rows.last()
                .map(|r| encode_cursor(&format!("{}|{HISTORY_CURSOR_TAG}", item.id), r.version))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let rows: Vec<(String, HistoryRow)> = rows.into_iter().map(|r| (project.id.clone(), r)).collect();
        let refs = collect_history_refs(&rows);
        // Only link ends are read through the scope.
        let scope = match refs.items.is_empty() && refs.docs.is_empty() {
            true => Scope::default(),
            false => self.read_scope_to(caller, &held, &project.id).await?,
        };
        let entries = self.entries_of(rows, refs, &scope).await?;
        Ok(ItemHistoryPage { entries, next })
    }

    /// `rows`, each with its item's project, as a caller whose `scope` it is reads them: users by handle, areas
    /// by name in the row's project, and item and document link ends by key and slug, an end it cannot read left
    /// out.
    pub(crate) async fn history_entries(
        &self,
        rows: Vec<(String, HistoryRow)>,
        scope: &Scope,
    ) -> Result<Vec<ItemHistoryEntry>, Error> {
        let refs = collect_history_refs(&rows);
        self.entries_of(rows, refs, scope).await
    }

    async fn entries_of(
        &self,
        rows: Vec<(String, HistoryRow)>,
        refs: HistoryRefs,
        scope: &Scope,
    ) -> Result<Vec<ItemHistoryEntry>, Error> {
        let handles = self.handles(refs.users).await?;
        let areas = match refs.areas.is_empty() {
            true => HashMap::new(),
            false => area_store::names(&self.pipe, &refs.areas).await.map_err(internal)?,
        };
        let (item_keys, doc_slugs) = tokio::try_join!(
            readable_item_keys(&self.pipe, &refs.items, scope),
            readable_doc_slugs(&self.pipe, &refs.docs, scope),
        )?;
        Ok(rows
            .into_iter()
            .map(|(project, r)| history_entry_of(r, &project, &handles, &areas, &item_keys, &doc_slugs))
            .collect())
    }
}

/// The users, `(project, area)` pairs and item and document link ends a history page names.
struct HistoryRefs {
    users: Vec<String>,
    areas: Vec<(String, String)>,
    items: Vec<String>,
    docs: Vec<String>,
}

fn collect_history_refs(rows: &[(String, HistoryRow)]) -> HistoryRefs {
    let mut user_ids = Vec::new();
    let mut areas = Vec::new();
    let mut item_ids = Vec::new();
    let mut doc_ids = Vec::new();
    for (project, row) in rows {
        user_ids.extend(row.actor.iter().cloned());
        user_ids.extend(row.on_behalf_of.iter().cloned());
        for field in HISTORY_USER_FIELDS {
            if let Some(pair) = row.changes.get(field) {
                for val in pair {
                    if let Some(id) = val.as_str().filter(|s| !s.is_empty()) {
                        user_ids.push(id.to_string());
                    }
                }
            }
        }
        if let Some(pair) = row.changes.get("area") {
            for id in pair.iter().filter_map(|v| v.as_str()).filter(|s| is_uuid(s)) {
                areas.push((project.clone(), id.to_string()));
            }
        }
        if let Some(pair) = row.changes.get("links") {
            for side in pair {
                if let Some(entries) = side.as_array() {
                    for entry in entries {
                        let kind = entry.get("to_kind").and_then(|v| v.as_str());
                        let to = entry.get("to").and_then(|v| v.as_str());
                        match (kind, to) {
                            (Some("item"), Some(id)) => item_ids.push(id.to_string()),
                            (Some("document"), Some(id)) => doc_ids.push(id.to_string()),
                            _ => {}
                        }
                    }
                }
            }
        }
    }
    for ids in [&mut user_ids, &mut item_ids, &mut doc_ids] {
        ids.sort();
        ids.dedup();
    }
    areas.sort();
    areas.dedup();
    HistoryRefs {
        users: user_ids,
        areas,
        items: item_ids,
        docs: doc_ids,
    }
}

fn hydrate_link_side(
    side: serde_json::Value,
    item_keys: &HashMap<String, String>,
    doc_slugs: &HashMap<String, String>,
) -> serde_json::Value {
    let serde_json::Value::Array(entries) = side else {
        return serde_json::Value::Null;
    };
    let mut kept = Vec::with_capacity(entries.len());
    for mut entry in entries {
        let to_kind = entry.get("to_kind").and_then(|v| v.as_str()).map(str::to_string);
        let to = entry.get("to").and_then(|v| v.as_str()).map(str::to_string);
        match (to_kind.as_deref(), to.as_deref()) {
            (Some("item"), Some(id)) => {
                let Some(key) = item_keys.get(id) else {
                    continue;
                };
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert("to".into(), serde_json::Value::String(key.clone()));
                }
            }
            (Some("document"), Some(id)) => {
                let Some(slug) = doc_slugs.get(id) else {
                    continue;
                };
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert("to".into(), serde_json::Value::String(slug.clone()));
                }
            }
            _ => {}
        }
        kept.push(entry);
    }
    if kept.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::Value::Array(kept)
    }
}

fn history_entry_of(
    row: HistoryRow,
    project: &str,
    handles: &HashMap<String, String>,
    areas: &HashMap<(String, String), String>,
    item_keys: &HashMap<String, String>,
    doc_slugs: &HashMap<String, String>,
) -> ItemHistoryEntry {
    let actor = match (&row.actor, &row.operator, row.reason.as_str()) {
        (Some(id), _, _) => handles
            .get(id)
            .cloned()
            .unwrap_or_else(|| UNKNOWN_USER_NAME.to_string()),
        (None, Some(_), _) => "operator".to_string(),
        (None, None, "purge") => "system".to_string(),
        (None, None, _) => UNKNOWN_USER_NAME.to_string(),
    };
    let on_behalf_of = person(handles, &row.on_behalf_of, false, row.on_behalf_of_deleted);
    let mut changes = BTreeMap::new();
    for (field, mut pair) in row.changes {
        if HISTORY_USER_FIELDS.contains(&field.as_str()) {
            for val in &mut pair {
                if let Some(id) = val.as_str().filter(|s| !s.is_empty()) {
                    let handle = handles
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| UNKNOWN_USER_NAME.to_string());
                    *val = serde_json::Value::String(handle);
                }
            }
            changes.insert(field, pair);
        } else if field == "area" {
            for val in &mut pair {
                if let Some(id) = val.as_str().filter(|s| !s.is_empty()) {
                    if let Some(name) = areas.get(&(project.to_string(), id.to_string())) {
                        *val = serde_json::Value::String(name.clone());
                    }
                }
            }
            changes.insert(field, pair);
        } else if field == "milestone" {
            for val in &mut pair {
                if let Some(title) = val.get("title").and_then(|t| t.as_str()) {
                    *val = serde_json::Value::String(title.to_string());
                }
            }
            changes.insert(field, pair);
        } else if field == "links" {
            let mut hydrated: Vec<serde_json::Value> = pair
                .into_iter()
                .map(|side| hydrate_link_side(side, item_keys, doc_slugs))
                .collect();
            if hydrated.iter().any(|side| !side.is_null()) {
                // Keep [removed, added] two-element shape.
                while hydrated.len() < 2 {
                    hydrated.push(serde_json::Value::Null);
                }
                changes.insert(field, hydrated);
            }
        } else {
            changes.insert(field, pair);
        }
    }
    ItemHistoryEntry {
        version: row.version,
        actor,
        on_behalf_of,
        model: row.model,
        at: row.at,
        reason: row.reason,
        changes,
    }
}
