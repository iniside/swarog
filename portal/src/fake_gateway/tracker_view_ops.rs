//! The saved view ops of `trackerapi::User` on the fake tracker, with the refusals of
//! `modules/tracker/src/saved_views.rs` and `saved_view_schema.rs` (the fake's messages are static, so a refusal that
//! names a value in the module names only the field here). A private view holds its owner's id in `owner`, a shared one
//! none.

use axum::extract::{Path, State as Extract};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

use super::milestone_ops::{is_uuid, Refusal, NOTHING_TO_CHANGE, NO_VERSION};
use super::ops::parse_query;
use super::{next_uuid, run_read, run_write, texts, Tracker, CONFLICT, FORBIDDEN, INVALID, NOT_FOUND};
use crate::fake_gateway::review::{text, Answer, NOW};
use crate::fake_gateway::{FakeGateway, Head};

const MAX_NAME_BYTES: usize = 64;
const MAX_COLUMNS: usize = 16;
const MAX_VIEWS: usize = 50;
const UNKNOWN_VIEW: &str = "tracker: unknown view";
const MAY_NOT_WRITE: &str = "tracker: this needs write on the project";
const SHARED_NAME_TAKEN: &str = "name: another shared view of the project has it";
const PRIVATE_NAME_TAKEN: &str = "name: another private view of yours in the project has it";

/// `trackerapi::SUMMARY_FIELDS`.
const SUMMARY_FIELDS: [&str; 23] = [
    "id",
    "title",
    "body",
    "item_type",
    "priority",
    "flags",
    "area",
    "state",
    "decision_subject",
    "owner",
    "delegate",
    "version",
    "created_by",
    "on_behalf_of",
    "model",
    "created_at",
    "updated_at",
    "claimed_by",
    "claimed_for",
    "claim_model",
    "claim_expires_at",
    "milestone",
    "plan",
];

/// The routes of the saved view ops, merged into the tracker's.
pub(super) fn routes() -> Router<FakeGateway> {
    Router::new()
        .route("/tracker/projects/{id}/views/list", post(list_views))
        .route("/tracker/public/projects/{id}/views/list", post(public_views))
        .route("/tracker/projects/{id}/views", post(create_view))
        .route("/tracker/projects/{id}/views/edit", post(edit_view))
        .route("/tracker/projects/{id}/views/delete", post(delete_view))
        .route("/tracker/projects/{id}/views/share", post(share_view))
}

macro_rules! handler {
    ($name:ident, $run:ident, $method:ident $(, $arg:expr)*) => {
        async fn $name(
            Extract(f): Extract<FakeGateway>,
            Path(p): Path<String>,
            u: Uri,
            h: Head,
            Json(b): Json<Value>,
        ) -> Response {
            $run(f, u, h, b.clone(), |t| t.$method(&p, &b $(, $arg)*)).await
        }
    };
}

handler!(list_views, run_read, list_views, false);
handler!(public_views, run_read, list_views, true);
handler!(create_view, run_write, create_view);
handler!(edit_view, run_write, edit_view);
handler!(delete_view, run_write, delete_view);
handler!(share_view, run_write, share_view);

/// The name, query and columns a write stores, refused in the module's order.
fn checked(body: &Value) -> Result<(String, String, Vec<String>), Refusal> {
    let (name, query) = (text(body, "name"), text(body, "query"));
    if name.is_empty() || name.len() > MAX_NAME_BYTES {
        return Err((INVALID, "name: 1 to 64 bytes"));
    }
    if name.chars().any(char::is_control) {
        return Err((INVALID, "name: no control characters"));
    }
    parse_query(&query).map_err(|reason| (INVALID, reason))?;
    if query.contains('\0') {
        return Err((INVALID, "query: no NUL character"));
    }
    let given = texts(body, "columns");
    if given.len() > MAX_COLUMNS {
        return Err((INVALID, "columns: at most 16"));
    }
    let mut columns: Vec<String> = Vec::new();
    for column in given.into_iter().filter(|column| column != "key") {
        if !SUMMARY_FIELDS.contains(&column.as_str()) {
            return Err((INVALID, "columns: no such column"));
        }
        if !columns.contains(&column) {
            columns.push(column);
        }
    }
    Ok((name, query, columns))
}

fn check_target(body: &Value) -> Result<(), Refusal> {
    if !is_uuid(&text(body, "view")) {
        return Err((INVALID, "view: not a view id"));
    }
    if body["expected_version"].as_i64().unwrap_or(0) < 1 {
        return Err((INVALID, NO_VERSION));
    }
    Ok(())
}

impl Tracker {
    /// The id of the project the caller reads and whether it holds `write` there.
    fn view_project(&self, id_or_key: &str) -> Result<(String, bool), Refusal> {
        let proj = self.readable_project(id_or_key, false)?;
        let may_write = proj["actions"].as_array().into_iter().flatten().any(|a| a == "write");
        Ok((text(&proj, "id"), may_write))
    }

    fn view_shown(&self, view: &Value, public: bool) -> Value {
        let creator = text(view, "created_by");
        let handle = self.users.iter().find(|(id, _)| *id == creator).map(|(_, h)| h.clone());
        json!({
            "id": view["id"],
            "project": view["project"],
            "name": view["name"],
            "query": view["query"],
            "columns": view["columns"],
            "shared": text(view, "owner").is_empty(),
            "mine": !public && creator == self.caller_id,
            "created_by": handle.unwrap_or_else(|| "a deleted user".to_string()),
            "version": view["version"],
            "created_at": view["created_at"],
            "updated_at": view["updated_at"],
        })
    }

    pub(super) fn list_views(&self, id_or_key: &str, _body: &Value, public: bool) -> Answer {
        let pid = text(&self.readable_project(id_or_key, public)?, "id");
        let mut views: Vec<&Value> = self
            .views
            .iter()
            .filter(|v| v["project"] == pid.as_str())
            .filter(|v| {
                let owner = text(v, "owner");
                owner.is_empty() || (!public && owner == self.caller_id)
            })
            .collect();
        views.sort_by_key(|v| (!text(v, "owner").is_empty(), text(v, "name").to_lowercase()));
        let views: Vec<Value> = views.into_iter().map(|v| self.view_shown(v, public)).collect();
        Ok(Json(json!({ "views": views })).into_response())
    }

    /// The refusal of `name` taken in the scope of `owner` (empty for shared) by a view other than `except`, and of
    /// that scope being full.
    fn view_name_free(&self, pid: &str, owner: &str, name: &str, except: &str) -> Result<(), Refusal> {
        let taken = self.views.iter().any(|v| {
            v["project"] == pid
                && text(v, "owner") == owner
                && v["id"] != except
                && text(v, "name").to_lowercase() == name.to_lowercase()
        });
        match (taken, owner.is_empty()) {
            (false, _) => Ok(()),
            (true, true) => Err((INVALID, SHARED_NAME_TAKEN)),
            (true, false) => Err((INVALID, PRIVATE_NAME_TAKEN)),
        }
    }

    fn view_cap(&self, pid: &str, owner: &str) -> Result<(), Refusal> {
        let held = self
            .views
            .iter()
            .filter(|v| v["project"] == pid && text(v, "owner") == owner)
            .count();
        match (held >= MAX_VIEWS, owner.is_empty()) {
            (false, _) => Ok(()),
            (true, true) => Err((INVALID, "tracker: the project holds 50 shared views, the most it may")),
            (true, false) => Err((
                INVALID,
                "tracker: you hold 50 private views in the project, the most you may",
            )),
        }
    }

    /// The index of the view a write names, under the module's order: unseen is NotFound, then the write right, then
    /// the version.
    fn view_at(&self, pid: &str, may_write: bool, body: &Value, share: bool) -> Result<usize, Refusal> {
        let at = self
            .views
            .iter()
            .position(|v| {
                let owner = text(v, "owner");
                v["id"] == body["view"] && v["project"] == pid && (owner.is_empty() || owner == self.caller_id)
            })
            .ok_or((NOT_FOUND, UNKNOWN_VIEW))?;
        if !may_write && (share || text(&self.views[at], "owner").is_empty()) {
            return Err((FORBIDDEN, MAY_NOT_WRITE));
        }
        if self.views[at]["version"] != body["expected_version"] {
            return Err((CONFLICT, "expected_version: the view is at another version"));
        }
        Ok(at)
    }

    pub(super) fn create_view(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let (name, query, columns) = checked(body)?;
        let (pid, may_write) = self.view_project(id_or_key)?;
        let shared = body["shared"].as_bool().unwrap_or(false);
        if shared && !may_write {
            return Err((FORBIDDEN, MAY_NOT_WRITE));
        }
        let owner = if shared { String::new() } else { self.caller_id.clone() };
        self.view_cap(&pid, &owner)?;
        self.view_name_free(&pid, &owner, &name, "")?;
        let view = json!({
            "id": next_uuid(&mut self.next_id),
            "project": pid,
            "owner": owner,
            "created_by": self.caller_id,
            "name": name,
            "query": query,
            "columns": columns,
            "version": 1,
            "created_at": NOW,
            "updated_at": NOW,
        });
        self.views.push(view.clone());
        Ok((StatusCode::CREATED, Json(self.view_shown(&view, false))).into_response())
    }

    pub(super) fn edit_view(&mut self, id_or_key: &str, body: &Value) -> Answer {
        check_target(body)?;
        let (name, query, columns) = checked(body)?;
        let (pid, may_write) = self.view_project(id_or_key)?;
        let at = self.view_at(&pid, may_write, body, false)?;
        let view = &self.views[at];
        if view["name"] == name.as_str() && view["query"] == query.as_str() && view["columns"] == json!(columns) {
            return Err((INVALID, NOTHING_TO_CHANGE));
        }
        self.view_name_free(&pid, &text(view, "owner"), &name, &text(view, "id"))?;
        let view = &mut self.views[at];
        view["name"] = json!(name);
        view["query"] = json!(query);
        view["columns"] = json!(columns);
        view["version"] = json!(view["version"].as_i64().unwrap_or(0) + 1);
        let view = view.clone();
        Ok(Json(self.view_shown(&view, false)).into_response())
    }

    pub(super) fn delete_view(&mut self, id_or_key: &str, body: &Value) -> Answer {
        check_target(body)?;
        let (pid, may_write) = self.view_project(id_or_key)?;
        let at = self.view_at(&pid, may_write, body, false)?;
        self.views.remove(at);
        Ok(StatusCode::NO_CONTENT.into_response())
    }

    pub(super) fn share_view(&mut self, id_or_key: &str, body: &Value) -> Answer {
        check_target(body)?;
        let (pid, may_write) = self.view_project(id_or_key)?;
        let at = self.view_at(&pid, may_write, body, true)?;
        if text(&self.views[at], "owner").is_empty() {
            return Err((INVALID, "view: already shared"));
        }
        self.view_cap(&pid, "")?;
        self.view_name_free(&pid, "", &text(&self.views[at], "name"), "")?;
        let view = &mut self.views[at];
        view["owner"] = json!("");
        view["version"] = json!(view["version"].as_i64().unwrap_or(0) + 1);
        let view = view.clone();
        Ok(Json(self.view_shown(&view, false)).into_response())
    }
}
