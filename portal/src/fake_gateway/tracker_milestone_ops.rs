//! The milestone, duplicate-pair and merge ops of `trackerapi::User` and `trackerapi::Items` on the fake tracker, with
//! the refusals of `modules/tracker/src/{milestones,dedupe_pairs}.rs` (the fake's messages are static, so a refusal
//! that names a value in the module names only the field here). An item is on a milestone through a `milestone` link
//! in [`Tracker::links`]; that link is the one authority, the item's `milestone` is read from it.

use axum::extract::{Path, State as Extract};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

use super::ops::{check_limit, page_vec, project_item_summary};
use super::roadmap_ops::check_given_roadmap;
use super::{next_uuid, run_read, run_write, texts, Tracker, CONFLICT, FORBIDDEN, INVALID, NOT_FOUND};
use crate::fake_gateway::review::{text, Answer, NOW};
use crate::fake_gateway::{FakeGateway, Head};
use crate::gateway::tracker_types::{DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT, STATES};

/// The routes of the milestone, duplicate-pair and merge ops, merged into the tracker's.
pub(super) fn routes() -> Router<FakeGateway> {
    Router::new()
        .route("/tracker/projects/{id}/milestones/list", post(list_milestones))
        .route("/tracker/public/projects/{id}/milestones/list", post(public_milestones))
        .route("/tracker/projects/{id}/milestones/get", post(get_milestone))
        .route("/tracker/public/projects/{id}/milestones/get", post(public_milestone))
        .route("/tracker/projects/{id}/milestones", post(create_milestone))
        .route("/tracker/projects/{id}/milestones/edit", post(edit_milestone))
        .route("/tracker/projects/{id}/milestones/state", post(set_milestone_state))
        .route("/tracker/projects/{id}/milestones/delete", post(delete_milestone))
        .route("/tracker/items/{key}/milestone", post(set_item_milestone))
        .route("/tracker/projects/{id}/duplicates/list", post(duplicate_pairs))
        .route("/tracker/projects/{id}/duplicates/resolve", post(resolve_pair))
        .route("/tracker/items/{key}/merge", post(merge_items))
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

async fn list_milestones(
    Extract(f): Extract<FakeGateway>,
    Path(p): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b, |t| t.list_milestones(&p, false)).await
}
async fn public_milestones(
    Extract(f): Extract<FakeGateway>,
    Path(p): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b, |t| t.list_milestones(&p, true)).await
}
handler!(get_milestone, run_read, get_milestone, false);
handler!(public_milestone, run_read, get_milestone, true);
handler!(create_milestone, run_write, create_milestone);
handler!(edit_milestone, run_write, edit_milestone);
handler!(set_milestone_state, run_write, set_milestone_state);
handler!(delete_milestone, run_write, delete_milestone);
handler!(set_item_milestone, run_write, set_item_milestone);
handler!(duplicate_pairs, run_read, duplicate_pairs);
handler!(resolve_pair, run_write, resolve_pair);
handler!(merge_items, run_write, merge_items);

pub(super) type Refusal = (StatusCode, &'static str);

const MAX_TITLE_BYTES: usize = 255;
const MAX_DESCRIPTION_BYTES: usize = 4096;
const MAX_MILESTONES: usize = 200;
const MILESTONE_TOP_ITEMS: usize = 3;
const MILESTONE_ACTIVITY: usize = 10;
const CLEARABLE: [&str; 3] = ["description", "due_date", "roadmap"];
const UNKNOWN_MILESTONE: &str = "tracker: unknown milestone";
const MALFORMED_MILESTONE: &str = "milestone: not a milestone id";
const MALFORMED_DUE_DATE: &str = "due_date: empty or a YYYY-MM-DD date";
const MILESTONE_CLOSED: &str = "milestone: the milestone is closed";
pub(super) const NO_VERSION: &str = "expected_version: at least 1";
pub(super) const NOTHING_TO_CHANGE: &str = "tracker: the write changes nothing";
const MAY_NOT_WRITE: &str = "tracker: this needs write on the project";
const TITLE_TAKEN: &str = "title: taken by another milestone of the project";
const ITEM_STALE: &str = "item version changed; reload and try again";
const MILESTONE_STALE: &str = "expected_version: the milestone is at another version";
const NO_DECISION: &str = "what: leaving needs-decision needs the decision";
const MAY_NOT_DECIDE: &str = "tracker: leaving needs-decision needs decide on the project";
const UNKNOWN_PAIR: &str = "tracker: unknown pair";

pub(super) fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => matches!(b, b'0'..=b'9' | b'a'..=b'f'),
        })
}

fn is_date(date: &str) -> bool {
    let b = date.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' || !date.bytes().filter(|c| *c != b'-').all(|c| c.is_ascii_digit())
    {
        return false;
    }
    let (year, month, day): (u32, u32, u32) = (
        date[0..4].parse().unwrap_or(0),
        date[5..7].parse().unwrap_or(0),
        date[8..10].parse().unwrap_or(0),
    );
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    year >= 1 && (1..=days).contains(&day)
}

fn check_fields(title: &str, title_needed: bool, description: &str, due_date: &str) -> Result<(), Refusal> {
    if (title_needed && title.is_empty()) || title.len() > MAX_TITLE_BYTES {
        return Err((INVALID, "title: 1 to 255 bytes"));
    }
    if description.len() > MAX_DESCRIPTION_BYTES {
        return Err((INVALID, "description: at most 4096 bytes"));
    }
    if !due_date.is_empty() && !is_date(due_date) {
        return Err((INVALID, MALFORMED_DUE_DATE));
    }
    Ok(())
}

fn check_target(milestone: &str, expected_version: i64) -> Result<(), Refusal> {
    if !is_uuid(milestone) {
        return Err((INVALID, MALFORMED_MILESTONE));
    }
    if expected_version < 1 {
        return Err((INVALID, NO_VERSION));
    }
    Ok(())
}

/// A milestone as the module's `tracker.milestone_ref` writes it into history and activity: {"id","title"}.
fn milestone_ref(milestone: &Value) -> Value {
    json!({ "id": milestone["id"], "title": milestone["title"] })
}

fn key_number(key: &str) -> i64 {
    key.rsplit('-').next().and_then(|n| n.parse().ok()).unwrap_or(0)
}

fn closed_item_state(state: &str) -> bool {
    matches!(state, "done" | "obsolete" | "duplicate")
}

impl Tracker {
    /// A milestone of `project` titled `title`, open, version 1, created by the caller.
    pub(crate) fn add_milestone(&mut self, project: &str, title: &str) -> Value {
        let pid = self.project_id(project).expect("project exists");
        let milestone = json!({
            "id": next_uuid(&mut self.next_id),
            "project": pid,
            "title": title,
            "description": "",
            "due_date": "",
            "state": "open",
            "roadmap": null,
            "version": 1,
            "created_by": self.caller_handle,
            "created_at": NOW,
            "updated_at": NOW,
        });
        self.milestones.push((pid, milestone.clone()));
        milestone
    }

    /// Puts item `key` on milestone `milestone` (an id) as the module's link would, replacing the one it was on.
    pub(crate) fn put_on_milestone(&mut self, key: &str, milestone: &str) {
        self.set_milestone_link(key, Some(milestone));
    }

    /// A pending pair of the open items `lower` and `higher` of `project`.
    pub(crate) fn add_pair(&mut self, project: &str, lower: &str, higher: &str, similarity: f64) -> Value {
        let pid = self.project_id(project).expect("project exists");
        let pair = json!({
            "id": next_uuid(&mut self.next_id),
            "project": pid,
            "lower": { "key": lower },
            "higher": { "key": higher },
            "similarity": similarity,
            "state": "pending",
            "resolved_by": "",
            "found_at": NOW,
        });
        assert!(self.items.iter().any(|i| i["key"] == lower) && self.items.iter().any(|i| i["key"] == higher));
        self.pairs.push((pid, pair.clone()));
        self.pair_view(&pair)
    }

    /// `pair` as the module answers it: each side is the item's summary read now (key, id, title, state, version),
    /// so a change of the item since the pair was found shows in the list.
    pub(crate) fn pair_view(&self, pair: &Value) -> Value {
        let fields: Vec<String> = ["id", "title", "state", "version"]
            .iter()
            .map(|f| (*f).to_string())
            .collect();
        let summary = |side: &str| {
            let key = pair[side]["key"].as_str().unwrap_or_default();
            let item = self.items.iter().find(|i| i["key"] == key).expect("item exists");
            project_item_summary(item, &fields)
        };
        let mut view = pair.clone();
        view["lower"] = summary("lower");
        view["higher"] = summary("higher");
        view
    }

    pub(super) fn writable_project(&self, id_or_key: &str) -> Result<Value, Refusal> {
        let proj = self.readable_project(id_or_key, false)?;
        if !proj["actions"].as_array().into_iter().flatten().any(|a| a == "write") {
            return Err((FORBIDDEN, MAY_NOT_WRITE));
        }
        Ok(proj)
    }

    fn milestone_at(&self, pid: &str, id: &str) -> Option<usize> {
        self.milestones.iter().position(|(p, m)| p == pid && m["id"] == id)
    }

    fn title_taken(&self, pid: &str, title: &str, except: Option<usize>) -> bool {
        self.milestones.iter().enumerate().any(|(at, (p, m))| {
            p == pid && Some(at) != except && text(m, "title").to_lowercase() == title.to_lowercase()
        })
    }

    /// The milestone item `key` is on.
    pub(crate) fn milestone_of(&self, key: &str) -> Option<Value> {
        let link = self
            .links
            .iter()
            .find(|l| l["from"] == key && l["kind"] == "milestone")?;
        self.milestones
            .iter()
            .find(|(_, m)| m["id"] == link["to"])
            .map(|(_, m)| m.clone())
    }

    /// `item` with the `milestone` it is on ({"id","title"}, null for none).
    pub(super) fn item_with_milestone(&self, mut item: Value) -> Value {
        item["milestone"] = match self.milestone_of(&text(&item, "key")) {
            Some(m) => json!({ "id": m["id"], "title": m["title"] }),
            None => Value::Null,
        };
        item
    }

    fn set_milestone_link(&mut self, key: &str, milestone: Option<&str>) {
        self.links.retain(|l| !(l["from"] == key && l["kind"] == "milestone"));
        if let Some(id) = milestone {
            self.links.push(json!({
                "from": key, "kind": "milestone", "to_kind": "milestone", "to": id, "source": "manual",
                "source_ref": "", "created_by": self.caller_handle, "on_behalf_of": "", "model": "",
                "created_at": NOW,
            }));
        }
    }

    /// Bumps item `key`'s version, writing one history entry with `changes`.
    fn bump_item(&mut self, key: &str, changes: Value) {
        let item = self.items.iter_mut().find(|i| i["key"] == key).expect("item exists");
        let version = item["version"].as_i64().unwrap_or(1) + 1;
        item["version"] = json!(version);
        item["updated_at"] = json!(NOW);
        let entry = json!({
            "version": version, "actor": self.caller_handle, "on_behalf_of": "", "model": "", "at": NOW,
            "reason": "update", "changes": changes,
        });
        self.history.entry(key.to_string()).or_default().push(entry);
    }

    /// Appends a row to the milestone's own history (create, edit, state): the module's `milestone_history`. The
    /// rows of the items on it are never copied here; [`Tracker::milestone_rows`] reads their history.
    pub(super) fn log_activity(&mut self, milestone: &str, changes: Value) {
        let entry = json!({
            "item": "", "actor": self.caller_handle, "on_behalf_of": "", "model": "", "at": NOW, "changes": changes,
        });
        self.milestone_activity
            .entry(milestone.to_string())
            .or_default()
            .push(entry);
    }

    /// The milestone's activity as the module reads it: its own history rows plus the history rows of every item
    /// currently on it the caller reads, newest first (equal times by item, then version, newest first), capped.
    fn milestone_rows(&self, milestone: &str, public: bool) -> Vec<Value> {
        let mut rows: Vec<(String, i64, Value)> = Vec::new();
        let own = self.milestone_activity.get(milestone).into_iter().flatten();
        for (at, entry) in own.enumerate() {
            rows.push((String::new(), at as i64 + 1, entry.clone()));
        }
        let keys = self
            .links
            .iter()
            .filter(|l| l["kind"] == "milestone" && l["to"] == milestone)
            .map(|l| text(l, "from"))
            .filter(|key| self.readable_item(key, public).is_ok());
        for key in keys {
            for h in self.history.get(&key).into_iter().flatten() {
                let entry = json!({
                    "item": key, "actor": h["actor"], "on_behalf_of": h["on_behalf_of"], "model": h["model"],
                    "at": h["at"], "changes": h["changes"],
                });
                rows.push((key.clone(), h["version"].as_i64().unwrap_or(0), entry));
            }
        }
        rows.sort_by(|a, b| {
            text(&b.2, "at")
                .cmp(&text(&a.2, "at"))
                .then_with(|| a.0.cmp(&b.0))
                .then_with(|| b.1.cmp(&a.1))
        });
        rows.into_iter().take(MILESTONE_ACTIVITY).map(|r| r.2).collect()
    }

    fn priority_rank(&self, priority: &str) -> i64 {
        self.vocabulary["priorities"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|p| p["name"] == priority)
            .and_then(|p| p["position"].as_i64())
            .unwrap_or(i64::MAX)
    }

    pub(super) fn milestone_row(&self, milestone: &Value, public: bool) -> Value {
        let id = text(milestone, "id");
        let items: Vec<Value> = self
            .links
            .iter()
            .filter(|l| l["kind"] == "milestone" && l["to"] == id.as_str())
            .filter_map(|l| self.readable_item(&text(l, "from"), public).ok())
            .collect();
        let state = |i: &Value| text(i, "state");
        let done = items.iter().filter(|i| state(i) == "done").count();
        let total = items
            .iter()
            .filter(|i| !matches!(state(i).as_str(), "obsolete" | "duplicate"))
            .count();
        let mut open: Vec<&Value> = items.iter().filter(|i| !closed_item_state(&state(i))).collect();
        let not_done: Vec<Value> = STATES
            .iter()
            .filter_map(|s| {
                let count = open.iter().filter(|i| state(i) == *s).count();
                (count > 0).then(|| json!({ "state": s, "count": count }))
            })
            .collect();
        open.sort_by_key(|i| (self.priority_rank(&text(i, "priority")), key_number(&text(i, "key"))));
        let top: Vec<Value> = open
            .iter()
            .take(MILESTONE_TOP_ITEMS)
            .map(|i| json!({ "key": i["key"], "title": i["title"], "state": i["state"], "priority": i["priority"] }))
            .collect();
        json!({ "milestone": milestone, "done": done, "total": total, "not_done": not_done, "top": top })
    }

    /// The milestones of project `pid`: open ones first by due date (none last), closed ones after.
    pub(super) fn sorted_milestones(&self, pid: &str) -> Vec<Value> {
        let mut mine: Vec<&Value> = self
            .milestones
            .iter()
            .filter(|(p, _)| p == pid)
            .map(|(_, m)| m)
            .collect();
        // The module's order: due date (none last), then lower(title), then id.
        mine.sort_by_key(|m| {
            (
                m["state"] == "closed",
                text(m, "due_date").is_empty(),
                text(m, "due_date"),
                text(m, "title").to_lowercase(),
                text(m, "id"),
            )
        });
        mine.into_iter().cloned().collect()
    }

    /// The open items of project `pid` on no milestone.
    pub(super) fn unassigned_open(&self, pid: &str) -> usize {
        self.items
            .iter()
            .filter(|i| i["project"] == pid && !closed_item_state(&text(i, "state")))
            .filter(|i| self.milestone_of(&text(i, "key")).is_none())
            .count()
    }

    pub(super) fn list_milestones(&self, id_or_key: &str, public: bool) -> Answer {
        let proj = self.readable_project(id_or_key, public)?;
        let pid = text(&proj, "id");
        let milestones: Vec<Value> = self
            .sorted_milestones(&pid)
            .iter()
            .map(|m| self.milestone_row(m, public))
            .collect();
        let unassigned_open = self.unassigned_open(&pid);
        Ok(Json(json!({ "milestones": milestones, "unassigned_open": unassigned_open })).into_response())
    }

    pub(super) fn get_milestone(&self, id_or_key: &str, body: &Value, public: bool) -> Answer {
        let milestone = text(body, "milestone");
        if !is_uuid(&milestone) {
            return Err((INVALID, MALFORMED_MILESTONE));
        }
        let proj = self.readable_project(id_or_key, public)?;
        let pid = text(&proj, "id");
        let at = self
            .milestone_at(&pid, &milestone)
            .ok_or((NOT_FOUND, UNKNOWN_MILESTONE))?;
        let row = self.milestone_row(&self.milestones[at].1, public);
        let on_it: Vec<String> = self
            .links
            .iter()
            .filter(|l| l["kind"] == "milestone" && l["to"] == milestone.as_str())
            .map(|l| text(l, "from"))
            .filter(|key| self.readable_item(key, public).is_ok())
            .collect();
        let mut plans: Vec<Value> = Vec::new();
        for (p, doc) in self
            .documents
            .iter()
            .filter(|(p, d)| *p == pid && d["doc_type"] == "plan")
        {
            let slug = text(doc, "slug");
            let mut addressed: Vec<String> = on_it
                .iter()
                .filter(|key| {
                    self.links
                        .iter()
                        .any(|l| l["kind"] == "addresses" && l["from"] == slug.as_str() && l["to"] == key.as_str())
                })
                .cloned()
                .collect();
            if addressed.is_empty() {
                continue;
            }
            addressed.sort_by_key(|k| key_number(k));
            let steps = self
                .doc_steps
                .get(&(p.clone(), slug.clone()))
                .cloned()
                .unwrap_or_default();
            plans.push(json!({
                "slug": slug, "title": doc["title"], "status": doc["status"],
                "done_steps": steps.iter().filter(|s| s["state"] == "done").count(),
                "total_steps": steps.len(), "addressed": addressed,
            }));
        }
        plans.sort_by_key(|p| text(p, "slug"));
        let activity = self.milestone_rows(&milestone, public);
        Ok(Json(json!({ "row": row, "plans": plans, "activity": activity })).into_response())
    }

    pub(super) fn create_milestone(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let (title, description, due_date) = (text(body, "title"), text(body, "description"), text(body, "due_date"));
        check_fields(&title, true, &description, &due_date)?;
        let roadmap = body["roadmap"].as_str();
        check_given_roadmap(roadmap)?;
        let pid = text(&self.writable_project(id_or_key)?, "id");
        let target = roadmap.map(|id| self.roadmap_target(&pid, id)).transpose()?;
        if self.milestones.iter().filter(|(p, _)| *p == pid).count() >= MAX_MILESTONES {
            return Err((INVALID, "tracker: the project holds 200 milestones, the most it may"));
        }
        if self.title_taken(&pid, &title, None) {
            return Err((INVALID, TITLE_TAKEN));
        }
        self.add_milestone(&pid, &title);
        let at = self.milestones.len() - 1;
        self.milestones[at].1["roadmap"] = target.clone().unwrap_or(Value::Null);
        self.milestones[at].1["description"] = json!(description);
        self.milestones[at].1["due_date"] = json!(due_date);
        let milestone = self.milestones[at].1.clone();
        // What the module records (`milestone_changes(NULL, new)`): every field set, with no old value.
        let mut changes = json!({ "title": [null, title], "state": [null, "open"] });
        if !description.is_empty() {
            changes["description"] = json!([null, description]);
        }
        if !due_date.is_empty() {
            changes["due_date"] = json!([null, due_date]);
        }
        if let Some(t) = target {
            changes["roadmap"] = json!([null, t]);
        }
        self.log_activity(&text(&milestone, "id"), changes);
        Ok((StatusCode::CREATED, Json(milestone)).into_response())
    }

    pub(super) fn edit_milestone(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let milestone = text(body, "milestone");
        let version = body["expected_version"].as_i64().unwrap_or(0);
        check_target(&milestone, version)?;
        let given = [
            ("title", text(body, "title")),
            ("description", text(body, "description")),
            ("due_date", text(body, "due_date")),
        ];
        check_fields(&given[0].1, false, &given[1].1, &given[2].1)?;
        let roadmap = body["roadmap"].as_str();
        check_given_roadmap(roadmap)?;
        let clear = texts(body, "clear");
        for (i, field) in clear.iter().enumerate() {
            if !CLEARABLE.contains(&field.as_str()) {
                return Err((INVALID, "clear: each one of description, due_date, roadmap"));
            }
            if clear[..i].contains(field) {
                return Err((INVALID, "clear: a field is repeated"));
            }
            if (field == "roadmap" && roadmap.is_some()) || given.iter().any(|(name, v)| name == field && !v.is_empty())
            {
                return Err((INVALID, "clear: a field is both given and cleared"));
            }
        }
        let pid = text(&self.writable_project(id_or_key)?, "id");
        let at = self
            .milestone_at(&pid, &milestone)
            .ok_or((NOT_FOUND, UNKNOWN_MILESTONE))?;
        if self.milestones[at].1["version"].as_i64() != Some(version) {
            return Err((CONFLICT, MILESTONE_STALE));
        }
        // The module checks the roadmap target before the title insert, so an unknown or archived roadmap wins.
        // Moving to another roadmap checks it as a create does; keeping the one it is on checks no state.
        let on = self.milestones[at].1["roadmap"].clone();
        let to = match roadmap {
            _ if clear.iter().any(|c| c == "roadmap") => Value::Null,
            Some(id) if on["id"] == id => on.clone(),
            Some(id) => self.roadmap_target(&pid, id)?,
            None => on.clone(),
        };
        if !given[0].1.is_empty() && self.title_taken(&pid, &given[0].1, Some(at)) {
            return Err((INVALID, TITLE_TAKEN));
        }
        let mut changes = serde_json::Map::new();
        for (field, value) in &given {
            let old = text(&self.milestones[at].1, field);
            let new = if clear.iter().any(|c| c == field) {
                String::new()
            } else {
                value.clone()
            };
            let wanted = !new.is_empty() || clear.iter().any(|c| c == field);
            if wanted && new != old {
                changes.insert((*field).to_string(), json!([old, new]));
            }
        }
        if to != on {
            changes.insert("roadmap".to_string(), json!([on, to]));
        }
        if changes.is_empty() {
            return Err((INVALID, NOTHING_TO_CHANGE));
        }
        let m = &mut self.milestones[at].1;
        for (field, pair) in &changes {
            m[field.as_str()] = pair[1].clone();
        }
        m["version"] = json!(version + 1);
        m["updated_at"] = json!(NOW);
        let row = m.clone();
        self.log_activity(&milestone, Value::Object(changes));
        Ok(Json(row).into_response())
    }

    pub(super) fn set_milestone_state(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let milestone = text(body, "milestone");
        let version = body["expected_version"].as_i64().unwrap_or(0);
        check_target(&milestone, version)?;
        let state = text(body, "state");
        if !matches!(state.as_str(), "open" | "closed") {
            return Err((INVALID, "state: not one of open, closed"));
        }
        let pid = text(&self.writable_project(id_or_key)?, "id");
        let at = self
            .milestone_at(&pid, &milestone)
            .ok_or((NOT_FOUND, UNKNOWN_MILESTONE))?;
        let m = &mut self.milestones[at].1;
        if m["version"].as_i64() != Some(version) {
            return Err((CONFLICT, MILESTONE_STALE));
        }
        if m["state"] == state.as_str() {
            return Err((INVALID, "state: the milestone is already in that state"));
        }
        let old = text(m, "state");
        m["state"] = json!(state);
        m["version"] = json!(version + 1);
        m["updated_at"] = json!(NOW);
        let row = m.clone();
        self.log_activity(&milestone, json!({ "state": [old, state] }));
        Ok(Json(row).into_response())
    }

    pub(super) fn delete_milestone(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let milestone = text(body, "milestone");
        let version = body["expected_version"].as_i64().unwrap_or(0);
        check_target(&milestone, version)?;
        let pid = text(&self.writable_project(id_or_key)?, "id");
        let at = self
            .milestone_at(&pid, &milestone)
            .ok_or((NOT_FOUND, UNKNOWN_MILESTONE))?;
        if self.milestones[at].1["version"].as_i64() != Some(version) {
            return Err((CONFLICT, MILESTONE_STALE));
        }
        let gone = milestone_ref(&self.milestones[at].1);
        let keys: Vec<String> = self
            .links
            .iter()
            .filter(|l| l["kind"] == "milestone" && l["to"] == milestone.as_str())
            .map(|l| text(l, "from"))
            .collect();
        for key in &keys {
            self.set_milestone_link(key, None);
            self.bump_item(key, json!({ "milestone": [gone, null] }));
        }
        self.milestones.remove(at);
        self.milestone_activity.remove(&milestone);
        Ok(StatusCode::NO_CONTENT.into_response())
    }

    pub(super) fn set_item_milestone(&mut self, key: &str, body: &Value) -> Answer {
        let milestone = text(body, "milestone");
        let version = body["expected_version"].as_i64().unwrap_or(0);
        if !milestone.is_empty() && !is_uuid(&milestone) {
            return Err((INVALID, MALFORMED_MILESTONE));
        }
        if version < 1 {
            return Err((INVALID, NO_VERSION));
        }
        let item = self.readable_item(key, false)?;
        let pid = text(&item, "project");
        self.writable_project(&pid)?;
        if item["version"].as_i64() != Some(version) {
            return Err((CONFLICT, ITEM_STALE));
        }
        let old = self.milestone_of(key);
        let new = if milestone.is_empty() {
            None
        } else {
            let at = self
                .milestone_at(&pid, &milestone)
                .ok_or((NOT_FOUND, UNKNOWN_MILESTONE))?;
            let m = self.milestones[at].1.clone();
            if m["state"] == "closed" {
                return Err((INVALID, MILESTONE_CLOSED));
            }
            Some(m)
        };
        match (&old, &new) {
            (None, None) => return Err((INVALID, "milestone: the item is on no milestone")),
            (Some(o), Some(n)) if o["id"] == n["id"] => return Err((INVALID, "milestone: the item is already on it")),
            _ => {}
        }
        let ref_of = |m: &Option<Value>| m.as_ref().map_or(Value::Null, milestone_ref);
        let changes = json!({ "milestone": [ref_of(&old), ref_of(&new)] });
        self.set_milestone_link(key, new.as_ref().and_then(|m| m["id"].as_str()));
        self.bump_item(key, changes);
        let item = self
            .items
            .iter()
            .find(|i| i["key"] == key)
            .cloned()
            .expect("item exists");
        Ok(Json(self.item_with_milestone(item)).into_response())
    }

    pub(super) fn duplicate_pairs(&self, id_or_key: &str, body: &Value) -> Answer {
        let pid = text(&self.admin_project(id_or_key)?, "id");
        let limit = check_limit(body, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT)?;
        let mut pending: Vec<Value> = self
            .pairs
            .iter()
            .filter(|(p, pair)| *p == pid && pair["state"] == "pending")
            .map(|(_, pair)| self.pair_view(pair))
            .collect();
        pending.sort_by(|a, b| {
            let (a, b) = (
                a["similarity"].as_f64().unwrap_or(0.0),
                b["similarity"].as_f64().unwrap_or(0.0),
            );
            b.partial_cmp(&a).unwrap_or(std::cmp::Ordering::Equal)
        });
        let (pairs, next) = page_vec(pending, &text(body, "cursor"), limit)?;
        let (last_scan, next_scan) = self.scans.get(&pid).cloned().unwrap_or_default();
        Ok(
            Json(json!({ "pairs": pairs, "last_scan": last_scan, "next_scan": next_scan, "next": next }))
                .into_response(),
        )
    }

    pub(super) fn resolve_pair(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let (pair, action) = (text(body, "pair"), text(body, "action"));
        let state = match action.as_str() {
            "dismiss" => "dismissed",
            "later" => "later",
            _ => return Err((INVALID, "action: not one of dismiss, later")),
        };
        if !is_uuid(&pair) {
            return Err((INVALID, "pair: not a pair id"));
        }
        let pid = text(&self.admin_project(id_or_key)?, "id");
        let handle = self.caller_handle.clone();
        let found = self
            .pairs
            .iter_mut()
            .find(|(p, row)| *p == pid && row["id"] == pair.as_str())
            .ok_or((NOT_FOUND, UNKNOWN_PAIR))?;
        if found.1["state"] != "pending" {
            return Err((CONFLICT, "pair: the pair is not pending"));
        }
        found.1["state"] = json!(state);
        found.1["resolved_by"] = json!(handle);
        let stored = found.1.clone();
        Ok(Json(self.pair_view(&stored)).into_response())
    }

    pub(super) fn merge_items(&mut self, from: &str, body: &Value) -> Answer {
        let into = text(body, "into");
        let (from_version, into_version) = (
            body["expected_from_version"].as_i64().unwrap_or(0),
            body["expected_into_version"].as_i64().unwrap_or(0),
        );
        if from_version < 1 || into_version < 1 {
            return Err((INVALID, NO_VERSION));
        }
        if from == into {
            return Err((INVALID, "into: the item itself"));
        }
        let from_item = self.readable_item(from, false)?;
        let into_item = self.readable_item(&into, false)?;
        let pid = text(&from_item, "project");
        self.admin_project(&pid)?;
        if into_item["project"] != from_item["project"] {
            return Err((INVALID, "into: an item of another project"));
        }
        // The module's order: the versions, a closed from, a plan step's task, then the state move to duplicate.
        if from_item["version"].as_i64() != Some(from_version) || into_item["version"].as_i64() != Some(into_version) {
            return Err((CONFLICT, ITEM_STALE));
        }
        if closed_item_state(&text(&from_item, "state")) {
            return Err((INVALID, "from: the item is closed"));
        }
        if self.links.iter().any(|l| l["from"] == from && l["kind"] == "part-of") {
            return Err((INVALID, "from: a plan step's task"));
        }
        // The move to duplicate takes no decision: tracker.set_item_state refuses leaving needs-decision without decide
        // (Forbidden) and, with it, without the decision (Invalid).
        if from_item["state"] == "needs-decision" {
            let may_decide = self.admin_project(&pid)?["actions"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|a| a == "decide");
            return Err(if may_decide {
                (INVALID, NO_DECISION)
            } else {
                (FORBIDDEN, MAY_NOT_DECIDE)
            });
        }
        // Links: the user-written item-to-item ones move, without repeats or a self-link.
        let same = |a: &Value, b: &Value| ["from", "kind", "to_kind", "to"].iter().all(|f| a[*f] == b[*f]);
        let movable = |l: &Value| {
            l["source"] == "manual"
                && l["to_kind"] == "item"
                && l["kind"] != "milestone"
                && (l["from"] == from || l["to"] == from)
        };
        let (candidates, mut kept): (Vec<Value>, Vec<Value>) =
            std::mem::take(&mut self.links).into_iter().partition(|l| movable(l));
        let mut moved_links = 0;
        for mut link in candidates {
            if link["from"] == from {
                link["from"] = json!(into);
            } else {
                link["to"] = json!(into);
            }
            if link["from"] != link["to"] && !kept.iter().any(|k| same(k, &link)) {
                kept.push(link);
                moved_links += 1;
            }
        }
        self.links = kept;
        // An open milestone moves to a survivor on none; a closed one stays on the merged item.
        let moving = self
            .milestone_of(from)
            .filter(|m| m["state"] != "closed" && self.milestone_of(&into).is_none());
        if let Some(m) = &moving {
            self.set_milestone_link(from, None);
            self.set_milestone_link(&into, m["id"].as_str());
            moved_links += 1;
        }
        self.links.push(json!({
            "from": from, "kind": "duplicates", "to_kind": "item", "to": into, "source": "manual", "source_ref": "",
            "created_by": self.caller_handle, "on_behalf_of": "", "model": "", "created_at": NOW,
        }));
        let moved = self.comments.remove(from).unwrap_or_default();
        let moved_comments = moved.len();
        self.comments.entry(into.clone()).or_default().extend(moved);
        let old_state = text(&from_item, "state");
        self.items.iter_mut().find(|i| i["key"] == from).expect("item exists")["state"] = json!("duplicate");
        {
            // The move to duplicate leaves in-progress, which releases the claim.
            let item = self.items.iter_mut().find(|i| i["key"] == from).expect("item exists");
            for field in ["claimed_by", "claimed_for", "claim_model", "claim_expires_at"] {
                item[field] = json!("");
            }
        }
        let mut from_changes = json!({ "state": [old_state, "duplicate"], "merged_into": [null, into] });
        let mut into_changes = json!({ "merged_from": [null, from] });
        if let Some(m) = &moving {
            from_changes["milestone"] = json!([milestone_ref(m), null]);
            into_changes["milestone"] = json!([null, milestone_ref(m)]);
        }
        self.bump_item(from, from_changes);
        self.bump_item(&into, into_changes);
        let handle = self.caller_handle.clone();
        for (p, pair) in &mut self.pairs {
            let keys = [pair["lower"]["key"].clone(), pair["higher"]["key"].clone()];
            if *p == pid && keys.contains(&json!(from)) && keys.contains(&json!(into)) {
                pair["state"] = json!("merged");
                pair["resolved_by"] = json!(handle);
            }
        }
        let item = |t: &Tracker, key: &str| {
            t.item_with_milestone(t.items.iter().find(|i| i["key"] == key).cloned().expect("item exists"))
        };
        Ok(Json(json!({
            "merged": item(self, from), "into": item(self, &into),
            "moved_links": moved_links, "moved_comments": moved_comments,
        }))
        .into_response())
    }
}
