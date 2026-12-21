//! The roadmap ops of `trackerapi::User` on the fake tracker, with the refusals of
//! `modules/tracker/src/{roadmaps,milestones}.rs` (the fake's messages are static, so a refusal that names a value in
//! the module names only the field here). A milestone is on a roadmap through its own `roadmap` ({"id","name"}, null
//! for none), the one authority: a roadmap's rows and counts are read from the milestones, nothing is stored on it.

use axum::extract::{Path, State as Extract};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

use super::milestone_ops::{is_uuid, Refusal, NOTHING_TO_CHANGE, NO_VERSION};
use super::{next_uuid, run_read, run_write, texts, Tracker, CONFLICT, INVALID, NOT_FOUND};
use crate::fake_gateway::review::{text, Answer, NOW};
use crate::fake_gateway::{FakeGateway, Head};

/// The routes of the roadmap ops, merged into the tracker's.
pub(super) fn routes() -> Router<FakeGateway> {
    Router::new()
        .route("/tracker/projects/{id}/roadmaps/list", post(list_roadmaps))
        .route("/tracker/public/projects/{id}/roadmaps/list", post(public_roadmaps))
        .route("/tracker/projects/{id}/roadmaps/get", post(get_roadmap))
        .route("/tracker/public/projects/{id}/roadmaps/get", post(public_roadmap))
        .route("/tracker/projects/{id}/roadmaps", post(create_roadmap))
        .route("/tracker/projects/{id}/roadmaps/edit", post(edit_roadmap))
        .route("/tracker/projects/{id}/roadmaps/state", post(set_roadmap_state))
        .route("/tracker/projects/{id}/roadmaps/delete", post(delete_roadmap))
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

async fn list_roadmaps(
    Extract(f): Extract<FakeGateway>,
    Path(p): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b, |t| t.list_roadmaps(&p, false)).await
}
async fn public_roadmaps(
    Extract(f): Extract<FakeGateway>,
    Path(p): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b, |t| t.list_roadmaps(&p, true)).await
}
handler!(get_roadmap, run_read, get_roadmap, false);
handler!(public_roadmap, run_read, get_roadmap, true);
handler!(create_roadmap, run_write, create_roadmap);
handler!(edit_roadmap, run_write, edit_roadmap);
handler!(set_roadmap_state, run_write, set_roadmap_state);
handler!(delete_roadmap, run_write, delete_roadmap);

const MAX_NAME_BYTES: usize = 255;
const MAX_DESCRIPTION_BYTES: usize = 4096;
const MAX_ROADMAPS: usize = 50;
const UNKNOWN_ROADMAP: &str = "tracker: unknown roadmap";
const MALFORMED_ROADMAP: &str = "roadmap: not a roadmap id";
const ROADMAP_IS_ARCHIVED: &str = "roadmap: the roadmap is archived";
const NAME_TAKEN: &str = "name: taken by another roadmap of the project";
const ROADMAP_STALE: &str = "expected_version: the roadmap is at another version";

/// The malformed-id refusal of a roadmap a milestone write names, before any lookup.
pub(super) fn check_given_roadmap(roadmap: Option<&str>) -> Result<(), Refusal> {
    match roadmap {
        Some(id) if !is_uuid(id) => Err((INVALID, MALFORMED_ROADMAP)),
        _ => Ok(()),
    }
}

fn check_fields(name: &str, name_needed: bool, description: &str) -> Result<(), Refusal> {
    if (name_needed && name.is_empty()) || name.len() > MAX_NAME_BYTES {
        return Err((INVALID, "name: 1 to 255 bytes"));
    }
    if description.len() > MAX_DESCRIPTION_BYTES {
        return Err((INVALID, "description: at most 4096 bytes"));
    }
    Ok(())
}

fn check_target(roadmap: &str, expected_version: i64) -> Result<(), Refusal> {
    if !is_uuid(roadmap) {
        return Err((INVALID, MALFORMED_ROADMAP));
    }
    if expected_version < 1 {
        return Err((INVALID, NO_VERSION));
    }
    Ok(())
}

impl Tracker {
    /// A roadmap of `project` named `name`, open, version 1, created by the caller.
    pub(crate) fn add_roadmap(&mut self, project: &str, name: &str) -> Value {
        let pid = self.project_id(project).expect("project exists");
        let roadmap = json!({
            "id": next_uuid(&mut self.next_id),
            "project": pid,
            "name": name,
            "description": "",
            "state": "open",
            "version": 1,
            "created_by": self.caller_handle,
            "created_at": NOW,
            "updated_at": NOW,
        });
        self.roadmaps.push((pid, roadmap.clone()));
        roadmap
    }

    fn roadmap_ref(&self, id: &str) -> Option<Value> {
        let (_, r) = self.roadmaps.iter().find(|(_, r)| r["id"] == id)?;
        Some(json!({ "id": r["id"], "name": r["name"] }))
    }

    fn roadmap_at(&self, pid: &str, id: &str) -> Option<usize> {
        self.roadmaps.iter().position(|(p, r)| p == pid && r["id"] == id)
    }

    /// The reference a milestone of project `pid` takes on moving to roadmap `id`: the roadmap must exist and take
    /// milestones.
    pub(super) fn roadmap_target(&self, pid: &str, id: &str) -> Result<Value, Refusal> {
        let at = self.roadmap_at(pid, id).ok_or((NOT_FOUND, UNKNOWN_ROADMAP))?;
        if self.roadmaps[at].1["state"] == "archived" {
            return Err((INVALID, ROADMAP_IS_ARCHIVED));
        }
        Ok(json!({ "id": id, "name": self.roadmaps[at].1["name"] }))
    }

    fn name_taken(&self, pid: &str, name: &str, except: Option<usize>) -> bool {
        self.roadmaps
            .iter()
            .enumerate()
            .any(|(at, (p, r))| p == pid && Some(at) != except && text(r, "name").to_lowercase() == name.to_lowercase())
    }

    /// `roadmap` with counts summed over its milestones' rows (`rows`, in list order), as the module's `counted`.
    fn roadmap_row(&self, roadmap: &Value, rows: &[Value]) -> Value {
        let sum = |field: &str| rows.iter().map(|r| r[field].as_i64().unwrap_or(0)).sum::<i64>();
        let state = |r: &Value| text(&r["milestone"], "state");
        let open = rows.iter().filter(|r| state(r) == "open").count();
        let closed = rows.iter().filter(|r| state(r) == "closed").count();
        let mut next_due = Value::Null;
        for r in rows.iter().filter(|r| state(r) == "open") {
            let due = text(&r["milestone"], "due_date");
            if !due.is_empty() && (next_due.is_null() || due < text(&next_due, "due_date")) {
                let m = &r["milestone"];
                next_due = json!({ "id": m["id"], "title": m["title"], "due_date": due });
            }
        }
        json!({
            "roadmap": roadmap, "open": open, "closed": closed, "done": sum("done"), "total": sum("total"),
            "next_due": next_due,
        })
    }

    /// The rows of the project's milestones on roadmap `roadmap` (an id; None for no roadmap), in list order.
    fn rows_on(&self, pid: &str, roadmap: Option<&str>, public: bool) -> Vec<Value> {
        self.sorted_milestones(pid)
            .into_iter()
            .filter(|m| match roadmap {
                Some(id) => m["roadmap"]["id"] == id,
                None => m["roadmap"].is_null(),
            })
            .map(|m| self.milestone_row(&m, public))
            .collect()
    }

    pub(super) fn list_roadmaps(&self, id_or_key: &str, public: bool) -> Answer {
        let proj = self.readable_project(id_or_key, public)?;
        let pid = text(&proj, "id");
        let mut mine: Vec<&Value> = self
            .roadmaps
            .iter()
            .filter(|(p, _)| *p == pid)
            .map(|(_, r)| r)
            .collect();
        mine.sort_by_key(|r| (r["state"] == "archived", text(r, "name").to_lowercase(), text(r, "id")));
        let roadmaps: Vec<Value> = mine
            .into_iter()
            .map(|r| self.roadmap_row(r, &self.rows_on(&pid, Some(&text(r, "id")), public)))
            .collect();
        let no_roadmap = self.rows_on(&pid, None, public);
        let unassigned_open = self.unassigned_open(&pid);
        Ok(
            Json(json!({ "roadmaps": roadmaps, "no_roadmap": no_roadmap, "unassigned_open": unassigned_open }))
                .into_response(),
        )
    }

    pub(super) fn get_roadmap(&self, id_or_key: &str, body: &Value, public: bool) -> Answer {
        let roadmap = text(body, "roadmap");
        if !is_uuid(&roadmap) {
            return Err((INVALID, MALFORMED_ROADMAP));
        }
        let proj = self.readable_project(id_or_key, public)?;
        let pid = text(&proj, "id");
        let at = self.roadmap_at(&pid, &roadmap).ok_or((NOT_FOUND, UNKNOWN_ROADMAP))?;
        let milestones = self.rows_on(&pid, Some(&roadmap), public);
        let row = self.roadmap_row(&self.roadmaps[at].1, &milestones);
        Ok(Json(json!({ "row": row, "milestones": milestones })).into_response())
    }

    pub(super) fn create_roadmap(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let (name, description) = (text(body, "name"), text(body, "description"));
        check_fields(&name, true, &description)?;
        let pid = text(&self.writable_project(id_or_key)?, "id");
        if self.roadmaps.iter().filter(|(p, _)| *p == pid).count() >= MAX_ROADMAPS {
            return Err((INVALID, "tracker: the project holds 50 roadmaps, the most it may"));
        }
        if self.name_taken(&pid, &name, None) {
            return Err((INVALID, NAME_TAKEN));
        }
        self.add_roadmap(&pid, &name);
        let at = self.roadmaps.len() - 1;
        self.roadmaps[at].1["description"] = json!(description);
        Ok((StatusCode::CREATED, Json(self.roadmaps[at].1.clone())).into_response())
    }

    pub(super) fn edit_roadmap(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let roadmap = text(body, "roadmap");
        let version = body["expected_version"].as_i64().unwrap_or(0);
        check_target(&roadmap, version)?;
        let (name, description) = (text(body, "name"), text(body, "description"));
        check_fields(&name, false, &description)?;
        let clear = texts(body, "clear");
        for (i, field) in clear.iter().enumerate() {
            if field != "description" {
                return Err((INVALID, "clear: each one of description"));
            }
            if clear[..i].contains(field) {
                return Err((INVALID, "clear: a field is repeated"));
            }
            if !description.is_empty() {
                return Err((INVALID, "description: both given and cleared"));
            }
        }
        let pid = text(&self.writable_project(id_or_key)?, "id");
        let at = self.roadmap_at(&pid, &roadmap).ok_or((NOT_FOUND, UNKNOWN_ROADMAP))?;
        if self.roadmaps[at].1["version"].as_i64() != Some(version) {
            return Err((CONFLICT, ROADMAP_STALE));
        }
        if !name.is_empty() && self.name_taken(&pid, &name, Some(at)) {
            return Err((INVALID, NAME_TAKEN));
        }
        let new_description = if clear.is_empty() { description } else { String::new() };
        let r = &mut self.roadmaps[at].1;
        let name_changes = !name.is_empty() && name != text(r, "name");
        let description_changes =
            (!new_description.is_empty() || !clear.is_empty()) && new_description != text(r, "description");
        if !name_changes && !description_changes {
            return Err((INVALID, NOTHING_TO_CHANGE));
        }
        if name_changes {
            r["name"] = json!(name);
        }
        if description_changes {
            r["description"] = json!(new_description);
        }
        r["version"] = json!(version + 1);
        r["updated_at"] = json!(NOW);
        let row = r.clone();
        if name_changes {
            // The milestones show the roadmap's name as it reads now.
            for (_, m) in self
                .milestones
                .iter_mut()
                .filter(|(_, m)| m["roadmap"]["id"] == roadmap.as_str())
            {
                m["roadmap"]["name"] = json!(name);
            }
        }
        Ok(Json(row).into_response())
    }

    pub(super) fn set_roadmap_state(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let roadmap = text(body, "roadmap");
        let version = body["expected_version"].as_i64().unwrap_or(0);
        check_target(&roadmap, version)?;
        let state = text(body, "state");
        if !matches!(state.as_str(), "open" | "archived") {
            return Err((INVALID, "state: not one of open, archived"));
        }
        let pid = text(&self.writable_project(id_or_key)?, "id");
        let at = self.roadmap_at(&pid, &roadmap).ok_or((NOT_FOUND, UNKNOWN_ROADMAP))?;
        let r = &mut self.roadmaps[at].1;
        if r["version"].as_i64() != Some(version) {
            return Err((CONFLICT, ROADMAP_STALE));
        }
        if r["state"] == state.as_str() {
            return Err((
                INVALID,
                if state == "open" {
                    "state: the roadmap is already open"
                } else {
                    "state: the roadmap is already archived"
                },
            ));
        }
        r["state"] = json!(state);
        r["version"] = json!(version + 1);
        r["updated_at"] = json!(NOW);
        Ok(Json(r.clone()).into_response())
    }

    pub(super) fn delete_roadmap(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let roadmap = text(body, "roadmap");
        let version = body["expected_version"].as_i64().unwrap_or(0);
        check_target(&roadmap, version)?;
        let pid = text(&self.writable_project(id_or_key)?, "id");
        let at = self.roadmap_at(&pid, &roadmap).ok_or((NOT_FOUND, UNKNOWN_ROADMAP))?;
        if self.roadmaps[at].1["version"].as_i64() != Some(version) {
            return Err((CONFLICT, ROADMAP_STALE));
        }
        // Each milestone on it moves to no roadmap in the same step: its version bumps and its history names the
        // roadmap it left.
        let left = self.roadmap_ref(&roadmap).expect("roadmap exists");
        let moved: Vec<String> = self
            .milestones
            .iter()
            .filter(|(_, m)| m["roadmap"]["id"] == roadmap.as_str())
            .map(|(_, m)| text(m, "id"))
            .collect();
        for id in &moved {
            let (_, m) = self
                .milestones
                .iter_mut()
                .find(|(_, m)| m["id"] == id.as_str())
                .expect("on it");
            m["roadmap"] = Value::Null;
            m["version"] = json!(m["version"].as_i64().unwrap_or(1) + 1);
            m["updated_at"] = json!(NOW);
            self.log_activity(id, json!({ "roadmap": [left, null] }));
        }
        self.roadmaps.remove(at);
        Ok(StatusCode::NO_CONTENT.into_response())
    }
}
