use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde_json::{json, Value};

use super::{next_uuid, texts, Tracker, CONFLICT, FORBIDDEN, INVALID, NOT_FOUND};
use crate::fake_gateway::review::{is_lore_id, text, Answer, NOW};
use crate::gateway::tracker_types::{DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT, STATES};

const MILESTONE_LINK: &str = "kind: milestone is set by create_item, set_item_milestone and the merge only";

const DEFAULT_FIELDS: [&str; 7] = [
    "title",
    "item_type",
    "priority",
    "state",
    "owner",
    "delegate",
    "updated_at",
];

/// The checks of `modules/tracker/src/scope.rs` `check_patterns`, in the same order and messages (index included).
fn check_patterns(patterns: &[String]) -> Result<(), String> {
    if patterns.len() > 64 {
        return Err("patterns: at most 64".to_string());
    }
    for (i, pattern) in patterns.iter().enumerate() {
        if pattern.is_empty() || pattern.len() > 256 {
            return Err(format!("patterns[{i}]: 1 to 256 bytes"));
        }
        let bytes = pattern.as_bytes();
        let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
        if pattern.starts_with(['/', '\\']) || drive {
            return Err(format!("patterns[{i}]: a repository-relative path"));
        }
        if pattern.contains('\\') {
            return Err(format!("patterns[{i}]: a backslash; paths are /-separated"));
        }
        if pattern.split('/').any(|segment| segment == "..") {
            return Err(format!("patterns[{i}]: a .. segment"));
        }
        if pattern.chars().any(char::is_control) {
            return Err(format!("patterns[{i}]: a control character"));
        }
        if patterns[..i].contains(pattern) {
            return Err(format!("patterns[{i}]: a repeat"));
        }
    }
    Ok(())
}

fn valid_key(key: &str) -> bool {
    (2..=10).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_uppercase())
}

pub(super) fn check_limit(body: &Value, default: i64, max: i64) -> Result<usize, (StatusCode, &'static str)> {
    match body["limit"].as_i64().unwrap_or(0) {
        n if n < 0 => Err((INVALID, "limit must not be negative")),
        0 => Ok(default as usize),
        n => Ok(n.min(max) as usize),
    }
}

pub(super) fn page_vec(
    rows: Vec<Value>,
    cursor: &str,
    limit: usize,
) -> Result<(Vec<Value>, String), (StatusCode, &'static str)> {
    let start: usize = if cursor.is_empty() {
        0
    } else {
        cursor.parse().map_err(|_| (INVALID, "cursor is malformed"))?
    };
    let end = (start + limit).min(rows.len());
    let next = if end < rows.len() {
        end.to_string()
    } else {
        String::new()
    };
    Ok((rows[start.min(end)..end].to_vec(), next))
}

fn public_project_view(mut project: Value) -> Value {
    project["actions"] = json!([]);
    project["repository"] = json!("");
    project
}

impl Tracker {
    pub(super) fn project_id(&self, id_or_key: &str) -> Option<String> {
        self.projects
            .iter()
            .find(|p| p["id"] == id_or_key || p["key"] == id_or_key)
            .map(|p| text(p, "id"))
    }

    pub(super) fn readable_project(&self, id_or_key: &str, public: bool) -> Result<Value, (StatusCode, &'static str)> {
        let proj = self
            .projects
            .iter()
            .find(|p| p["id"] == id_or_key || p["key"] == id_or_key)
            .ok_or((NOT_FOUND, ""))?;
        if public {
            if proj["public"] != true {
                return Err((NOT_FOUND, ""));
            }
            return Ok(public_project_view(proj.clone()));
        }
        let id = text(proj, "id");
        let key = text(proj, "key");
        if self.unreadable.iter().any(|u| u == &id || u == &key) {
            return Err((NOT_FOUND, ""));
        }
        Ok(proj.clone())
    }

    pub(super) fn is_project_readable(&self, pid: &str, public: bool) -> bool {
        self.projects.iter().any(|p| {
            p["id"] == pid
                && if public {
                    p["public"] == true
                } else {
                    let key = text(p, "key");
                    !self.unreadable.iter().any(|u| u == pid || u == &key)
                }
        })
    }

    pub(super) fn readable_item(&self, key: &str, public: bool) -> Result<Value, (StatusCode, &'static str)> {
        let item = self.items.iter().find(|i| i["key"] == key).ok_or((NOT_FOUND, ""))?;
        if !self.is_project_readable(&text(item, "project"), public) {
            return Err((NOT_FOUND, ""));
        }
        Ok(item.clone())
    }

    fn link_target_readable(&self, link: &Value, key: &str, public: bool) -> bool {
        let (other_kind, other) = if link["from"] == key {
            (text(link, "to_kind"), text(link, "to"))
        } else {
            let kind = if link["kind"] == "addresses" {
                "document"
            } else {
                "item"
            };
            (kind.to_string(), text(link, "from"))
        };
        match other_kind.as_str() {
            "item" => self.readable_item(&other, public).is_ok(),
            "document" => self.document_readable(&other, public),
            _ => true,
        }
    }

    pub(super) fn admin_project(&self, id_or_key: &str) -> Result<Value, (StatusCode, &'static str)> {
        let proj = self.readable_project(id_or_key, false)?;
        let actions = proj["actions"].as_array().into_iter().flatten();
        if !actions.into_iter().any(|a| a == "admin") {
            return Err((FORBIDDEN, "admin action required"));
        }
        Ok(proj)
    }

    /// A create with a repository skips `can_create_project`: the fake models no lorehub role, so
    /// the caller links as [`Self::set_repository`] lets it.
    pub(super) fn create_project(&mut self, body: &Value) -> Answer {
        let repo = text(body, "repository");
        if !repo.is_empty() && !is_lore_id(&repo) {
            return Err((INVALID, "repository must be 32 lowercase hex characters"));
        }
        if repo.is_empty() && !self.can_create_project {
            return Err((FORBIDDEN, "missing create-project"));
        }
        let key = text(body, "key");
        let name = text(body, "name");
        if !valid_key(&key) {
            return Err((INVALID, "key: 2 to 10 ASCII uppercase letters"));
        }
        if name.is_empty() {
            return Err((INVALID, "name must not be empty"));
        }
        if self.projects.iter().any(|p| p["key"] == key.as_str()) {
            return Err((CONFLICT, "project key already exists"));
        }
        if !repo.is_empty() && self.projects.iter().any(|p| p["repository"] == repo.as_str()) {
            return Err((CONFLICT, "repository is already linked to another project"));
        }
        let public = body["public"].as_bool().unwrap_or(false);
        let mut proj = self.add_project(&key, &name, public);
        proj["description"] = json!(text(body, "description"));
        proj["repository"] = json!(repo);
        *self.projects.last_mut().unwrap() = proj.clone();
        Ok((StatusCode::CREATED, Json(proj)).into_response())
    }

    pub(super) fn list_projects(&self, body: &Value, public: bool) -> Answer {
        let limit = check_limit(body, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT)?;
        let cursor = text(body, "cursor");
        if !cursor.is_empty() && !valid_key(&cursor) {
            return Err((INVALID, "cursor is not a valid project key"));
        }
        let mut rows: Vec<Value> = self
            .projects
            .iter()
            .filter(|p| self.is_project_readable(&text(p, "id"), public))
            .map(|p| {
                if public {
                    public_project_view(p.clone())
                } else {
                    p.clone()
                }
            })
            .collect();
        rows.sort_by(|a, b| text(a, "key").cmp(&text(b, "key")));
        if !cursor.is_empty() {
            rows.retain(|p| text(p, "key") > cursor);
        }
        let has_more = rows.len() > limit;
        rows.truncate(limit);
        let next = if has_more {
            rows.last().map(|p| text(p, "key")).unwrap_or_default()
        } else {
            String::new()
        };
        Ok(Json(json!({ "projects": rows, "next": next })).into_response())
    }

    pub(super) fn project_by_repo(&self, body: &Value, public: bool) -> Answer {
        let repo = text(body, "repository");
        if !is_lore_id(&repo) {
            return Err((INVALID, "repository must be 32 lowercase hex characters"));
        }
        let proj = self
            .projects
            .iter()
            .find(|p| p["repository"] == repo.as_str() && self.is_project_readable(&text(p, "id"), public))
            .ok_or((NOT_FOUND, ""))?;
        let out = if public {
            public_project_view(proj.clone())
        } else {
            proj.clone()
        };
        Ok(Json(out).into_response())
    }

    pub(super) fn delete_project(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.admin_project(id_or_key)?;
        if text(body, "confirm_key") != text(&proj, "key") {
            return Err((INVALID, "confirm_key does not match project key"));
        }
        let pid = text(&proj, "id");
        self.projects.retain(|p| p["id"] != pid.as_str());
        Ok(StatusCode::NO_CONTENT.into_response())
    }

    pub(super) fn set_visibility(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.admin_project(id_or_key)?;
        let public = body["public"].as_bool().unwrap_or(false);
        let shown = body["shown_public"].as_bool().unwrap_or(false);
        if public == shown {
            return Err((INVALID, "visibility is already the requested value"));
        }
        if proj["public"].as_bool() != Some(shown) {
            return Err((CONFLICT, "project visibility changed; reload and try again"));
        }
        let pid = text(&proj, "id");
        if let Some(p) = self.projects.iter_mut().find(|p| p["id"] == pid.as_str()) {
            p["public"] = json!(public);
        }
        Ok(StatusCode::NO_CONTENT.into_response())
    }

    pub(super) fn set_repository(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.admin_project(id_or_key)?;
        let repo = text(body, "repository");
        let shown = text(body, "shown_repository");
        if (!repo.is_empty() && !is_lore_id(&repo)) || (!shown.is_empty() && !is_lore_id(&shown)) {
            return Err((INVALID, "repository must be 32 lowercase hex characters"));
        }
        if repo == shown {
            return Err((INVALID, "repository is unchanged"));
        }
        if text(&proj, "repository") != shown {
            return Err((CONFLICT, "project repository changed; reload and try again"));
        }
        if !repo.is_empty() && self.projects.iter().any(|p| p["repository"] == repo.as_str()) {
            return Err((CONFLICT, "repository is already linked to another project"));
        }
        let pid = text(&proj, "id");
        if let Some(p) = self.projects.iter_mut().find(|p| p["id"] == pid.as_str()) {
            p["repository"] = json!(repo);
        }
        Ok(StatusCode::NO_CONTENT.into_response())
    }

    pub(super) fn members(&self, id_or_key: &str) -> Answer {
        let proj = self.admin_project(id_or_key)?;
        let pid = text(&proj, "id");
        let members = self.members.get(&pid).cloned().unwrap_or_default();
        Ok(
            Json(json!({ "members": members, "grantable": ["viewer", "contributor", "maintainer", "admin"] }))
                .into_response(),
        )
    }

    pub(super) fn add_member(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.admin_project(id_or_key)?;
        let pid = text(&proj, "id");
        let handle = text(body, "handle");
        let role = text(body, "role");
        let Some((uid, _)) = self.users.iter().find(|(_, h)| h == &handle).cloned() else {
            return Err((INVALID, "no user has that handle"));
        };
        if !["viewer", "contributor", "maintainer", "admin"].contains(&role.as_str()) {
            return Err((INVALID, "unknown role"));
        }
        let list = self.members.entry(pid).or_default();
        if list.iter().any(|m| m["user"] == uid.as_str()) {
            return Err((CONFLICT, "user already holds a role on this project"));
        }
        let member = json!({ "user": uid, "handle": handle, "role": role });
        list.push(member.clone());
        Ok((StatusCode::CREATED, Json(member)).into_response())
    }

    pub(super) fn change_member(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.admin_project(id_or_key)?;
        let pid = text(&proj, "id");
        let user = text(body, "user");
        let role = text(body, "role");
        let shown = text(body, "shown_role");
        let list = self.members.entry(pid).or_default();
        let admins = list.iter().filter(|m| m["role"] == "admin").count();
        let Some(member) = list.iter_mut().find(|m| m["user"] == user.as_str()) else {
            return Err((CONFLICT, "member changed; reload and try again"));
        };
        if text(member, "role") != shown {
            return Err((CONFLICT, "member role changed; reload and try again"));
        }
        if shown == "admin" && role != "admin" && admins <= 1 {
            return Err((CONFLICT, "cannot remove admin from the project's last admin"));
        }
        member["role"] = json!(role);
        Ok(Json(member.clone()).into_response())
    }

    pub(super) fn remove_member(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.admin_project(id_or_key)?;
        let pid = text(&proj, "id");
        let user = text(body, "user");
        let shown = text(body, "shown_role");
        let list = self.members.entry(pid).or_default();
        let admins = list.iter().filter(|m| m["role"] == "admin").count();
        let Some(idx) = list.iter().position(|m| m["user"] == user.as_str()) else {
            return Err((CONFLICT, "member changed; reload and try again"));
        };
        if text(&list[idx], "role") != shown {
            return Err((CONFLICT, "member role changed; reload and try again"));
        }
        if shown == "admin" && admins <= 1 {
            return Err((CONFLICT, "cannot remove the project's last admin"));
        }
        list.remove(idx);
        Ok(StatusCode::NO_CONTENT.into_response())
    }

    pub(super) fn areas(&self, id_or_key: &str, public: bool) -> Answer {
        let proj = self.readable_project(id_or_key, public)?;
        let pid = text(&proj, "id");
        let areas = self.areas.get(&pid).cloned().unwrap_or_default();
        Ok(Json(json!({ "areas": areas })).into_response())
    }

    pub(super) fn add_area_op(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.admin_project(id_or_key)?;
        let pid = text(&proj, "id");
        let name = text(body, "name");
        if name.is_empty() {
            return Err((INVALID, "area name must not be empty"));
        }
        let list = self.areas.entry(pid).or_default();
        if list.iter().any(|a| a["name"] == name.as_str()) {
            return Err((INVALID, "area already exists"));
        }
        let area = json!({ "id": next_uuid(&mut self.next_id), "name": name, "archived": false });
        list.push(area.clone());
        Ok((StatusCode::CREATED, Json(area)).into_response())
    }

    pub(super) fn rename_area(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.admin_project(id_or_key)?;
        let pid = text(&proj, "id");
        let area_id = text(body, "area");
        let name = text(body, "name");
        if name.is_empty() {
            return Err((INVALID, "area name must not be empty"));
        }
        let list = self.areas.entry(pid).or_default();
        if list
            .iter()
            .any(|a| a["id"] != area_id.as_str() && a["name"] == name.as_str())
        {
            return Err((INVALID, "area already exists"));
        }
        let area = list
            .iter_mut()
            .find(|a| a["id"] == area_id.as_str())
            .ok_or((NOT_FOUND, ""))?;
        if area["archived"] == true {
            return Err((INVALID, "archived area cannot be renamed"));
        }
        area["name"] = json!(name);
        Ok(Json(area.clone()).into_response())
    }

    /// `tracker.setAreaPaths`: [`check_patterns`], then the project and area.
    pub(super) fn set_area_paths(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let patterns = texts(body, "patterns");
        if let Err(message) = check_patterns(&patterns) {
            // The fake lives for one test process: leaking the message keeps `Answer`'s static text.
            return Err((INVALID, Box::leak(message.into_boxed_str())));
        }
        let proj = self.admin_project(id_or_key)?;
        let pid = text(&proj, "id");
        let area_id = text(body, "area");
        let area = self
            .areas
            .get(&pid)
            .and_then(|list| list.iter().find(|a| a["id"] == area_id.as_str()))
            .ok_or((NOT_FOUND, ""))?;
        if area["archived"] == true {
            return Err((INVALID, "archived area cannot be changed"));
        }
        self.area_paths.insert(area_id.clone(), patterns.clone());
        Ok(Json(json!({ "area": area_id, "patterns": patterns })).into_response())
    }

    /// The scope mode of project `pid`: `warn` until one is set.
    fn scope_mode_of(&self, pid: &str) -> &str {
        self.scope_modes.get(pid).map_or("warn", String::as_str)
    }

    /// `tracker.setScopeMode`: compare-and-set on `from_mode`, a stale one a Conflict naming the current mode.
    pub(super) fn set_scope_mode(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let (mode, from_mode) = (text(body, "mode"), text(body, "from_mode"));
        if !["off", "warn", "enforce"].contains(&from_mode.as_str()) {
            return Err((INVALID, "from_mode: one of off, warn, enforce"));
        }
        if !["off", "warn", "enforce"].contains(&mode.as_str()) {
            return Err((INVALID, "mode: one of off, warn, enforce"));
        }
        if mode == from_mode {
            return Err((INVALID, "mode: the same as from_mode"));
        }
        let proj = self.admin_project(id_or_key)?;
        let pid = text(&proj, "id");
        match self.scope_mode_of(&pid) {
            current if current == from_mode => {}
            "off" => return Err((CONFLICT, "from_mode: the project is off")),
            "enforce" => return Err((CONFLICT, "from_mode: the project is enforce")),
            _ => return Err((CONFLICT, "from_mode: the project is warn")),
        }
        self.scope_modes.insert(pid, mode.clone());
        let by = self.caller_handle.clone();
        Ok(Json(json!({ "mode": mode, "updated_by": by, "updated_at": NOW })).into_response())
    }

    /// `tracker.stepScope`: the scope mode and each live area with its patterns.
    pub(super) fn step_scope(&self, id_or_key: &str) -> Answer {
        let proj = self.readable_project(id_or_key, false)?;
        let pid = text(&proj, "id");
        let areas: Vec<Value> = self
            .areas
            .get(&pid)
            .into_iter()
            .flatten()
            .filter(|a| a["archived"] != true)
            .map(|a| {
                let id = text(a, "id");
                let patterns = self.area_paths.get(&id).cloned().unwrap_or_default();
                json!({ "area": id, "name": a["name"], "patterns": patterns })
            })
            .collect();
        let mode = self.scope_mode_of(&pid);
        let set = self.scope_modes.contains_key(&pid);
        let by = if set { self.caller_handle.as_str() } else { "" };
        let at = if set { NOW } else { "" };
        Ok(
            Json(json!({ "mode": { "mode": mode, "updated_by": by, "updated_at": at }, "areas": areas }))
                .into_response(),
        )
    }

    pub(super) fn archive_area(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.admin_project(id_or_key)?;
        let pid = text(&proj, "id");
        let area_id = text(body, "area");
        let list = self.areas.entry(pid).or_default();
        let area = list
            .iter_mut()
            .find(|a| a["id"] == area_id.as_str())
            .ok_or((NOT_FOUND, ""))?;
        area["archived"] = json!(true);
        Ok(StatusCode::NO_CONTENT.into_response())
    }

    pub(super) fn create_item(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.readable_project(id_or_key, false)?;
        let pid = text(&proj, "id");
        let title = text(body, "title");
        if title.is_empty() {
            return Err((INVALID, "title must not be empty"));
        }
        let item_type = text(body, "item_type");
        if item_type.is_empty() {
            return Err((INVALID, "item_type must not be empty"));
        }
        let distinct = text(body, "distinct_because");
        if distinct.is_empty() {
            let needle = title.to_lowercase();
            let candidates: Vec<Value> = self
                .items
                .iter()
                .filter(|i| {
                    i["project"] == pid.as_str()
                        && !matches!(text(i, "state").as_str(), "done" | "obsolete" | "duplicate")
                })
                .filter(|i| {
                    let t = text(i, "title").to_lowercase();
                    t == needle || t.contains(&needle) || needle.contains(&t)
                })
                .take(5)
                .map(|i| json!({ "key": i["key"], "title": i["title"], "state": i["state"], "score": 0.9_f32 }))
                .collect();
            if !candidates.is_empty() {
                return Ok(Json(json!({ "created": Value::Null, "candidates": candidates })).into_response());
            }
        }
        let mut item = self.add_item(&pid, &title, &item_type, "open");
        item["body"] = json!(text(body, "body"));
        item["priority"] = json!(text(body, "priority"));
        item["flags"] = json!(texts(body, "flags"));
        item["area"] = json!(text(body, "area"));
        if !text(body, "owner").is_empty() {
            item["owner"] = json!(text(body, "owner"));
        }
        item["delegate"] = json!(text(body, "delegate"));
        item["on_behalf_of"] = json!(text(body, "on_behalf_of"));
        item["model"] = json!(text(body, "model"));
        *self.items.last_mut().unwrap() = item.clone();
        Ok(Json(json!({ "created": item, "candidates": [] })).into_response())
    }

    pub(super) fn get_item(&self, key: &str, public: bool) -> Answer {
        let item = self.item_with_milestone(self.readable_item(key, public)?);
        let all_comments = self.comments.get(key).cloned().unwrap_or_default();
        let more_comments = all_comments.len() > self.max_shown;
        let comments_start = all_comments.len().saturating_sub(self.max_shown);
        let comments = all_comments[comments_start..].to_vec();
        let next_comments = if more_comments {
            self.max_shown.to_string()
        } else {
            String::new()
        };

        let all_links: Vec<Value> = self
            .links
            .iter()
            .filter(|l| {
                l["kind"] != "milestone"
                    && (l["from"] == key || (l["to_kind"] == "item" && l["to"] == key))
                    && self.link_target_readable(l, key, public)
            })
            .cloned()
            .collect();
        let more_links = all_links.len() > self.max_shown;
        let links: Vec<Value> = all_links.into_iter().take(self.max_shown).collect();
        let next_links = if more_links {
            self.max_shown.to_string()
        } else {
            String::new()
        };

        let all_decisions: Vec<Value> = self
            .decisions
            .iter()
            .filter(|(_, d)| d["item"] == key)
            .map(|(_, d)| d.clone())
            .collect();
        let more_decisions = all_decisions.len() > self.max_shown;
        let dec_start = all_decisions.len().saturating_sub(self.max_shown);
        let decisions = all_decisions[dec_start..].to_vec();

        Ok(Json(json!({
            "item": item,
            "comments": comments,
            "more_comments": more_comments,
            "links": links,
            "more_links": more_links,
            "decisions": decisions,
            "more_decisions": more_decisions,
            "next_comments": next_comments,
            "next_links": next_links,
        }))
        .into_response())
    }

    fn filter_history_link_side(&self, side: Value, public: bool) -> Value {
        let Value::Array(entries) = side else {
            return Value::Null;
        };
        let kept: Vec<Value> = entries
            .into_iter()
            .filter(|entry| match (entry["to_kind"].as_str(), entry["to"].as_str()) {
                (Some("item"), Some(to)) => self.readable_item(to, public).is_ok(),
                (Some("document"), Some(to)) => self.document_readable(to, public),
                _ => true,
            })
            .collect();
        if kept.is_empty() {
            Value::Null
        } else {
            Value::Array(kept)
        }
    }

    pub(super) fn item_history(&self, key: &str, body: &Value, public: bool) -> Answer {
        self.readable_item(key, public)?;
        let limit = check_limit(body, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT)?;
        let mut entries = self.history.get(key).cloned().unwrap_or_default();
        entries.reverse();
        for entry in &mut entries {
            let Some(changes) = entry.get_mut("changes").and_then(Value::as_object_mut) else {
                continue;
            };
            // The module's `history_store` shows a milestone by its title: {"id","title"} becomes the title.
            if let Some(Value::Array(pair)) = changes.get_mut("milestone") {
                for side in pair.iter_mut() {
                    if let Some(title) = side.get("title").cloned() {
                        *side = title;
                    }
                }
            }
            let Some(Value::Array(pair)) = changes.remove("links") else {
                continue;
            };
            let mut filtered: Vec<Value> = pair
                .into_iter()
                .map(|side| self.filter_history_link_side(side, public))
                .collect();
            if filtered.iter().any(|side| !side.is_null()) {
                while filtered.len() < 2 {
                    filtered.push(Value::Null);
                }
                changes.insert("links".to_string(), Value::Array(filtered));
            }
        }
        let (entries, next) = page_vec(entries, &text(body, "cursor"), limit)?;
        Ok(Json(json!({ "entries": entries, "next": next })).into_response())
    }

    /// `modules/tracker/src/step_events.rs` `item_step_events`: signed-in callers only (the route has no public
    /// twin), an item the caller cannot read is NotFound, newest event first, a page of `limit` with the next cursor.
    pub(super) fn step_events(&self, key: &str, body: &Value) -> Answer {
        self.readable_item(key, false)?;
        let limit = check_limit(body, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT)?;
        let mut events = self.step_events.get(key).cloned().unwrap_or_default();
        events.reverse();
        let (events, next) = page_vec(events, &text(body, "cursor"), limit)?;
        Ok(Json(json!({ "events": events, "next": next })).into_response())
    }

    pub(super) fn item_comments(&self, key: &str, body: &Value, public: bool) -> Answer {
        self.readable_item(key, public)?;
        let limit = check_limit(body, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT)?;
        let mut all = self.comments.get(key).cloned().unwrap_or_default();
        all.reverse();
        let (mut page, next) = page_vec(all, &text(body, "cursor"), limit)?;
        page.reverse();
        Ok(Json(json!({ "comments": page, "next": next })).into_response())
    }

    pub(super) fn item_links(&self, key: &str, body: &Value, public: bool) -> Answer {
        self.readable_item(key, public)?;
        let limit = check_limit(body, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT)?;
        let all: Vec<Value> = self
            .links
            .iter()
            .filter(|l| {
                l["kind"] != "milestone"
                    && (l["from"] == key || (l["to_kind"] == "item" && l["to"] == key))
                    && self.link_target_readable(l, key, public)
            })
            .cloned()
            .collect();
        let (links, next) = page_vec(all, &text(body, "cursor"), limit)?;
        Ok(Json(json!({ "links": links, "next": next })).into_response())
    }

    pub(super) fn list_items(&self, id_or_key: &str, body: &Value, public: bool) -> Answer {
        let proj = self.readable_project(id_or_key, public)?;
        let pid = text(&proj, "id");
        let limit = check_limit(body, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT)?;
        let query = text(body, "query");
        let mut fields = texts(body, "fields");
        if fields.is_empty() {
            fields = DEFAULT_FIELDS.iter().map(|s| (*s).to_string()).collect();
        }
        let terms = parse_query(&query).map_err(|reason| (INVALID, reason))?;
        let sort = terms
            .iter()
            .find(|t| t.field == "sort")
            .map_or("new", |t| t.value.as_str());
        let cursor = text(body, "cursor");
        // A cursor of another sort is malformed; `sort:new` keeps the bare offset.
        let cursor = match sort {
            "new" => cursor.as_str(),
            _ if cursor.is_empty() => "",
            _ => cursor
                .strip_prefix(&format!("{sort}:"))
                .ok_or((INVALID, "cursor is malformed"))?,
        };
        self.check_names(&pid, &terms)?;
        let mut kept: Vec<(&Value, Placed)> = self
            .items
            .iter()
            .rev()
            .filter(|i| i["project"] == pid.as_str())
            .map(|i| (i, self.placed(&pid, i)))
            .filter(|(i, placed)| terms.iter().all(|term| term_matches(i, placed, term)))
            .collect();
        match sort {
            "updated" => kept.sort_by_key(|(i, _)| std::cmp::Reverse(text(i, "updated_at"))),
            "priority" => kept.sort_by_key(|(i, _)| self.priority_position(&text(i, "priority"))),
            _ => {}
        }
        let rows: Vec<Value> = kept
            .into_iter()
            .map(|(i, placed)| {
                let mut shown = self.item_with_milestone(i.clone());
                if shown["milestone"].is_null() {
                    shown["milestone"] = json!({ "id": "", "title": "" });
                }
                let (slug, title) = placed.plan.unwrap_or_default();
                shown["plan"] = json!({ "slug": slug, "title": title });
                project_item_summary(&shown, &fields)
            })
            .collect();
        let (items, next) = page_vec(rows, cursor, limit)?;
        let next = if next.is_empty() || sort == "new" {
            next
        } else {
            format!("{sort}:{next}")
        };
        Ok(Json(json!({ "items": items, "next": next })).into_response())
    }

    /// The module's refusal of a milestone title, plan slug or handle that names nothing, before any item is read.
    fn check_names(&self, pid: &str, terms: &[Term]) -> Result<(), (StatusCode, &'static str)> {
        for term in terms {
            match term.field.as_str() {
                "milestone" => {
                    let title = term.value.to_lowercase();
                    let known = self
                        .milestones
                        .iter()
                        .any(|(p, m)| p == pid && text(m, "title").to_lowercase() == title);
                    if !known {
                        return Err((INVALID, "milestone: no milestone of that title in the project"));
                    }
                }
                "plan" => {
                    let known = self
                        .documents
                        .iter()
                        .any(|(p, d)| p == pid && d["doc_type"] == "plan" && d["slug"] == term.value.as_str());
                    if !known {
                        return Err((INVALID, "plan: no plan of that slug in the project"));
                    }
                }
                "owner" | "delegate" | "claimed_for" | "on_behalf_of"
                    if term.value != self.caller_handle && !self.users.iter().any(|(_, h)| *h == term.value) =>
                {
                    return Err((INVALID, "query: no user has that handle"));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The milestone, plan and area name of `item`.
    fn placed(&self, pid: &str, item: &Value) -> Placed {
        let key = text(item, "key");
        let area = text(item, "area");
        Placed {
            milestone: self.milestone_of(&key).map(|m| text(&m, "title")),
            plan: self.plan_of(pid, &key),
            area: self
                .areas
                .get(pid)
                .into_iter()
                .flatten()
                .find(|a| a["id"] == area.as_str())
                .map(|a| text(a, "name"))
                .unwrap_or_default(),
        }
    }

    /// The slug and title of the document `key` is a step's task of (`tracker.item_plan`): a step row or a `part-of`
    /// link, and not a step removed from its plan.
    fn plan_of(&self, pid: &str, key: &str) -> Option<(String, String)> {
        let removed = |slug: &str| {
            self.doc_steps
                .get(&(pid.to_string(), slug.to_string()))
                .into_iter()
                .flatten()
                .any(|row| row["key"] == key && row.get("position").is_some_and(Value::is_null))
        };
        let in_step = |slug: &str| {
            self.doc_steps
                .get(&(pid.to_string(), slug.to_string()))
                .into_iter()
                .flatten()
                .any(|row| row["key"] == key)
        };
        let linked = |slug: &str| {
            self.links
                .iter()
                .any(|l| l["from"] == key && l["kind"] == "part-of" && l["to_kind"] == "document" && l["to"] == slug)
        };
        self.documents
            .iter()
            .filter(|(p, _)| p == pid)
            .map(|(_, d)| (text(d, "slug"), text(d, "title")))
            .find(|(slug, _)| (in_step(slug) || linked(slug)) && !removed(slug))
    }

    /// Where `priority` stands in the vocabulary; one it does not hold, none included, is after every position.
    fn priority_position(&self, priority: &str) -> i64 {
        self.vocabulary["priorities"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|p| p["name"] == priority)
            .and_then(|p| p["position"].as_i64())
            .unwrap_or(i64::MAX)
    }

    pub(super) fn comment(&mut self, key: &str, body: &Value) -> Answer {
        self.readable_item(key, false)?;
        let comment_body = text(body, "body");
        if comment_body.is_empty() {
            return Err((INVALID, "body must not be empty"));
        }
        let mut c = self.add_comment(key, &comment_body);
        c["on_behalf_of"] = json!(text(body, "on_behalf_of"));
        c["model"] = json!(text(body, "model"));
        *self.comments.get_mut(key).unwrap().last_mut().unwrap() = c.clone();
        Ok(Json(c).into_response())
    }

    pub(super) fn record_decision(&mut self, key: &str, body: &Value) -> Answer {
        let item = self.readable_item(key, false)?;
        let what = text(body, "what");
        if what.is_empty() {
            return Err((INVALID, "what must not be empty"));
        }
        let pid = text(&item, "project");
        let decided_by = {
            let d = text(body, "decided_by");
            if d.is_empty() {
                self.caller_handle.clone()
            } else {
                d
            }
        };
        let dec = self.add_decision(
            &pid,
            json!({
                "item": key,
                "document": "",
                "recorded_by": self.caller_handle,
                "on_behalf_of": text(body, "on_behalf_of"),
                "model": text(body, "model"),
                "decided_by": decided_by,
                "what": what,
                "quote": text(body, "quote"),
            }),
        );
        Ok(Json(dec).into_response())
    }

    pub(super) fn decisions(&self, id_or_key: &str, body: &Value, public: bool) -> Answer {
        let proj = self.readable_project(id_or_key, public)?;
        let pid = text(&proj, "id");
        let limit = check_limit(body, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT)?;
        let query = text(body, "query");
        let tokens: Vec<&str> = query.split_whitespace().collect();
        let rows: Vec<Value> = self
            .decisions
            .iter()
            .rev()
            .filter(|(p, _)| p == &pid)
            .filter(|(_, d)| {
                tokens.iter().all(|tok| {
                    if let Some(k) = tok.strip_prefix("item:") {
                        d["item"] == k
                    } else if let Some(s) = tok.strip_prefix("doc:") {
                        d["document"] == s
                    } else if let Some(who) = tok.strip_prefix("decided_by:") {
                        d["decided_by"] == who
                    } else {
                        false
                    }
                })
            })
            .map(|(_, d)| d.clone())
            .collect();
        let (decisions, next) = page_vec(rows, &text(body, "cursor"), limit)?;
        Ok(Json(json!({ "decisions": decisions, "next": next })).into_response())
    }

    pub(super) fn link(&mut self, key: &str, body: &Value) -> Answer {
        self.readable_item(key, false)?;
        let kind = text(body, "kind");
        if kind == "milestone" {
            return Err((INVALID, MILESTONE_LINK));
        }
        let to_kind = {
            let k = text(body, "to_kind");
            if k.is_empty() {
                "item".to_string()
            } else {
                k
            }
        };
        let to = text(body, "to");
        if to_kind == "item" {
            self.readable_item(&to, false)?;
            if to == key {
                return Err((INVALID, "cannot link item to itself"));
            }
        }
        if self.links.iter().any(|l| {
            l["from"] == key && l["kind"] == kind.as_str() && l["to_kind"] == to_kind.as_str() && l["to"] == to.as_str()
        }) {
            return Err((INVALID, "link already exists"));
        }
        let link = json!({
            "from": key,
            "kind": kind,
            "to_kind": to_kind,
            "to": to,
            "source": "manual",
            "source_ref": "",
            "created_by": self.caller_handle,
            "on_behalf_of": text(body, "on_behalf_of"),
            "model": text(body, "model"),
            "created_at": NOW,
        });
        self.links.push(link.clone());
        Ok(Json(link).into_response())
    }

    pub(super) fn unlink(&mut self, key: &str, body: &Value) -> Answer {
        self.readable_item(key, false)?;
        let kind = text(body, "kind");
        if kind == "milestone" {
            return Err((INVALID, MILESTONE_LINK));
        }
        let to_kind = {
            let k = text(body, "to_kind");
            if k.is_empty() {
                "item".to_string()
            } else {
                k
            }
        };
        let to = text(body, "to");
        let before = self.links.len();
        self.links.retain(|l| {
            !(l["from"] == key
                && l["kind"] == kind.as_str()
                && l["to_kind"] == to_kind.as_str()
                && l["to"] == to.as_str())
        });
        if self.links.len() == before {
            return Err((NOT_FOUND, ""));
        }
        Ok(StatusCode::OK.into_response())
    }

    pub(super) fn set_fields(&mut self, key: &str, body: &Value) -> Answer {
        self.readable_item(key, false)?;
        let expected = body["expected_version"].as_i64().unwrap_or(0);
        let clear = texts(body, "clear");
        let item = self.items.iter_mut().find(|i| i["key"] == key).unwrap();
        if item["version"].as_i64() != Some(expected) {
            return Err((CONFLICT, "item version changed; reload and try again"));
        }
        for field in &clear {
            match field.as_str() {
                "flags" => item["flags"] = json!([]),
                "delegate" | "area" | "body" | "priority" => item[field.as_str()] = json!(""),
                _ => return Err((INVALID, "unknown clear field")),
            }
        }
        for field in ["title", "body", "item_type", "priority", "area", "owner", "delegate"] {
            let v = text(body, field);
            if !v.is_empty() {
                item[field] = json!(v);
            }
        }
        let flags = texts(body, "flags");
        if !flags.is_empty() {
            item["flags"] = json!(flags);
        }
        let ver = item["version"].as_i64().unwrap_or(1) + 1;
        item["version"] = json!(ver);
        item["updated_at"] = json!(NOW);
        let updated = item.clone();
        Ok(Json(self.item_with_milestone(updated)).into_response())
    }

    pub(super) fn set_state(&mut self, key: &str, body: &Value) -> Answer {
        self.readable_item(key, false)?;
        let expected = body["expected_version"].as_i64().unwrap_or(0);
        let state = text(body, "state");
        if !STATES.contains(&state.as_str()) {
            return Err((INVALID, "unknown state"));
        }
        let subject = text(body, "subject");
        let what = text(body, "what");
        let item = self.items.iter_mut().find(|i| i["key"] == key).unwrap();
        if item["version"].as_i64() != Some(expected) {
            return Err((CONFLICT, "item version changed; reload and try again"));
        }
        let prev = text(item, "state");
        if state == "needs-decision" && subject.is_empty() {
            return Err((INVALID, "subject is required for needs-decision"));
        }
        if prev == "needs-decision" && state != "needs-decision" && what.is_empty() {
            return Err((INVALID, "decision what is required when leaving needs-decision"));
        }
        item["state"] = json!(state);
        item["decision_subject"] = json!(if state == "needs-decision" {
            subject
        } else {
            String::new()
        });
        let ver = item["version"].as_i64().unwrap_or(1) + 1;
        item["version"] = json!(ver);
        item["updated_at"] = json!(NOW);
        let updated = item.clone();
        if prev == "needs-decision" && state != "needs-decision" {
            let pid = text(&updated, "project");
            self.add_decision(
                &pid,
                json!({
                    "item": key,
                    "document": "",
                    "recorded_by": self.caller_handle,
                    "on_behalf_of": text(body, "on_behalf_of"),
                    "model": text(body, "model"),
                    "decided_by": if text(body, "decided_by").is_empty() { self.caller_handle.clone() } else { text(body, "decided_by") },
                    "what": what,
                    "quote": text(body, "quote"),
                }),
            );
        }
        Ok(Json(self.item_with_milestone(updated)).into_response())
    }

    pub(super) fn unclaim(&mut self, key: &str, _body: &Value) -> Answer {
        self.readable_item(key, false)?;
        let item = self.items.iter_mut().find(|i| i["key"] == key).unwrap();
        if text(item, "claimed_by").is_empty() {
            return Err((INVALID, "item is not claimed"));
        }
        item["claimed_by"] = json!("");
        item["claimed_for"] = json!("");
        item["claim_model"] = json!("");
        item["claim_expires_at"] = json!("");
        item["state"] = json!("open");
        let ver = item["version"].as_i64().unwrap_or(1) + 1;
        item["version"] = json!(ver);
        let updated = item.clone();
        Ok(Json(self.item_with_milestone(updated)).into_response())
    }

    pub(super) fn my_claims(&self, body: &Value) -> Answer {
        let limit = check_limit(body, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT)?;
        let fields = [
            "title",
            "item_type",
            "priority",
            "state",
            "owner",
            "delegate",
            "version",
            "updated_at",
            "claimed_by",
            "claimed_for",
            "claim_model",
            "claim_expires_at",
        ]
        .map(str::to_string);
        let rows: Vec<Value> = self
            .items
            .iter()
            .filter(|i| self.is_project_readable(&text(i, "project"), false))
            .filter(|i| {
                i["claimed_by"] == self.caller_handle.as_str() || i["claimed_for"] == self.caller_handle.as_str()
            })
            .map(|i| project_item_summary(i, &fields))
            .collect();
        let (items, next) = page_vec(rows, &text(body, "cursor"), limit)?;
        Ok(Json(json!({ "items": items, "next": next })).into_response())
    }

    pub(super) fn commits(&self, body: &Value, public: bool) -> Answer {
        let proj = self.readable_project(&text(body, "project"), public)?;
        let pid = text(&proj, "id");
        let limit = check_limit(body, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT)?;
        let plan = text(body, "plan");
        let step_keys: Vec<String> = if plan.is_empty() {
            Vec::new()
        } else {
            self.doc_steps
                .get(&(pid.clone(), plan.clone()))
                .into_iter()
                .flatten()
                .map(|s| text(s, "key"))
                .collect()
        };
        let rows: Vec<Value> = self
            .commits
            .iter()
            .rev()
            .filter(|(p, _)| p == &pid)
            .filter(|(_, c)| {
                (plan.is_empty() || c["plan"] == plan.as_str() || step_keys.iter().any(|k| c["task_key"] == k.as_str()))
                    && (text(body, "task").is_empty() || c["task_key"] == text(body, "task").as_str())
                    && (text(body, "repository").is_empty() || c["repository"] == text(body, "repository").as_str())
            })
            .map(|(_, c)| c.clone())
            .collect();
        let (commits, next) = page_vec(rows, &text(body, "cursor"), limit)?;
        Ok(Json(json!({ "commits": commits, "next": next })).into_response())
    }
}

/// Splits on whitespace, except inside a double-quoted value that follows a `:` (`milestone:"Ashfall Alpha"`), which stays
/// whole with its quotes; a quote never closed ends at the query's end (`modules/tracker/src/query.rs` `split_tokens`).
fn split_tokens(query: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start: Option<usize> = None;
    let mut quoted = false;
    let mut prev = ' ';
    for (at, ch) in query.char_indices() {
        if quoted {
            if ch == '"' {
                quoted = false;
            }
        } else if ch.is_whitespace() {
            if let Some(from) = start.take() {
                tokens.push(&query[from..at]);
            }
        } else {
            start.get_or_insert(at);
            if ch == '"' && prev == ':' {
                quoted = true;
            }
        }
        prev = ch;
    }
    if let Some(from) = start {
        tokens.push(&query[from..]);
    }
    tokens
}

/// `value` without the double quotes around it, when it has both.
fn unquoted(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
}

/// One `field:value` token of a list query, `-` negated, or a word (`field` empty).
pub(super) struct Term {
    negated: bool,
    field: String,
    value: String,
}

/// `trackerapi::QUERY_FIELDS`, each negatable.
const QUERY_FIELDS: [&str; 12] = [
    "state",
    "type",
    "priority",
    "flag",
    "area",
    "owner",
    "delegate",
    "claimed_for",
    "on_behalf_of",
    "model",
    "milestone",
    "plan",
];
/// `trackerapi::PRESENCE_FIELDS`.
const PRESENCE_FIELDS: [&str; 10] = [
    "priority",
    "flag",
    "area",
    "owner",
    "delegate",
    "claimed_for",
    "on_behalf_of",
    "model",
    "milestone",
    "plan",
];
const SORTS: [&str; 3] = ["new", "updated", "priority"];

/// `modules/tracker/src/query.rs` `parse`: the terms of `query`, or the refusal it gives before any I/O.
pub(super) fn parse_query(query: &str) -> Result<Vec<Term>, &'static str> {
    if query.len() > 512 {
        return Err("query: at most 512 bytes");
    }
    let tokens = split_tokens(query);
    if tokens.len() > 16 {
        return Err("query: at most 16 tokens");
    }
    let mut terms = Vec::with_capacity(tokens.len());
    let mut sorts = 0;
    for token in tokens {
        let (negated, positive) = match token.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, token),
        };
        let is_name = |name: &str| !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
        let Some((field, value)) = positive.split_once(':').filter(|(field, _)| is_name(field)) else {
            terms.push(Term {
                negated: false,
                field: String::new(),
                value: token.to_string(),
            });
            continue;
        };
        if negated && !QUERY_FIELDS.contains(&field) {
            return Err("query: - excludes a value of a filter field only");
        }
        let value = unquoted(value);
        if value.is_empty() {
            return Err("query: a value is needed");
        }
        match field {
            "state" if !STATES.contains(&value) => return Err("state: one of the item states"),
            "no" if !PRESENCE_FIELDS.contains(&value) => return Err("no: not a presence field"),
            "has" if !PRESENCE_FIELDS.contains(&value) => return Err("has: not a presence field"),
            "linked"
                if value
                    .rsplit_once('-')
                    .is_none_or(|(k, n)| k.is_empty() || n.parse::<u64>().is_err()) =>
            {
                return Err("linked: not an item key");
            }
            "sort" if !SORTS.contains(&value) => return Err("sort: one of new, updated, priority"),
            "sort" => {
                sorts += 1;
                if sorts > 1 {
                    return Err("sort: at most one");
                }
            }
            "no" | "has" | "linked" => {}
            field if !QUERY_FIELDS.contains(&field) => return Err("query: unknown field"),
            _ => {}
        }
        terms.push(Term {
            negated,
            field: field.to_string(),
            value: value.to_string(),
        });
    }
    Ok(terms)
}

/// What an item is on, as a term reads it.
struct Placed {
    milestone: Option<String>,
    plan: Option<(String, String)>,
    area: String,
}

/// Whether `item`'s `field` equals `value`, or holds it.
fn field_is(item: &Value, placed: &Placed, field: &str, value: &str) -> bool {
    match field {
        "milestone" => placed
            .milestone
            .as_ref()
            .is_some_and(|title| title.to_lowercase() == value.to_lowercase()),
        "plan" => placed.plan.as_ref().is_some_and(|(slug, _)| slug == value),
        "flag" => item["flags"].as_array().is_some_and(|f| f.iter().any(|x| x == value)),
        "type" => item["item_type"] == value,
        "area" => item["area"] == value || (!placed.area.is_empty() && placed.area == value),
        "state" | "priority" | "owner" | "delegate" | "claimed_for" | "on_behalf_of" | "model" => item[field] == value,
        _ => false,
    }
}

fn is_set(item: &Value, placed: &Placed, field: &str) -> bool {
    match field {
        "milestone" => placed.milestone.is_some(),
        "plan" => placed.plan.is_some(),
        "flag" => item["flags"].as_array().is_some_and(|f| !f.is_empty()),
        _ => item[field].as_str().is_some_and(|s| !s.is_empty()),
    }
}

fn term_matches(item: &Value, placed: &Placed, term: &Term) -> bool {
    match term.field.as_str() {
        "" => {
            let hay = format!("{} {}", text(item, "title"), text(item, "body")).to_lowercase();
            hay.contains(&term.value.to_lowercase())
        }
        "no" => !is_set(item, placed, &term.value),
        "has" => is_set(item, placed, &term.value),
        "sort" => true,
        field => field_is(item, placed, field, &term.value) != term.negated,
    }
}

pub(super) fn project_item_summary(item: &Value, fields: &[String]) -> Value {
    let mut map = serde_json::Map::new();
    map.insert("key".to_string(), item["key"].clone());
    for field in fields {
        if let Some(val) = item.get(field) {
            map.insert(field.clone(), val.clone());
        }
    }
    Value::Object(map)
}
