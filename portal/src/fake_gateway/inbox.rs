//! The notification ops on the fake gateway, served from an in-memory inbox (`Inbox`): `POST /notifications/list`
//! (`notifications.list`), `POST /notifications/read` (`notifications.markAllRead`) and `POST
//! /notifications/{id}/read` (`notifications.markRead`). The caller is `Reviews::caller_id`, the one identity of the
//! fake. It keeps the module's rules in its order (limit, then `unread_only`, then the cursor; an id's shape, then its
//! row), with positions of the form `n<seq>` for the opaque cursor.

use axum::extract::{Path, State as Extract};
use axum::http::{StatusCode, Uri};
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

use super::review::{answer, is_uuid_text, text, Answer, NOW};
use super::{record, FakeGateway, Head};

struct Row {
    seq: u64,
    user_id: String,
    /// A `notificationsapi::Notification` object.
    value: Value,
}

/// The fake's notifications, oldest first.
#[derive(Default)]
pub(crate) struct Inbox {
    rows: Vec<Row>,
}

const INVALID: StatusCode = StatusCode::BAD_REQUEST;

fn position(seq: u64) -> String {
    format!("n{seq}")
}

/// The sequence a position names; none for the empty one, Invalid for a malformed one.
fn sequence(position: &str) -> Result<Option<u64>, (StatusCode, &'static str)> {
    if position.is_empty() {
        return Ok(None);
    }
    position
        .strip_prefix('n')
        .and_then(|n| n.parse().ok())
        .map(Some)
        .ok_or((INVALID, "malformed cursor"))
}

impl Inbox {
    /// Adds a notification of `kind` for `user_id`, `read` or not, newest so far, and answers it. Its id is uuid
    /// text, as the module issues.
    pub(crate) fn add(&mut self, user_id: &str, kind: &str, repository: &str, title: &str, read: bool) -> Value {
        let seq = self.rows.len() as u64 + 1;
        let value = json!({
            "id": format!("00000000-0000-4000-9000-{seq:012x}"),
            "kind": kind,
            "title": title,
            "body": "",
            "created_at": NOW,
            "read_at": if read { NOW } else { "" },
            "actor_handle": "",
            "repository": repository,
            "subject": "",
            "number": 0,
            "file": "",
            "line": 0,
        });
        self.rows.push(Row {
            seq,
            user_id: user_id.to_string(),
            value: value.clone(),
        });
        value
    }

    /// Sets `fields` (an object) on the row whose id is `id`: a subject, a file, an actor, say. A `subject` naming
    /// one of `merge_requests` also sets that merge request's `number` unless `fields` sets one, as notifications
    /// copies it from the event.
    pub(crate) fn amend(&mut self, id: &str, fields: Value, merge_requests: &[Value]) {
        let row = self
            .rows
            .iter_mut()
            .find(|r| r.value["id"] == id)
            .expect("no such notification");
        let fields = fields.as_object().expect("an object");
        if let Some(subject) = fields.get("subject") {
            if let Some(mr) = merge_requests.iter().find(|m| &m["id"] == subject) {
                row.value["number"] = mr["number"].clone();
            }
        }
        for (key, value) in fields {
            row.value[key] = value.clone();
        }
    }

    /// `caller`'s rows `body`'s `repository` and `kind` keep, newest first.
    fn matching(&self, caller: &str, body: &Value) -> Vec<&Row> {
        let (repository, kind) = (text(body, "repository"), text(body, "kind"));
        let keep = |row: &&Row| {
            row.user_id == caller
                && (repository.is_empty() || row.value["repository"] == repository.as_str())
                && (kind.is_empty() || row.value["kind"] == kind.as_str())
        };
        self.rows.iter().rev().filter(keep).collect()
    }

    fn list(&self, caller: &str, body: &Value) -> Answer {
        let limit = match body["limit"].as_i64().unwrap_or(0) {
            limit if limit < 0 => return Err((INVALID, "limit must not be negative")),
            0 => 25,
            limit => limit.min(100) as usize,
        };
        let unread_only = match body["unread_only"].as_i64().unwrap_or(0) {
            0 => false,
            1 => true,
            _ => return Err((INVALID, "unread_only must be 0 or 1")),
        };
        let after = sequence(&text(body, "cursor"))?;
        let unread = self
            .rows
            .iter()
            .filter(|r| r.user_id == caller && r.value["read_at"] == "")
            .count();
        let mut rows: Vec<&Row> = self
            .matching(caller, body)
            .into_iter()
            .filter(|r| !unread_only || r.value["read_at"] == "")
            .filter(|r| after.is_none_or(|after| r.seq < after))
            .collect();
        let has_more = rows.len() > limit;
        rows.truncate(limit);
        let next_cursor = rows
            .last()
            .filter(|_| has_more)
            .map(|r| position(r.seq))
            .unwrap_or_default();
        let newest = rows.first().map(|r| position(r.seq)).unwrap_or_default();
        let items: Vec<&Value> = rows.iter().map(|r| &r.value).collect();
        Ok(
            Json(json!({ "items": items, "next_cursor": next_cursor, "newest": newest, "unread": unread }))
                .into_response(),
        )
    }

    fn mark_all_read(&mut self, caller: &str, body: &Value) -> Answer {
        let Some(up_to) = sequence(&text(body, "up_to"))? else {
            return Err((INVALID, "up_to must not be empty"));
        };
        let stamp: Vec<u64> = self
            .matching(caller, body)
            .into_iter()
            .filter(|r| r.value["read_at"] == "" && r.seq <= up_to)
            .map(|r| r.seq)
            .collect();
        for row in self.rows.iter_mut().filter(|r| stamp.contains(&r.seq)) {
            row.value["read_at"] = json!(NOW);
        }
        Ok(StatusCode::NO_CONTENT.into_response())
    }

    /// An id that is not uuid text, or another user's, names no row: NotFound, never Forbidden.
    fn mark_read(&mut self, caller: &str, id: &str) -> Answer {
        let row = self
            .rows
            .iter_mut()
            .find(|r| is_uuid_text(id) && r.user_id == caller && r.value["id"] == id);
        let row = row.ok_or((StatusCode::NOT_FOUND, ""))?;
        if row.value["read_at"] == "" {
            row.value["read_at"] = json!(NOW);
        }
        Ok(StatusCode::NO_CONTENT.into_response())
    }
}

/// The notification routes on `fake`'s state.
pub(super) fn routes() -> Router<FakeGateway> {
    Router::new()
        .route("/notifications/list", post(list))
        .route("/notifications/read", post(mark_all_read))
        .route("/notifications/{id}/read", post(mark_read))
}

async fn list(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    let state = fake.state.lock().unwrap();
    if let Some(status) = state.inbox_list_status.clone() {
        return status.into_response();
    }
    answer(state.inbox.list(&state.reviews.caller_id, &body))
}

async fn mark_all_read(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    let mut state = fake.state.lock().unwrap();
    let caller = state.reviews.caller_id.clone();
    answer(state.inbox.mark_all_read(&caller, &body))
}

async fn mark_read(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    let mut state = fake.state.lock().unwrap();
    let caller = state.reviews.caller_id.clone();
    answer(state.inbox.mark_read(&caller, &id))
}
