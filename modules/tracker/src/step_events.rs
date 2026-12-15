//! The step log write (`trackerapi::User::record_step_event`): one event and its scope extensions in
//! `tracker.record_step_event` (`step_event_schema.rs`), with WRITE on the item's project.

use authzapi::Principal;
use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use trackerapi::{
    StepEvent, StepExtension, MAX_STEP_DETAIL_BYTES, MAX_STEP_EXIT_CODE, MAX_STEP_EXTENSIONS, MAX_STEP_STATE_BYTES,
    MAX_STEP_VALUE_BYTES, MAX_STEP_WHY_BYTES, STEP_COMMANDS, STEP_EXTENSION_KINDS, WRITE,
};

use crate::items::{check_handles, check_model, id_of, purged, MAY_NOT_WRITE, UNKNOWN_ITEM};
use crate::members::UNKNOWN_USER_NAME;
use crate::service::{holds, internal, Projects};

pub(crate) const DETAIL_NOT_OBJECT: &str = "detail: a JSON object";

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
        return Err(Error::invalid(format!("state: at most {MAX_STEP_STATE_BYTES} bytes, no control character")));
    }
    if !write.detail.is_object() {
        return Err(Error::invalid(DETAIL_NOT_OBJECT));
    }
    let detail = write.detail.to_string();
    if detail.len() > MAX_STEP_DETAIL_BYTES {
        return Err(Error::invalid(format!("detail: at most {MAX_STEP_DETAIL_BYTES} bytes of JSON")));
    }
    if write.extensions.len() > MAX_STEP_EXTENSIONS {
        return Err(Error::invalid(format!("extensions: at most {MAX_STEP_EXTENSIONS}")));
    }
    for (i, ext) in write.extensions.iter().enumerate() {
        if !STEP_EXTENSION_KINDS.contains(&ext.kind.as_str()) {
            return Err(Error::invalid(format!("extensions[{i}].kind: one of {}", STEP_EXTENSION_KINDS.join(", "))));
        }
        if ext.value.is_empty() || ext.value.len() > MAX_STEP_VALUE_BYTES || ext.value.chars().any(char::is_control) {
            return Err(Error::invalid(format!(
                "extensions[{i}].value: 1 to {MAX_STEP_VALUE_BYTES} bytes, no control character"
            )));
        }
        if ext.why.trim().is_empty() || ext.why.len() > MAX_STEP_WHY_BYTES {
            return Err(Error::invalid(format!("extensions[{i}].why: 1 to {MAX_STEP_WHY_BYTES} bytes, not blank")));
        }
    }
    check_model(&write.model)?;
    check_handles(&[("on_behalf_of", &write.on_behalf_of)])?;
    Ok(detail)
}

impl Projects {
    pub(crate) async fn item_record_step_event(&self, caller: Principal, write: RecordStepEvent) -> Result<StepEvent, Error> {
        let detail = check_step_event(&write)?;
        let (project, held, item) = self.readable_item(&caller, &write.key).await?;
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let on_behalf_of = self.effective_member("on_behalf_of", &project.id, &caller, write.on_behalf_of).await?;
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
            "purged" => return Err(purged(&detail_out.unwrap_or_default(), &caller, &[("on_behalf_of", &obo)])),
            "gone" => return Err(Error::not_found(UNKNOWN_ITEM)),
            other => {
                tracing::error!(answer = %other, "tracker: a step event write answered an unknown status");
                return Err(Error::internal("tracker: a step event write answered an unknown status"));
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
            recorded_by: handles.get(&caller.id).cloned().unwrap_or_else(|| UNKNOWN_USER_NAME.to_string()),
            on_behalf_of: on_behalf_of.map(|n| n.handle).unwrap_or_default(),
            model: write.model,
            at: row.get(3),
        })
    }
}
