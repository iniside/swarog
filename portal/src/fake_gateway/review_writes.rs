//! What the fake's review does to a merge request: create, comments, verdicts, viewed files, the timeline, the
//! source branches and the ops on one request.

use serde_json::{json, Value};

use super::*;

impl Reviews {
    pub(super) fn create(&mut self, body: &Value) -> Answer {
        let (repository, source, target) = (
            text(body, "repository"),
            text(body, "source_branch"),
            text(body, "target_branch"),
        );
        if !is_lore_id(&source) {
            return Err(SOURCE_NOT_ID);
        }
        if !is_lore_id(&target) {
            return Err(TARGET_NOT_ID);
        }
        if source == target || text(body, "title").is_empty() {
            return Err((INVALID, "the same branch twice or an empty title"));
        }
        let pair = |m: &&Value| {
            m["repository"] == repository.as_str()
                && m["source_branch"] == source.as_str()
                && m["target_branch"] == target.as_str()
        };
        if self.merge_requests.iter().filter(pair).any(|m| m["state"] == "open") {
            return Err((StatusCode::CONFLICT, OPEN_EXISTS));
        }
        let caller = self.caller_id.clone();
        let reviewers = self.named(&texts(body, "reviewers"), &caller, &[])?;
        let mut merge_request = self.add(&repository, &source, &target, &text(body, "title"), &caller, "open");
        merge_request["description"] = body["description"].clone();
        merge_request["draft"] = body["draft"].clone();
        merge_request["labels"] = body["labels"].clone();
        *self.merge_requests.last_mut().unwrap() = merge_request.clone();
        self.reviewers.insert(text(&merge_request, "id"), reviewers);
        Ok((StatusCode::CREATED, Json(merge_request)).into_response())
    }

    pub(super) fn comment(&mut self, id: &str, body: &Value) -> Answer {
        if text(body, "body").is_empty() {
            return Err((INVALID, "body must not be empty"));
        }
        let (file, side, revision) = (text(body, "file"), text(body, "side"), text(body, "revision"));
        if file.len() > MAX_FILE_BYTES {
            return Err(FILE_OVER_CAP);
        }
        let line = body["line"].as_i64().unwrap_or(0);
        if line < 0 {
            return Err((INVALID, "line must not be negative"));
        }
        if line > 0 && file.is_empty() {
            return Err((INVALID, "a line needs a file"));
        }
        if line > 0 && side != "old" && side != "new" {
            return Err((INVALID, r#"a line needs side "old" or "new""#));
        }
        if line == 0 && !side.is_empty() {
            return Err((INVALID, "a side needs a line"));
        }
        if !revision.is_empty() && !is_revision(&revision) {
            return Err((INVALID, "revision must be 64 lowercase hex characters"));
        }
        let root = text(body, "thread_root");
        if !root.is_empty() && !is_uuid_text(&root) {
            return Err(NO_THREAD);
        }
        let root = root.to_ascii_lowercase();
        // A thread that is there is answered in every state; a new one only while open.
        if root.is_empty() {
            self.open(id)?;
        } else {
            self.find(id)?;
            self.thread_root(id, &root)?;
        }
        let comment = self.push_comment(id, body, &root);
        Ok((StatusCode::CREATED, Json(comment)).into_response())
    }

    pub(super) fn push_comment(&mut self, id: &str, body: &Value, root: &str) -> Value {
        let comment = json!({
            "id": self.next_uuid(),
            "author_id": self.caller_id,
            "author_handle": self.handle_of(&self.caller_id),
            "body": body["body"],
            "file": text(body, "file"),
            "line": body["line"].as_i64().unwrap_or(0),
            "side": text(body, "side"),
            "revision": text(body, "revision"),
            "thread_root": root,
            "model": text(body, "model"),
            "agent_type": text(body, "agent_type"),
            "resolved": 0,
            "resolved_by_handle": "",
            "created_at": NOW,
        });
        let comments = self.comments.entry(id.to_string()).or_default();
        comments.push(comment.clone());
        let count = comments.len();
        if let Ok(merge_request) = self.find(id) {
            merge_request["comment_count"] = json!(count);
        }
        comment
    }

    pub(super) fn resolve(&mut self, id: &str, body: &Value) -> Answer {
        let comment_id = text(body, "comment_id");
        if !is_uuid_text(&comment_id) {
            return Err(NO_THREAD);
        }
        let comment_id = comment_id.to_ascii_lowercase();
        self.find(id)?;
        let caller = self.caller_id.clone();
        let handle = self.handle_of(&caller);
        let root = self.thread_root(id, &comment_id)?;
        let changed = root["resolved"] != 1;
        let file = text(root, "file");
        if changed {
            root["resolved"] = json!(1);
            root["resolved_by_handle"] = json!(handle);
        }
        if changed {
            let detail = if file.is_empty() {
                comment_id.as_str()
            } else {
                file.as_str()
            };
            self.push_timeline(id, "resolved", &caller, &handle, detail);
        }
        Ok(StatusCode::NO_CONTENT.into_response())
    }

    pub(super) fn review(&mut self, id: &str, body: &Value) -> Answer {
        let state = match body["verdict"].as_str() {
            Some("approve") => Some("approved"),
            Some("request_changes") => Some("changes_requested"),
            Some("comment") if !self.without_drafts => None,
            _ => return Err((INVALID, "verdict must be approve, request_changes or comment")),
        };
        if state.is_none() && text(body, "body").is_empty() && texts(body, "draft_ids").is_empty() {
            return Err((INVALID, "a review without a verdict needs a body or a draft"));
        }
        let caller = self.caller_id.clone();
        if state.is_some() && self.find(id)?["author_id"] == caller.as_str() {
            return Err((INVALID, "the author cannot review their own merge request"));
        }
        let drafts = self.named_drafts(id, body)?;
        self.open(id)?;
        let source_head = self.find(id)?["source_head"].clone();
        let asked = text(body, "head");
        if !asked.is_empty() && source_head != asked.as_str() {
            return Err((StatusCode::CONFLICT, "the merge request moved on; review the new head"));
        }
        let verdict = text(body, "verdict");
        let handle = self.handle_of(&caller);
        let Some(state) = state else {
            self.say(id, body);
            self.send_drafts(id, &drafts);
            let held = self.reviewers.get(id).into_iter().flatten();
            let reviewer = held.clone().find(|r| r["user_id"] == caller.as_str()).cloned();
            let empty = json!({ "user_id": caller, "handle": handle, "state": "", "rounds": 0 });
            return Ok(Json(reviewer.unwrap_or(empty)).into_response());
        };
        let reviewer = json!({
            "user_id": caller, "handle": handle, "state": state,
            "reviewed_head": source_head, "reviewed_at": "", "rounds": 1, "current": true,
            "verdict_comment": text(body, "body"),
            "model": text(body, "model"),
            "agent_type": text(body, "agent_type"),
        });
        let reviewers = self.reviewers.entry(id.to_string()).or_default();
        match reviewers.iter_mut().find(|r| r["user_id"] == caller.as_str()) {
            Some(held) => *held = reviewer.clone(),
            None => reviewers.push(reviewer.clone()),
        }
        self.push_timeline(id, "reviewed", &caller, &handle, &verdict);
        if let Some(event) = self.timeline_events.get_mut(id).and_then(|events| events.last_mut()) {
            event["model"] = json!(text(body, "model"));
            event["agent_type"] = json!(text(body, "agent_type"));
        }
        self.say(id, body);
        self.send_drafts(id, &drafts);
        Ok(Json(reviewer).into_response())
    }

    /// Stores a review's non-empty body as a comment.
    fn say(&mut self, id: &str, body: &Value) {
        if !text(body, "body").is_empty() {
            let by =
                json!({ "body": body["body"], "model": text(body, "model"), "agent_type": text(body, "agent_type") });
            self.push_comment(id, &by, "");
        }
    }

    /// reviewapi's order: the file, the revision, the flag, then the merge request (NotFound, else not open), then
    /// the cap on a new mark.
    pub(super) fn viewed(&mut self, id: &str, body: &Value) -> Answer {
        let (file, revision) = (text(body, "file"), text(body, "revision"));
        if file.is_empty() {
            return Err((INVALID, "file must not be empty"));
        }
        if file.len() > MAX_FILE_BYTES {
            return Err(FILE_OVER_CAP);
        }
        if !is_revision(&revision) {
            return Err((INVALID, "revision must be 64 lowercase hex characters"));
        }
        let viewed = match body["viewed"].as_i64() {
            Some(flag @ (0 | 1)) => flag == 1,
            _ => return Err((INVALID, "viewed must be 0 or 1")),
        };
        self.open(id)?;
        let key = (id.to_string(), file);
        if viewed
            && !self.viewed.contains_key(&key)
            && self.viewed.keys().filter(|(mr, _)| mr == id).count() >= MAX_VIEWED_FILES
        {
            return Err((
                StatusCode::CONFLICT,
                "too many files marked viewed on this merge request",
            ));
        }
        let (id, file) = key;
        if viewed {
            self.viewed.insert((id.to_string(), file), revision);
        } else {
            self.viewed.remove(&(id.to_string(), file));
        }
        Ok(StatusCode::NO_CONTENT.into_response())
    }

    pub(super) fn viewed_files(&mut self, id: &str, body: &Value) -> Answer {
        if !is_uuid_text(id) {
            return Err((StatusCode::NOT_FOUND, ""));
        }
        // reviewapi checks the cursor and the limit before it reads the merge request.
        page(Vec::new(), body)?;
        self.find(id)?;
        let rows = self
            .viewed
            .iter()
            .filter(|((mr, _), _)| mr == id)
            .map(|((_, file), revision)| json!({ "file": file, "revision": revision }))
            .collect();
        let (items, next_cursor) = page(rows, body)?;
        Ok(Json(json!({ "items": items, "next_cursor": next_cursor })).into_response())
    }

    pub(super) fn timeline(&mut self, id: &str, body: &Value) -> Answer {
        if !is_uuid_text(id) {
            return Err((StatusCode::NOT_FOUND, ""));
        }
        let id = id.to_ascii_lowercase();
        if body["limit"].as_i64().is_some_and(|limit| limit < 0) {
            return Err((INVALID, "limit must not be negative"));
        }
        page(Vec::new(), body)?;
        self.find(&id)?;
        let rows = self.timeline_events.get(&id).cloned().unwrap_or_default();
        let (items, next_cursor) = page(rows, body)?;
        Ok(Json(json!({ "items": items, "next_cursor": next_cursor })).into_response())
    }

    pub(super) fn delete_source(&mut self, id: &str) -> Value {
        let mut answer = json!({
            "merge_request_id": id, "result": "not_found", "branch_name": "", "head": "", "in_use_by": 0,
        });
        if let Some(set) = self.deletions.get(id) {
            for (key, value) in set.as_object().into_iter().flatten() {
                answer[key.as_str()] = value.clone();
            }
            return answer;
        }
        let caller = self.caller_id.clone();
        let handle = self.handle_of(&caller);
        let Ok(merge_request) = self.find(id) else {
            return answer;
        };
        if merge_request["state"] != "merged" {
            answer["result"] = json!("not_merged");
            return answer;
        }
        merge_request["source_deleted_at"] = json!(NOW);
        let head = text(merge_request, "source_head");
        answer["result"] = json!("deleted");
        answer["head"] = json!(head);
        self.push_timeline(id, "branch_deleted", &caller, &handle, &head);
        answer
    }

    pub(super) fn merged_by_source(&self, repository: &str, branches: &[String]) -> Vec<Value> {
        let number = |m: &Value| m["number"].as_i64().unwrap_or(0);
        let here = || {
            self.merge_requests
                .iter()
                .filter(move |m| m["repository"] == repository)
        };
        branches
            .iter()
            .filter_map(|branch| {
                let merged = here()
                    .filter(|m| m["state"] == "merged" && m["source_branch"] == *branch)
                    .max_by_key(|m| number(m))?;
                let in_use_by = here()
                    .find(|m| m["state"] == "open" && (m["source_branch"] == *branch || m["target_branch"] == *branch))
                    .map_or(0, number);
                Some(json!({
                    "branch": branch,
                    "merge_request_id": merged["id"],
                    "number": merged["number"],
                    "source_head": merged["source_head"],
                    "merged_at": merged["merged_at"],
                    "in_use_by": in_use_by,
                }))
            })
            .collect()
    }

    pub(super) fn by_merge_revisions(&self, repository: &str, body: &Value) -> Answer {
        if !is_lore_id(repository) {
            return Err((INVALID, "repository must be 32 lowercase hex characters"));
        }
        let revisions = texts(body, "revisions");
        if revisions.len() > 50 {
            return Err((INVALID, "at most 50 revisions"));
        }
        if revisions.iter().any(|r| !is_revision(r)) {
            return Err((INVALID, "revision must be 64 lowercase hex characters"));
        }
        if self.unreadable.iter().any(|r| r == repository) {
            return Err((StatusCode::NOT_FOUND, ""));
        }
        let mut matches: Vec<&Value> = self
            .merge_requests
            .iter()
            .filter(|m| {
                m["repository"] == repository
                    && m["merge_revision"]
                        .as_str()
                        .is_some_and(|rev| !rev.is_empty() && revisions.iter().any(|wanted| wanted == rev))
            })
            .collect();
        matches.sort_by_key(|m| m["number"].as_i64().unwrap_or(0));
        let refs: Vec<Value> = matches
            .into_iter()
            .map(|m| {
                json!({
                    "revision": m["merge_revision"],
                    "merge_request_id": m["id"],
                    "number": m["number"],
                    "target_branch": m["target_branch"],
                })
            })
            .collect();
        Ok(Json(json!(refs)).into_response())
    }

    /// `review.mergeNow`: `merge_answer`, else the open merge request is merged by the kind asked for.
    fn merge(&mut self, id: &str, body: &Value) -> Answer {
        if self.without_squash && body["kind"] == "squash" {
            return Err((INVALID, "a squash merge is not offered yet"));
        }
        if let Some(scripted) = self.merge_answer.clone() {
            return scripted.map(|answer| Json(answer).into_response());
        }
        let merge_request = self.open(id)?;
        merge_request["state"] = json!("merged");
        self.merged_kinds.insert(id.to_string(), text(body, "kind"));
        Ok(Json(json!({ "state": "merged" })).into_response())
    }

    /// One of the ops on merge request `id`, by the last segment of its path.
    pub(super) fn on(&mut self, id: &str, op: &str, body: &Value) -> Answer {
        if !is_uuid_text(id) {
            return Err((StatusCode::NOT_FOUND, ""));
        }
        let id = &id.to_ascii_lowercase();
        if let Some(refusal) = self.write_refusal.filter(|_| op != "get") {
            return Err(refusal);
        }
        match op {
            "get" => self.get(id, body),
            "merge" if !self.without_merge => self.merge(id, body),
            "update" if self.update_answer.is_some() => match self.update_answer.clone() {
                Some(Ok(answer)) => Ok(Json(answer).into_response()),
                Some(Err(refusal)) => Err(refusal),
                None => Err((StatusCode::NOT_FOUND, "")),
            },
            "comments" => self.comment(id, body),
            "resolve" => self.resolve(id, body),
            "review" => self.review(id, body),
            "drafts" => self.save_draft(id, body),
            "viewed" => self.viewed(id, body),
            "reviewers" => {
                let handles = texts(body, "reviewers");
                if handles.len() > 16 {
                    return Err((INVALID, "at most 16 reviewers"));
                }
                let author = text(self.find(id)?, "author_id");
                if author != self.caller_id {
                    return Err(NOT_AUTHOR);
                }
                let before = self.reviewers.get(id).cloned().unwrap_or_default();
                let reviewers = self.named(&handles, &author, &before)?;
                self.open(id)?;
                let mut detail_parts: Vec<String> = reviewers
                    .iter()
                    .filter(|r| !before.iter().any(|b| b["user_id"] == r["user_id"]))
                    .map(|r| format!("+{}", text(r, "handle")))
                    .collect();
                for r in &before {
                    if !reviewers.iter().any(|n| n["user_id"] == r["user_id"]) {
                        let label = {
                            let h = text(r, "handle");
                            if h.is_empty() {
                                text(r, "user_id")
                            } else {
                                h
                            }
                        };
                        detail_parts.push(format!("-{label}"));
                    }
                }
                self.reviewers.insert(id.to_string(), reviewers.clone());
                if !detail_parts.is_empty() {
                    let caller = self.caller_id.clone();
                    let handle = self.handle_of(&caller);
                    self.push_timeline(id, "reviewers", &caller, &handle, &detail_parts.join(","));
                }
                Ok(Json(reviewers).into_response())
            }
            "ask-owners" => match &self.owners_asked {
                Some(Ok(answer)) => Ok(Json(answer.clone()).into_response()),
                Some(Err(refusal)) => Err(*refusal),
                None => Err((StatusCode::NOT_FOUND, "")),
            },
            "ready" => {
                let caller = self.caller_id.clone();
                let handle = self.handle_of(&caller);
                let merge_request = self.authored(id)?;
                if merge_request["draft"] != 1 {
                    return Err((INVALID, "merge request is not a draft"));
                }
                merge_request["draft"] = json!(0);
                merge_request["updated_at"] = json!(NOW);
                let answer = merge_request.clone();
                self.push_timeline(id, "ready", &caller, &handle, "");
                Ok(Json(answer).into_response())
            }
            "edit" => {
                if text(body, "title").is_empty() || text(body, "title").len() > 200 {
                    return Err((INVALID, "title must be 1 to 200 bytes"));
                }
                let caller = self.caller_id.clone();
                let handle = self.handle_of(&caller);
                let merge_request = self.authored(id)?;
                merge_request["title"] = body["title"].clone();
                merge_request["description"] = body["description"].clone();
                merge_request["updated_at"] = json!(NOW);
                let answer = merge_request.clone();
                self.push_timeline(id, "edited", &caller, &handle, "");
                Ok(Json(answer).into_response())
            }
            "close" => {
                let caller = self.caller_id.clone();
                let handle = self.handle_of(&caller);
                let merge_request = self.open(id)?;
                merge_request["state"] = json!("closed");
                merge_request["closed_by_handle"] = json!(handle);
                merge_request["closed_at"] = json!(NOW);
                merge_request["updated_at"] = json!(NOW);
                let answer = merge_request.clone();
                self.push_timeline(id, "closed", &caller, &handle, "");
                Ok(Json(answer).into_response())
            }
            "reopen" => {
                let merge_request = self.find(id)?.clone();
                if merge_request["state"] == "merged" {
                    return Err((StatusCode::CONFLICT, "a merged merge request cannot be reopened"));
                }
                if merge_request["state"] != "closed" {
                    return Err((StatusCode::CONFLICT, "merge request is not closed"));
                }
                let pair = ["repository", "source_branch", "target_branch"];
                if self
                    .merge_requests
                    .iter()
                    .any(|m| m["state"] == "open" && pair.iter().all(|k| m[k] == merge_request[k]))
                {
                    return Err((StatusCode::CONFLICT, OPEN_EXISTS));
                }
                let caller = self.caller_id.clone();
                let handle = self.handle_of(&caller);
                let merge_request = self.find(id)?;
                merge_request["state"] = json!("open");
                merge_request["closed_by_handle"] = json!("");
                merge_request["closed_at"] = json!("");
                merge_request["updated_at"] = json!(NOW);
                let answer = merge_request.clone();
                self.push_timeline(id, "reopened", &caller, &handle, "");
                Ok(Json(answer).into_response())
            }
            _ => Err((StatusCode::NOT_FOUND, "")),
        }
    }
}
