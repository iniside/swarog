//! The document ops of the fake tracker: reads, the decision recording and the status setting.

use axum::response::IntoResponse;
use axum::Json;
use serde_json::{json, Value};

use super::ops::{check_limit, page_vec};
use super::{Tracker, CONFLICT, FORBIDDEN, INVALID, NOT_FOUND};
use crate::fake_gateway::review::{text, Answer, NOW};
use crate::gateway::tracker_types::{DEFAULT_PAGE_LIMIT, DOC_STATUSES, MAX_PAGE_LIMIT, MAX_REVISION_PAGE};

const MAX_TITLE_BYTES: usize = 255;
const EDIT_UNREADABLE: &str =
    "edit: the plan would not read back as edited (a `## ` or `### ` line outside a code fence, or an open fence)";
const NOT_STRUCTURED: &str = "slug: the document is not a plan stored with its structure; sync it with the tracker CLI";

/// Refuses a field of `edit` that `op` does not read and one of `needs` it lacks, as the module's `check_fields`.
fn check_fields(
    edit: &Value,
    op: &'static str,
    needs: &[&str],
    optional: &[&str],
) -> Result<(), (axum::http::StatusCode, &'static str)> {
    for field in ["title", "body", "id", "tags", "after"] {
        let set = !edit[field].is_null();
        if needs.contains(&field) && !set {
            return Err((
                INVALID,
                Box::leak(format!("{field}: the {op} edit needs it").into_boxed_str()),
            ));
        }
        if set && !needs.contains(&field) && !optional.contains(&field) {
            return Err((
                INVALID,
                Box::leak(format!("{field}: the {op} edit does not use it").into_boxed_str()),
            ));
        }
    }
    Ok(())
}

impl Tracker {
    pub(super) fn document_readable(&self, slug: &str, public: bool) -> bool {
        self.documents
            .iter()
            .any(|(pid, d)| d["slug"] == slug && self.is_project_readable(pid, public))
    }

    pub(super) fn document_decision(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.readable_project(id_or_key, false)?;
        let pid = text(&proj, "id");
        let slug = text(body, "slug");
        if !self
            .documents
            .iter()
            .any(|(p, d)| p == &pid && d["slug"] == slug.as_str())
        {
            return Err((NOT_FOUND, ""));
        }
        let what = text(body, "what");
        if what.is_empty() {
            return Err((INVALID, "what must not be empty"));
        }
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
                "item": "",
                "document": slug,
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

    pub(super) fn get_document(&self, id_or_key: &str, body: &Value, public: bool) -> Answer {
        let proj = self.readable_project(id_or_key, public)?;
        let pid = text(&proj, "id");
        let slug = text(body, "slug");
        let doc = self
            .documents
            .iter()
            .find(|(p, d)| p == &pid && d["slug"] == slug.as_str())
            .map(|(_, d)| d.clone())
            .ok_or((NOT_FOUND, ""))?;
        let mut doc = doc;
        if doc.get("structured").is_none() {
            doc["structured"] = json!(false);
        }
        let mut steps = self
            .doc_steps
            .get(&(pid.clone(), slug.clone()))
            .cloned()
            .unwrap_or_default();
        for step in &mut steps {
            for (field, value) in [
                ("position", Value::Null),
                ("tags", json!([])),
                ("edited_after_approval", json!(false)),
            ] {
                if step.get(field).is_none() {
                    step[field] = value;
                }
            }
        }
        let step_keys: Vec<String> = steps.iter().map(|s| text(s, "key")).collect();
        let all_commits: Vec<Value> = self
            .commits
            .iter()
            .rev()
            .filter(|(p, c)| {
                p == &pid && (c["plan"] == slug.as_str() || step_keys.iter().any(|k| c["task_key"] == k.as_str()))
            })
            .map(|(_, c)| c.clone())
            .collect();
        let more_commits = all_commits.len() > self.max_doc_commits;
        let commits: Vec<Value> = all_commits.into_iter().take(self.max_doc_commits).collect();
        let addresses: Vec<Value> = self
            .links
            .iter()
            .filter(|l| l["from"] == slug.as_str() && l["kind"] == "addresses")
            .filter_map(|l| self.readable_item(&text(l, "to"), public).ok())
            .map(|i| json!({ "key": i["key"], "title": i["title"], "state": i["state"] }))
            .collect();
        let all_decisions: Vec<Value> = self
            .decisions
            .iter()
            .filter(|(p, d)| p == &pid && d["document"] == slug.as_str())
            .map(|(_, d)| d.clone())
            .collect();
        let more_decisions = all_decisions.len() > self.max_shown;
        let dec_start = all_decisions.len().saturating_sub(self.max_shown);
        let decisions = all_decisions[dec_start..].to_vec();
        Ok(Json(json!({
            "document": doc,
            "steps": steps,
            "commits": commits,
            "more_commits": more_commits,
            "addresses": addresses,
            "decisions": decisions,
            "more_decisions": more_decisions,
        }))
        .into_response())
    }

    pub(super) fn list_documents(&self, id_or_key: &str, body: &Value, public: bool) -> Answer {
        let proj = self.readable_project(id_or_key, public)?;
        let pid = text(&proj, "id");
        let limit = check_limit(body, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT)?;
        let doc_type = text(body, "doc_type");
        let query = text(body, "query").to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut rows: Vec<Value> = self
            .documents
            .iter()
            .filter(|(p, _)| p == &pid)
            .filter(|(_, d)| doc_type.is_empty() || d["doc_type"] == doc_type.as_str())
            .filter(|(_, d)| {
                let hay = format!("{} {}", text(d, "title"), text(d, "body")).to_lowercase();
                words.iter().all(|w| hay.contains(w))
            })
            .map(|(p, d)| {
                let slug = text(d, "slug");
                let steps = self
                    .doc_steps
                    .get(&(p.clone(), slug.clone()))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let done = steps.iter().filter(|s| s["state"] == "done").count() as i64;
                json!({
                    "slug": slug,
                    "doc_type": d["doc_type"],
                    "status": d["status"],
                    "title": d["title"],
                    "version": d["version"],
                    "updated_at": d["updated_at"],
                    "steps_total": steps.len() as i64,
                    "steps_done": done,
                })
            })
            .collect();
        rows.sort_by(|a, b| text(a, "slug").cmp(&text(b, "slug")));
        let (documents, next) = page_vec(rows, &text(body, "cursor"), limit)?;
        Ok(Json(json!({ "documents": documents, "next": next })).into_response())
    }

    pub(super) fn document_revisions(&self, id_or_key: &str, body: &Value, public: bool) -> Answer {
        let proj = self.readable_project(id_or_key, public)?;
        let pid = text(&proj, "id");
        let slug = text(body, "slug");
        if !self
            .documents
            .iter()
            .any(|(p, d)| p == &pid && d["slug"] == slug.as_str())
        {
            return Err((NOT_FOUND, ""));
        }
        let limit = check_limit(body, MAX_REVISION_PAGE, MAX_REVISION_PAGE)?;
        let mut rows = self.doc_revisions.get(&(pid, slug)).cloned().unwrap_or_default();
        rows.reverse();
        let (revisions, next) = page_vec(rows, &text(body, "cursor"), limit)?;
        Ok(Json(json!({ "revisions": revisions, "next": next })).into_response())
    }

    /// `trackerapi::User::edit_plan`: needs the write action, the field rules of each op, a plan stored with its structure
    /// (else a Conflict) and `expected_version` equal to the stored version (a Conflict naming it); applies the op with
    /// `planmarkdown`, stores the render and the next version.
    pub(super) fn edit_plan(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.readable_project(id_or_key, false)?;
        let pid = text(&proj, "id");
        let slug = text(body, "slug");
        let index = self
            .documents
            .iter()
            .position(|(p, d)| p == &pid && d["slug"] == slug.as_str())
            .ok_or((NOT_FOUND, ""))?;
        if !proj["actions"].as_array().into_iter().flatten().any(|a| a == "write") {
            return Err((FORBIDDEN, "write action required"));
        }
        let expected = body["expected_version"].as_i64().unwrap_or(0);
        if expected < 0 {
            return Err((INVALID, "expected_version: must not be negative"));
        }
        let edit = &body["edit"];
        let str_of = |field: &str| edit[field].as_str().map(str::to_string);
        let tags: Option<Vec<String>> = edit["tags"]
            .as_array()
            .map(|a| a.iter().filter_map(|t| t.as_str().map(str::to_string)).collect());
        let after = str_of("after");
        let leak = |m: String| -> &'static str { Box::leak(m.into_boxed_str()) };
        let op = edit["op"].as_str().unwrap_or("");
        let tag_list = |id: &str| match &tags {
            Some(t) if !t.is_empty() => Ok(()),
            _ => Err((INVALID, leak(format!("tags: step {id} has no tags")))),
        };
        match op {
            "section" => check_fields(edit, "section", &["title", "body"], &[])?,
            "remove_section" => check_fields(edit, "remove_section", &["title"], &[])?,
            "tags" => check_fields(edit, "tags", &["id", "tags"], &[])?,
            "add_step" => check_fields(edit, "add_step", &["id", "title", "body", "tags"], &["after"])?,
            "remove_step" => check_fields(edit, "remove_step", &["id"], &[])?,
            "move_step" => check_fields(edit, "move_step", &["id"], &["after"])?,
            _ => return Err((INVALID, "op: the edit needs one")),
        }
        let step_id = str_of("id").unwrap_or_default();
        if matches!(op, "tags" | "add_step") {
            tag_list(&step_id)?;
        }
        if after.as_deref() == Some(step_id.as_str()) && !step_id.is_empty() {
            return Err((INVALID, leak(format!("after: step {step_id} cannot go after itself"))));
        }
        let title = str_of("title").unwrap_or_default();
        let multi = title.contains(['\n', '\r']);
        match op {
            "section" | "remove_section" if title.is_empty() || title.len() > MAX_TITLE_BYTES || multi => {
                return Err((
                    INVALID,
                    leak(format!(
                        "edit: a section title is 1 to {MAX_TITLE_BYTES} bytes on one line"
                    )),
                ));
            }
            "add_step" if title.is_empty() || step_id.len() + 2 + title.len() > MAX_TITLE_BYTES || multi => {
                return Err((
                    INVALID,
                    leak(format!(
                        "title: a step title is one line, with `{step_id}: ` at most {MAX_TITLE_BYTES} bytes"
                    )),
                ));
            }
            _ => {}
        }
        if self.documents[index].1["structured"] != true {
            return Err((CONFLICT, NOT_STRUCTURED));
        }
        let stored = self.documents[index].1["version"].as_i64().unwrap_or(1);
        if expected != stored {
            return Err((
                CONFLICT,
                leak(format!("expected_version: the document is at version {stored}")),
            ));
        }
        let parsed = planmarkdown::parse(&text(&self.documents[index].1, "body"), None).map_err(|e| {
            (
                INVALID,
                leak(format!(
                    "the stored plan does not parse: {}",
                    e.first().map(|e| e.message.as_str()).unwrap_or("")
                )),
            )
        })?;
        let mut plan = parsed.plan;
        let before = plan.clone();
        let missing = |what: &str, name: &str| (INVALID, leak(format!("edit: the plan has no {what} {name}")));
        let at = |plan: &planmarkdown::Plan, name: &str| {
            plan.steps
                .iter()
                .position(|s| s.id == name)
                .ok_or_else(|| missing("step", name))
        };
        let place = |plan: &planmarkdown::Plan| match &after {
            None => Ok(0),
            Some(a) => at(plan, a).map(|i| i + 1),
        };
        let body_text = planmarkdown::trim_blank(&str_of("body").unwrap_or_default().replace("\r\n", "\n")).to_string();
        let slot = (pid.clone(), slug.clone());
        let mut added: Option<String> = None;
        match op {
            "section" => match plan.sections.iter().position(|s| s.title == title) {
                Some(i) => plan.sections[i].body = body_text,
                None => plan.sections.push(planmarkdown::Section {
                    title: title.clone(),
                    body: body_text,
                }),
            },
            "remove_section" => {
                if title == planmarkdown::STEPS_SECTION {
                    return Err((INVALID, "edit: the Steps section holds the steps and cannot be removed"));
                }
                let i = plan
                    .sections
                    .iter()
                    .position(|s| s.title == title)
                    .ok_or_else(|| missing("section", &title))?;
                plan.sections.remove(i);
            }
            "tags" => {
                let i = at(&plan, &step_id)?;
                plan.steps[i].tags = tags.clone().unwrap_or_default();
            }
            "add_step" => {
                let used = self
                    .doc_steps
                    .get(&slot)
                    .is_some_and(|rows| rows.iter().any(|r| r["id"] == step_id.as_str()));
                if used || plan.steps.iter().any(|s| s.id == step_id) {
                    return Err((
                        INVALID,
                        leak(format!(
                            "id: step {step_id} is or was a step of this plan; a step id is never reused"
                        )),
                    ));
                }
                let to = place(&plan)?;
                plan.steps.insert(
                    to,
                    planmarkdown::Step {
                        id: step_id.clone(),
                        key: None,
                        title: title.clone(),
                        tags: tags.clone().unwrap_or_default(),
                        body: body_text,
                    },
                );
                added = Some(step_id.clone());
            }
            "remove_step" => {
                let i = at(&plan, &step_id)?;
                plan.steps.remove(i);
            }
            _ => {
                let step = plan.steps.remove(at(&plan, &step_id)?);
                let to = place(&plan)?;
                plan.steps.insert(to, step);
            }
        }
        if plan == before {
            return Ok(Json(json!({ "version": stored })).into_response());
        }
        // The edit must read back as made: same sections, same steps in order, the added step whole.
        let ids_tags = |p: &planmarkdown::Plan| {
            p.steps
                .iter()
                .map(|s| (s.id.clone(), s.tags.clone()))
                .collect::<Vec<_>>()
        };
        let whole = |p: &planmarkdown::Plan| {
            added
                .as_deref()
                .and_then(|id| p.steps.iter().find(|s| s.id == id))
                .cloned()
        };
        let reads_back = planmarkdown::parse(&planmarkdown::render(&plan), None).is_ok_and(|p| {
            p.plan.sections == plan.sections && ids_tags(&p.plan) == ids_tags(&plan) && whole(&p.plan) == whole(&plan)
        });
        if !reads_back {
            return Err((INVALID, EDIT_UNREADABLE));
        }
        if let Some(id) = &added {
            let item = self.add_item(&text(&proj, "key"), &format!("{id}: {title}"), "task", "open");
            let key = text(&item, "key");
            let step = plan.steps.iter_mut().find(|s| s.id == *id).expect("the added step");
            if let Some(task) = self.items.last_mut() {
                task["body"] = json!(step.body);
            }
            step.key = Some(key.clone());
            self.doc_steps.entry(slot.clone()).or_default().push(json!({
                "id": id, "key": key, "title": format!("{id}: {title}"), "state": "open", "claimed_for": null,
            }));
        }
        if op == "remove_step" {
            let key = self
                .doc_steps
                .get(&slot)
                .and_then(|rows| rows.iter().find(|r| r["id"] == step_id.as_str()))
                .map(|r| text(r, "key"));
            if let Some(key) = key {
                // `tracker.retire_step_tasks`: a closed task and one in needs-decision stay as they are.
                let stays = |state: &Value| matches!(state.as_str(), Some("done" | "obsolete" | "needs-decision"));
                for task in self
                    .items
                    .iter_mut()
                    .filter(|i| i["key"] == key.as_str() && !stays(&i["state"]))
                {
                    task["state"] = json!("obsolete");
                    task["claimed_for"] = json!("");
                }
                if let Some(row) = self.doc_steps.get_mut(&slot).and_then(|rows| {
                    rows.iter_mut()
                        .find(|r| r["id"] == step_id.as_str() && !stays(&r["state"]))
                }) {
                    row["state"] = json!("obsolete");
                    row["claimed_for"] = Value::Null;
                }
            }
        }
        // The steps as the module lists them: live ones in plan order with position and tags, then the removed ones.
        if let Some(rows) = self.doc_steps.get_mut(&slot) {
            let mut old = std::mem::take(rows);
            for (i, s) in plan.steps.iter().enumerate() {
                if let Some(p) = old.iter().position(|r| r["id"] == s.id.as_str()) {
                    let mut row = old.remove(p);
                    row["position"] = json!(i + 1);
                    row["tags"] = json!(s.tags);
                    rows.push(row);
                }
            }
            let number = |r: &Value| {
                text(r, "id")
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse::<u64>()
                    .unwrap_or(0)
            };
            old.sort_by_key(|r| (number(r), text(r, "id")));
            for mut row in old {
                row["position"] = Value::Null;
                row["tags"] = json!([]);
                rows.push(row);
            }
        }
        plan.version = stored + 1;
        let doc = &mut self.documents[index].1;
        doc["body"] = json!(planmarkdown::render(&plan));
        doc["version"] = json!(stored + 1);
        Ok(Json(json!({ "version": stored + 1 })).into_response())
    }

    /// `trackerapi::Items::set_document_status`: needs the write action (and admin for a move to `in progress` or from `in progress` or `done`), compares `from_status` with the stored status
    /// (a Conflict naming it), records the change as the document's newest.
    pub(super) fn set_document_status(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.readable_project(id_or_key, false)?;
        let pid = text(&proj, "id");
        let slug = text(body, "slug");
        let index = self
            .documents
            .iter()
            .position(|(p, d)| p == &pid && d["slug"] == slug.as_str())
            .ok_or((NOT_FOUND, ""))?;
        if !proj["actions"].as_array().into_iter().flatten().any(|a| a == "write") {
            return Err((FORBIDDEN, "write action required"));
        }
        let (from, to) = (text(body, "from_status"), text(body, "status"));
        if !DOC_STATUSES.contains(&from.as_str()) || !DOC_STATUSES.contains(&to.as_str()) || from == to {
            return Err((
                INVALID,
                "from_status and status must be two different document statuses",
            ));
        }
        let approves = to == "in progress" || from == "in progress" || from == "done";
        if approves && !proj["actions"].as_array().into_iter().flatten().any(|a| a == "admin") {
            return Err((FORBIDDEN, "admin action required"));
        }
        let stored = text(&self.documents[index].1, "status");
        if stored != from {
            return Err((
                CONFLICT,
                Box::leak(format!("the document's status is {stored:?}").into_boxed_str()),
            ));
        }
        let change = json!({
            "from_status": from,
            "status": to,
            "changed_by": self.caller_handle,
            "on_behalf_of": text(body, "on_behalf_of"),
            "model": text(body, "model"),
            "changed_at": NOW,
        });
        self.documents[index].1["status"] = json!(to);
        self.documents[index].1["status_change"] = change.clone();
        Ok(Json(change).into_response())
    }
}
