//! The step log write (`trackerapi::User::record_step_event`): one event and its scope extensions in
//! `tracker.record_step_event` (`step_event_schema.rs`), with WRITE on the item's project; and the read
//! (`trackerapi::User::step_events`), newest event first with its extensions.

use std::collections::HashMap;

use authzapi::Principal;
use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use trackerapi::{
    StepEvent, StepEventPage, StepExtension, MAX_STEP_DETAIL_BYTES, MAX_STEP_EXIT_CODE, MAX_STEP_EXTENSIONS,
    MAX_STEP_STATE_BYTES, MAX_STEP_VALUE_BYTES, MAX_STEP_WHY_BYTES, STEP_COMMANDS, STEP_EXTENSION_KINDS, WRITE,
};

use crate::items::{check_handles, check_model, id_of, purged, MAY_NOT_WRITE, UNKNOWN_ITEM};
use crate::members::UNKNOWN_USER_NAME;
use crate::query::{check_cursor_cap, decode_tagged_cursor, encode_cursor, page_limit};
use crate::service::{holds, internal, Projects};

pub(crate) const DETAIL_NOT_OBJECT: &str = "detail: a JSON object";
pub(crate) const DETAIL_HAS_NUL: &str = "detail: no NUL character in a string";
const STEP_CURSOR_TAG: &str = "step-events";

/// Whether a string or object key anywhere in `value` holds a NUL, which jsonb refuses.
fn has_nul(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(s) => s.contains('\0'),
        serde_json::Value::Array(items) => items.iter().any(has_nul),
        serde_json::Value::Object(map) => map.iter().any(|(k, v)| k.contains('\0') || has_nul(v)),
        _ => false,
    }
}

/// The arguments of [`trackerapi::User::record_step_event`] after the identity.
pub(crate) struct RecordStepEvent {
    pub(crate) key: String,
    pub(crate) command: String,
    pub(crate) exit_code: i32,
    pub(crate) state: String,
    pub(crate) detail: serde_json::Value,
    pub(crate) extensions: Vec<StepExtension>,
    pub(crate) model: String,
    pub(crate) on_behalf_of: String,
}

/// Every value of `write` against its cap; the compact JSON of `detail` when all pass.
pub(crate) fn check_step_event(write: &RecordStepEvent) -> Result<String, Error> {
    if !STEP_COMMANDS.contains(&write.command.as_str()) {
        return Err(Error::invalid(format!("command: one of {}", STEP_COMMANDS.join(", "))));
    }
    if !(0..=MAX_STEP_EXIT_CODE).contains(&write.exit_code) {
        return Err(Error::invalid(format!("exit_code: 0 to {MAX_STEP_EXIT_CODE}")));
    }
    if write.state.len() > MAX_STEP_STATE_BYTES || write.state.chars().any(char::is_control) {
        return Err(Error::invalid(format!(
            "state: at most {MAX_STEP_STATE_BYTES} bytes, no control character"
        )));
    }
    if !write.detail.is_object() {
        return Err(Error::invalid(DETAIL_NOT_OBJECT));
    }
    if has_nul(&write.detail) {
        return Err(Error::invalid(DETAIL_HAS_NUL));
    }
    let detail = write.detail.to_string();
    if detail.len() > MAX_STEP_DETAIL_BYTES {
        return Err(Error::invalid(format!(
            "detail: at most {MAX_STEP_DETAIL_BYTES} bytes of JSON"
        )));
    }
    if write.extensions.len() > MAX_STEP_EXTENSIONS {
        return Err(Error::invalid(format!("extensions: at most {MAX_STEP_EXTENSIONS}")));
    }
    for (i, ext) in write.extensions.iter().enumerate() {
        if !STEP_EXTENSION_KINDS.contains(&ext.kind.as_str()) {
            return Err(Error::invalid(format!(
                "extensions[{i}].kind: one of {}",
                STEP_EXTENSION_KINDS.join(", ")
            )));
        }
        if ext.value.is_empty() || ext.value.len() > MAX_STEP_VALUE_BYTES || ext.value.chars().any(char::is_control) {
            return Err(Error::invalid(format!(
                "extensions[{i}].value: 1 to {MAX_STEP_VALUE_BYTES} bytes, no control character"
            )));
        }
        if ext.why.trim().is_empty() || ext.why.len() > MAX_STEP_WHY_BYTES || ext.why.chars().any(char::is_control) {
            return Err(Error::invalid(format!(
                "extensions[{i}].why: 1 to {MAX_STEP_WHY_BYTES} bytes, not blank, no control character"
            )));
        }
    }
    check_model(&write.model)?;
    check_handles(&[("on_behalf_of", &write.on_behalf_of)])?;
    Ok(detail)
}

impl Projects {
    pub(crate) async fn item_record_step_event(
        &self,
        caller: Principal,
        write: RecordStepEvent,
    ) -> Result<StepEvent, Error> {
        let detail = check_step_event(&write)?;
        let (project, held, item) = self.readable_item(&caller, &write.key).await?;
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let on_behalf_of = self
            .effective_member("on_behalf_of", &project.id, &caller, write.on_behalf_of)
            .await?;
        let obo = id_of(&on_behalf_of);
        let kinds: Vec<&str> = write.extensions.iter().map(|e| e.kind.as_str()).collect();
        let values: Vec<&str> = write.extensions.iter().map(|e| e.value.as_str()).collect();
        let whys: Vec<&str> = write.extensions.iter().map(|e| e.why.as_str()).collect();
        let sql = "SELECT out_status, out_detail, out_id, out_at FROM tracker.record_step_event($1::uuid, $2::uuid, \
                   NULLIF($3, '')::uuid, $4, $5, $6, $7, $8::jsonb, $9, $10, $11)";
        let row = self
            .pipe
            .query_one(
                sql,
                &[
                    (&item.id, Type::TEXT),
                    (&caller.id, Type::TEXT),
                    (&obo, Type::TEXT),
                    (&write.model, Type::TEXT),
                    (&write.command, Type::TEXT),
                    (&write.exit_code, Type::INT4),
                    (&write.state, Type::TEXT),
                    (&detail, Type::TEXT),
                    (&kinds, Type::TEXT_ARRAY),
                    (&values, Type::TEXT_ARRAY),
                    (&whys, Type::TEXT_ARRAY),
                ],
            )
            .await
            .map_err(internal)?;
        let answer: String = row.get(0);
        let detail_out: Option<String> = row.get(1);
        match answer.as_str() {
            "ok" => {}
            "purged" => {
                return Err(purged(
                    &detail_out.unwrap_or_default(),
                    &caller,
                    &[("on_behalf_of", &obo)],
                ))
            }
            "gone" => return Err(Error::not_found(UNKNOWN_ITEM)),
            other => {
                tracing::error!(answer = %other, "tracker: a step event write answered an unknown status");
                return Err(Error::internal(
                    "tracker: a step event write answered an unknown status",
                ));
            }
        }
        let id: i64 = row.get(2);
        let handles = self.handles(vec![caller.id.clone()]).await?;
        tracing::info!(item = %item.key, by = %caller.id, command = %write.command, event = id, "tracker: step event recorded");
        Ok(StepEvent {
            id,
            item: item.key,
            command: write.command,
            exit_code: write.exit_code,
            state: write.state,
            detail: write.detail,
            extensions: write.extensions,
            recorded_by: handles
                .get(&caller.id)
                .cloned()
                .unwrap_or_else(|| UNKNOWN_USER_NAME.to_string()),
            on_behalf_of: on_behalf_of.map(|n| n.handle).unwrap_or_default(),
            model: write.model,
            at: row.get(3),
        })
    }
}

/// One `tracker.step_events` row with users as raw ids.
struct EventRow {
    id: i64,
    command: String,
    exit_code: i32,
    state: String,
    detail: String,
    actor: Option<String>,
    on_behalf_of: Option<String>,
    model: String,
    at: String,
}

impl Projects {
    /// One page of the step events of `key`, newest first, with their extensions.
    pub(crate) async fn item_step_events(
        &self,
        caller: Principal,
        key: String,
        cursor: String,
        limit: i64,
    ) -> Result<StepEventPage, Error> {
        check_cursor_cap(&cursor)?;
        let limit = page_limit(limit)?;
        let (_, _, item) = self.readable_item(&caller, &key).await?;
        let before = decode_tagged_cursor(&cursor, &item.id, STEP_CURSOR_TAG)?.unwrap_or(0);
        let sql = "SELECT id, command, exit_code, state, detail::text, actor::text, on_behalf_of::text, model, \
                   tracker.utc_text(at) FROM tracker.step_events \
                   WHERE item_id = $1::uuid AND ($2 = 0 OR id < $2) ORDER BY id DESC LIMIT $3";
        let fetched = limit + 1;
        let rows = self
            .pipe
            .query(
                sql,
                &[(&item.id, Type::TEXT), (&before, Type::INT8), (&fetched, Type::INT8)],
            )
            .await
            .map_err(internal)?;
        let mut rows: Vec<EventRow> = rows
            .iter()
            .map(|r| EventRow {
                id: r.get(0),
                command: r.get(1),
                exit_code: r.get(2),
                state: r.get(3),
                detail: r.get(4),
                actor: r.get(5),
                on_behalf_of: r.get(6),
                model: r.get(7),
                at: r.get(8),
            })
            .collect();
        let has_more = rows.len() as i64 > limit;
        if has_more {
            rows.truncate(limit as usize);
        }
        let next = match rows.last() {
            Some(last) if has_more => encode_cursor(&format!("{}|{STEP_CURSOR_TAG}", item.id), last.id),
            _ => String::new(),
        };
        let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
        let ext_rows = self
            .pipe
            .query(
                "SELECT event_id, kind, value, why FROM tracker.step_extensions \
                 WHERE event_id = ANY($1::int8[]) ORDER BY event_id, id",
                &[(&ids, Type::INT8_ARRAY)],
            )
            .await
            .map_err(internal)?;
        let mut extensions: HashMap<i64, Vec<StepExtension>> = HashMap::new();
        for r in &ext_rows {
            let event: i64 = r.get(0);
            extensions.entry(event).or_default().push(StepExtension {
                kind: r.get(1),
                value: r.get(2),
                why: r.get(3),
            });
        }
        let users: Vec<String> = rows
            .iter()
            .flat_map(|r| r.actor.iter().chain(r.on_behalf_of.iter()).cloned())
            .collect();
        let handles = self.handles(users).await?;
        let handle_of = |id: &Option<String>| id.as_ref().and_then(|id| handles.get(id).cloned()).unwrap_or_default();
        let mut events = Vec::with_capacity(rows.len());
        for r in rows {
            let detail = serde_json::from_str(&r.detail)
                .map_err(|e| Error::internal(format!("tracker: stored step event detail does not parse: {e}")))?;
            events.push(StepEvent {
                id: r.id,
                item: item.key.clone(),
                command: r.command,
                exit_code: r.exit_code,
                state: r.state,
                detail,
                extensions: extensions.remove(&r.id).unwrap_or_default(),
                recorded_by: handle_of(&r.actor),
                on_behalf_of: handle_of(&r.on_behalf_of),
                model: r.model,
                at: r.at,
            });
        }
        Ok(StepEventPage { events, next })
    }
}
