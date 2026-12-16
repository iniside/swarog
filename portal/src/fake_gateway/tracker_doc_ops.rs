//! The document ops of the fake tracker: reads, the decision recording and the status setting.

use axum::response::IntoResponse;
use axum::Json;
use serde_json::{json, Value};

use super::ops::{check_limit, page_vec};
use super::{Tracker, CONFLICT, FORBIDDEN, INVALID, NOT_FOUND};
use crate::fake_gateway::review::{text, Answer, NOW};
use crate::gateway::tracker_types::{DEFAULT_PAGE_LIMIT, DOC_STATUSES, MAX_PAGE_LIMIT, MAX_REVISION_PAGE};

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
        if !self.documents.iter().any(|(p, d)| p == &pid && d["slug"] == slug.as_str()) {
            return Err((NOT_FOUND, ""));
        }
        let what = text(body, "what");
        if what.is_empty() {
            return Err((INVALID, "what must not be empty"));
        }
        let decided_by = {
            let d = text(body, "decided_by");
            if d.is_empty() { self.caller_handle.clone() } else { d }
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
        let mut steps = self.doc_steps.get(&(pid.clone(), slug.clone())).cloned().unwrap_or_default();
        for step in &mut steps {
            for (field, value) in [("position", Value::Null), ("tags", json!([])), ("edited_after_approval", json!(false))] {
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
            .filter(|(p, c)| p == &pid && (c["plan"] == slug.as_str() || step_keys.iter().any(|k| c["task_key"] == k.as_str())))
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
                let steps = self.doc_steps.get(&(p.clone(), slug.clone())).map(Vec::as_slice).unwrap_or(&[]);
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
        if !self.documents.iter().any(|(p, d)| p == &pid && d["slug"] == slug.as_str()) {
            return Err((NOT_FOUND, ""));
        }
        let limit = check_limit(body, MAX_REVISION_PAGE, MAX_REVISION_PAGE)?;
        let mut rows = self.doc_revisions.get(&(pid, slug)).cloned().unwrap_or_default();
        rows.reverse();
        let (revisions, next) = page_vec(rows, &text(body, "cursor"), limit)?;
        Ok(Json(json!({ "revisions": revisions, "next": next })).into_response())
    }

    /// `trackerapi::Items::set_document_status`: needs the write action (and admin for a move to `in progress` or from `in progress` or `done`), compares `from_status` with the stored status
    /// (a Conflict naming it), records the change as the document's newest.
    pub(super) fn set_document_status(&mut self, id_or_key: &str, body: &Value) -> Answer {
        let proj = self.readable_project(id_or_key, false)?;
        let pid = text(&proj, "id");
        let slug = text(body, "slug");
        let index = self.documents.iter().position(|(p, d)| p == &pid && d["slug"] == slug.as_str()).ok_or((NOT_FOUND, ""))?;
        if !proj["actions"].as_array().into_iter().flatten().any(|a| a == "write") {
            return Err((FORBIDDEN, "write action required"));
        }
        let (from, to) = (text(body, "from_status"), text(body, "status"));
        if !DOC_STATUSES.contains(&from.as_str()) || !DOC_STATUSES.contains(&to.as_str()) || from == to {
            return Err((INVALID, "from_status and status must be two different document statuses"));
        }
        let approves = to == "in progress" || from == "in progress" || from == "done";
        if approves && !proj["actions"].as_array().into_iter().flatten().any(|a| a == "admin") {
            return Err((FORBIDDEN, "admin action required"));
        }
        let stored = text(&self.documents[index].1, "status");
        if stored != from {
            return Err((CONFLICT, Box::leak(format!("the document's status is {stored:?}").into_boxed_str())));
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
