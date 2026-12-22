//! The review user ops on the fake gateway, served from in-memory merge requests (`Reviews`): `POST
//! /review/merge-requests/list` (`review.list`), `POST /review/merge-requests/open-counts` (`review.openCounts`, the
//! caller reading the repositories of `lorehub.list`), `POST /review/merge-requests` (`review.create`) and `POST
//! /review/merge-requests/{id}/...` for the eleven ops on one merge request, and `POST /review/activity` (`review.activity`).
//! `review.list` asked `with_review_state` answers each item's review state as `get` computes it. Every caller is `Reviews::caller_id`, named by its handle in `users`.
//! It keeps the rules a page shows (author only, open only, one open merge request per branch pair, a reply's root)
//! in reviewapi's order and with its reason texts, a merge request of an `unreadable` repository not found, and the
//! cap on a comment's or a viewed mark's file path, but not reviewapi's other bounds; cursors are plain offsets, any other cursor text Invalid with reviewapi's malformed-cursor reason.

use std::collections::BTreeMap;

use axum::extract::{Path, State as Extract};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

use super::{record, FakeGateway, Head};
use crate::views::UNKNOWN_USER;

#[cfg(test)]
#[path = "review_gate_tests.rs"]
mod gate_tests;
#[path = "review_revisions.rs"]
mod revisions;

/// Every timestamp the fake writes.
pub(crate) const NOW: &str = "2026-12-10T12:00:00Z";

/// The fake's merge requests, oldest first, each a `reviewapi::MergeRequest` object.
pub(crate) struct Reviews {
    /// The user id of every caller.
    pub(crate) caller_id: String,
    /// Every user the fake knows: (user id, handle).
    pub(crate) users: Vec<(String, String)>,
    pub(crate) merge_requests: Vec<Value>,
    /// Each merge request's `reviewapi::Reviewer` objects, by merge request id.
    pub(crate) reviewers: BTreeMap<String, Vec<Value>>,
    /// Each merge request's `reviewapi::ReviewComment` objects, oldest first, by merge request id.
    pub(crate) comments: BTreeMap<String, Vec<Value>>,
    /// Each revision's `reviewapi::RevisionComment` objects, oldest first, by `(repository, revision)`.
    pub(crate) revision_comments: BTreeMap<(String, String), Vec<Value>>,
    /// Each merge request's `reviewapi::TimelineEvent` objects, oldest first, by merge request id.
    pub(crate) timeline_events: BTreeMap<String, Vec<Value>>,
    /// The caller's viewed marks: (merge request id, file) to revision.
    pub(crate) viewed: BTreeMap<(String, String), String>,
    /// Repositories of `lorehub.list` the caller cannot read: `review.openCounts` leaves them out.
    pub(crate) unreadable: Vec<String>,
    /// The events `review.activity` pages (`reviewapi::ReviewActivityEvent` objects), newest first.
    pub(crate) activity: Vec<Value>,
    /// The answer every op on one merge request but `get` gives, when set.
    pub(crate) write_refusal: Option<(StatusCode, &'static str)>,
    /// The stored merge rules (`reviewapi::RepositoryRules`), `None` for the defaults at revision 0.
    pub(crate) rules: Option<Value>,
    /// The answer `review.setRules` gives instead of writing, when set.
    pub(crate) rules_refusal: Option<(StatusCode, &'static str)>,
    /// Each revision's `reviewapi::RevisionStatus` objects, by `(repository, revision)`.
    pub(crate) statuses: BTreeMap<(String, String), Vec<Value>>,
    /// The required contexts and their revision.
    pub(crate) required_checks: (Vec<String>, i64),
    /// The answer `review.setRequiredChecks` gives instead of writing, when set.
    pub(crate) checks_refusal: Option<(StatusCode, &'static str)>,
    /// The source head each merge request's author overrode the review at, by merge request id.
    pub(crate) overrides: BTreeMap<String, Value>,
    /// Answer as a gateway without checks: no new field and no status op.
    pub(crate) without_checks: bool,
    /// What `review.deleteSourceBranches` answers for a merge request (`reviewapi::SourceBranchDeletion` without its
    /// id), by merge request id; without one a merged request's branch is deleted.
    pub(crate) deletions: BTreeMap<String, Value>,
    /// The answer `review.deleteSourceBranches` gives instead of deleting, when set.
    pub(crate) delete_refusal: Option<(StatusCode, &'static str)>,
    /// The branch cleanup rule: enabled and revision.
    pub(crate) cleanup: (bool, i64),
    /// The answer `review.setBranchCleanup` gives instead of writing, when set.
    pub(crate) cleanup_refusal: Option<(StatusCode, &'static str)>,
    /// Answer as a gateway without source branch cleanup: no rule and none of its ops.
    pub(crate) without_cleanup: bool,
    next_id: u64,
    /// The last number `add` gave: one counter for every repository, as review's sequence.
    last_number: i64,
}

impl Default for Reviews {
    fn default() -> Reviews {
        Reviews {
            caller_id: "user-ann".to_string(),
            users: vec![
                ("user-ann".to_string(), "Ann#1234".to_string()),
                ("user-bob".to_string(), "Bob#5678".to_string()),
            ],
            merge_requests: Vec::new(),
            reviewers: BTreeMap::new(),
            comments: BTreeMap::new(),
            revision_comments: BTreeMap::new(),
            timeline_events: BTreeMap::new(),
            viewed: BTreeMap::new(),
            unreadable: Vec::new(),
            activity: Vec::new(),
            write_refusal: None,
            rules: None,
            rules_refusal: None,
            statuses: BTreeMap::new(),
            required_checks: (Vec::new(), 0),
            checks_refusal: None,
            overrides: BTreeMap::new(),
            without_checks: false,
            deletions: BTreeMap::new(),
            delete_refusal: None,
            cleanup: (false, 0),
            cleanup_refusal: None,
            without_cleanup: false,
            next_id: 0,
            last_number: 0,
        }
    }
}

pub(super) type Answer = Result<Response, (StatusCode, &'static str)>;

pub(super) const INVALID: StatusCode = StatusCode::BAD_REQUEST;
const NOT_OPEN: (StatusCode, &str) = (StatusCode::CONFLICT, "merge request is not open");
const NOT_AUTHOR: (StatusCode, &str) = (StatusCode::FORBIDDEN, "only the author may change this merge request");
const NO_THREAD: (StatusCode, &str) = (INVALID, "no comment with that id in this merge request");
const SOURCE_NOT_ID: (StatusCode, &str) = (INVALID, "source_branch must be 32 lowercase hex characters");
const TARGET_NOT_ID: (StatusCode, &str) = (INVALID, "target_branch must be 32 lowercase hex characters");
const OPEN_EXISTS: &str = "an open merge request already exists for this source and target";
/// `reviewapi::MAX_VIEWED_FILES`: the most files one caller marks viewed on one merge request.
const MAX_VIEWED_FILES: usize = 1_000;
/// reviewapi's refusal of a file path over `reviewapi::MAX_FILE_BYTES` (1024).
pub(super) const FILE_OVER_CAP: (StatusCode, &str) = (INVALID, "file exceeds 1024 bytes");
/// `reviewapi::MAX_FILE_BYTES`.
pub(super) const MAX_FILE_BYTES: usize = 1_024;
/// reviewapi's reason for a cursor it cannot decode.
const MALFORMED_CURSOR: (StatusCode, &str) = (INVALID, "cursor is malformed");

pub(super) fn text(body: &Value, key: &str) -> String {
    body[key].as_str().unwrap_or_default().to_string()
}

fn texts(body: &Value, key: &str) -> Vec<String> {
    body[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

/// The page of `rows` after the offset `cursor` names, `limit` 0 taking 50 and clamped to 100; a cursor that is
/// not an offset is refused.
pub(super) fn page(rows: Vec<Value>, body: &Value) -> Result<(Vec<Value>, String), (StatusCode, &'static str)> {
    let cursor = text(body, "cursor");
    let start: usize = match cursor.as_str() {
        "" => 0,
        cursor => cursor.parse().map_err(|_| MALFORMED_CURSOR)?,
    };
    let limit = match body["limit"].as_u64().unwrap_or(0) {
        0 => 50,
        limit => limit.min(100) as usize,
    };
    let end = (start + limit).min(rows.len());
    let next = if end < rows.len() {
        end.to_string()
    } else {
        String::new()
    };
    Ok((rows[start.min(end)..end].to_vec(), next))
}

/// reviewapi's revision check: 64 lowercase hex characters.
pub(super) fn is_revision(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// reviewapi's repository and branch id check: 32 lowercase hex characters.
pub(crate) fn is_lore_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// reviewapi's id check: any id that is not uuid text names no merge request, before any other rule.
pub(super) fn is_uuid_text(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

impl Reviews {
    /// Adds a merge request as `review.create` would, by `author_id` and in `state`, and answers it; `source` and
    /// `target` are branch ids, as review keeps them.
    pub(crate) fn add(
        &mut self,
        repository: &str,
        source: &str,
        target: &str,
        title: &str,
        author_id: &str,
        state: &str,
    ) -> Value {
        assert!(
            is_lore_id(source) && is_lore_id(target),
            "branch ids, not names: {source:?} {target:?}"
        );
        let id = self.next_uuid();
        self.last_number += 1;
        let number = self.last_number;
        let handle = self.handle_of(author_id);
        let merge_request = json!({
            "id": id,
            "number": number,
            "repository": repository,
            "source_branch": source,
            "target_branch": target,
            "source_head": "a".repeat(64),
            "base_head": "b".repeat(64),
            "title": title,
            "description": "",
            "author_id": author_id,
            "author_handle": handle,
            "state": state,
            "draft": 0,
            "labels": [],
            "created_at": NOW,
            "updated_at": NOW,
            "merged_at": if state == "merged" { NOW } else { "" },
            "closed_by_handle": if state == "closed" { handle.as_str() } else { "" },
            "closed_at": if state == "closed" { NOW } else { "" },
            "merged_by_handle": "",
            "merge_revision": "",
            "comment_count": 0,
        });
        self.merge_requests.push(merge_request.clone());
        self.push_timeline(&id, "opened", author_id, &handle, "");
        merge_request
    }

    pub(crate) fn push_timeline(&mut self, id: &str, kind: &str, actor_id: &str, actor_handle: &str, detail: &str) {
        let event = json!({
            "id": self.next_uuid(),
            "kind": kind,
            "actor_id": actor_id,
            "actor_handle": actor_handle,
            "detail": detail,
            "created_at": NOW,
        });
        self.timeline_events.entry(id.to_string()).or_default().push(event);
    }

    /// The next id, uuid text as reviewapi issues.
    pub(super) fn next_uuid(&mut self) -> String {
        self.next_id += 1;
        format!("00000000-0000-4000-8000-{:012x}", self.next_id)
    }

    pub(super) fn handle_of(&self, user_id: &str) -> String {
        self.users
            .iter()
            .find(|(id, _)| id == user_id)
            .map(|(_, handle)| handle.clone())
            .unwrap_or_default()
    }

    fn find(&mut self, id: &str) -> Result<&mut Value, (StatusCode, &'static str)> {
        let unreadable = &self.unreadable;
        self.merge_requests
            .iter_mut()
            .find(|m| m["id"] == id && !unreadable.iter().any(|r| m["repository"] == r.as_str()))
            .ok_or((StatusCode::NOT_FOUND, ""))
    }

    /// The top-level comment `root` of merge request `id`, as reviewapi checks a thread root.
    fn thread_root(&mut self, id: &str, root: &str) -> Result<&mut Value, (StatusCode, &'static str)> {
        let comments = self.comments.entry(id.to_string()).or_default();
        let comment = comments.iter_mut().find(|c| c["id"] == root).ok_or(NO_THREAD)?;
        if comment["thread_root"] != "" {
            return Err((INVALID, "a reply does not start a thread"));
        }
        Ok(comment)
    }

    fn open(&mut self, id: &str) -> Result<&mut Value, (StatusCode, &'static str)> {
        let merge_request = self.find(id)?;
        if merge_request["state"] != "open" {
            return Err(NOT_OPEN);
        }
        Ok(merge_request)
    }

    fn authored(&mut self, id: &str) -> Result<&mut Value, (StatusCode, &'static str)> {
        let caller = self.caller_id.clone();
        let merge_request = self.find(id)?;
        if merge_request["author_id"] != caller.as_str() {
            return Err(NOT_AUTHOR);
        }
        if merge_request["state"] != "open" {
            return Err(NOT_OPEN);
        }
        Ok(merge_request)
    }

    /// The reviewers `handles` name, each keeping its state in `before`.
    fn named(
        &self,
        handles: &[String],
        author_id: &str,
        before: &[Value],
    ) -> Result<Vec<Value>, (StatusCode, &'static str)> {
        let mut reviewers: Vec<Value> = Vec::new();
        for handle in handles {
            let Some((user_id, handle)) = self.users.iter().find(|(_, h)| h == handle) else {
                return Err((INVALID, "no user with that reviewer handle"));
            };
            if user_id == author_id {
                return Err((INVALID, "the author cannot be a reviewer"));
            }
            if reviewers.iter().any(|r| r["user_id"] == user_id.as_str()) {
                return Err((INVALID, "a reviewer is named twice"));
            }
            let prev = before.iter().find(|r| r["user_id"] == user_id.as_str());
            let state = prev.map_or("requested".into(), |r| r["state"].clone());
            let verdict_comment = prev
                .and_then(|r| r.get("verdict_comment"))
                .cloned()
                .unwrap_or_else(|| json!(""));
            let kept = |key: &str| prev.and_then(|r| r.get(key)).cloned().unwrap_or_else(|| json!(""));
            reviewers.push(json!({
                "user_id": user_id, "handle": handle, "state": state, "verdict_comment": verdict_comment,
                "model": kept("model"), "agent_type": kept("agent_type"),
            }));
        }
        Ok(reviewers)
    }

    fn list(&self, body: &Value) -> Answer {
        let (repository, state) = (text(body, "repository"), text(body, "state"));
        let (author, reviewer) = (text(body, "author_id"), text(body, "reviewer_id"));
        let kept: Vec<Value> = self
            .merge_requests
            .iter()
            .rev()
            .filter(|m| repository.is_empty() || m["repository"] == repository.as_str())
            .filter(|m| author.is_empty() || m["author_id"] == author.as_str())
            .filter(|m| {
                reviewer.is_empty()
                    || self
                        .reviewers
                        .get(text(m, "id").as_str())
                        .is_some_and(|r| r.iter().any(|r| r["user_id"] == reviewer.as_str()))
            })
            .cloned()
            .collect();
        // reviewapi's states: `open` keeps the open merge requests that are not drafts, `draft` the open drafts.
        let in_state = |m: &Value, s: &str| match s {
            "open" => m["state"] == "open" && m["draft"] != 1,
            "draft" => m["state"] == "open" && m["draft"] == 1,
            _ => m["state"] == s,
        };
        let count = |s: &str| kept.iter().filter(|m| in_state(m, s)).count();
        let counts = json!({ "open": count("open"), "draft": count("draft"), "merged": count("merged"), "closed": count("closed") });
        let kept = kept
            .into_iter()
            .filter(|m| state.is_empty() || in_state(m, &state))
            .collect();
        let (items, next_cursor) = page(kept, body)?;
        let review_states: Vec<Value> = if body["with_review_state"] == true {
            items.iter().map(|m| self.review_state(m)).collect()
        } else {
            Vec::new()
        };
        let page =
            json!({ "items": items, "next_cursor": next_cursor, "counts": counts, "review_states": review_states });
        Ok(Json(page).into_response())
    }

    /// The `reviewapi::ListReviewState` of `merge_request`: the reviewers, approvals and merge readiness `get` answers.
    fn review_state(&self, merge_request: &Value) -> Value {
        let id = text(merge_request, "id");
        let reviewers = self.reviewers.get(&id).cloned().unwrap_or_default();
        let approvals = reviewers
            .iter()
            .filter(|r| r["state"] == "approved" && r["current"] == true)
            .count();
        let merge_allowed = self.blockers(merge_request, &reviewers, approvals).is_empty();
        json!({ "merge_request_id": id, "reviewers": reviewers, "approvals": approvals, "merge_allowed": merge_allowed })
    }

    /// The open merge requests of each repository of `body`'s `repositories` in `readable`, sorted, each once.
    fn open_counts(&self, body: &Value, readable: &[String]) -> Answer {
        let mut asked = texts(body, "repositories");
        asked.retain(|id| readable.contains(id) && !self.unreadable.contains(id));
        asked.sort();
        asked.dedup();
        let open = |id: &str| {
            self.merge_requests
                .iter()
                .filter(|m| m["repository"] == id && m["state"] == "open")
                .count()
        };
        let counts: Vec<Value> = asked
            .iter()
            .map(|id| json!({ "repository": id, "open": open(id) }))
            .collect();
        Ok(Json(json!(counts)).into_response())
    }

    fn get(&mut self, id: &str, body: &Value) -> Answer {
        let merge_request = self.find(id)?.clone();
        let reviewers = self.reviewers.get(id).cloned().unwrap_or_default();
        let approvals = reviewers
            .iter()
            .filter(|r| r["state"] == "approved" && r["current"] == true)
            .count();
        let mut blockers = self.blockers(&merge_request, &reviewers, approvals);
        let override_head = self.overrides.get(id).cloned();
        if override_head.is_some() {
            blockers.clear();
        }
        let review_blocked = merge_request["state"] == "open" && blockers.iter().any(|b| !b.ends_with("draft"));
        let statuses = self.statuses_of(
            &text(&merge_request, "repository"),
            &text(&merge_request, "source_head"),
        );
        if !self.without_checks && merge_request["state"] == "open" {
            for context in &self.required_checks.0 {
                let passed = statuses
                    .iter()
                    .any(|s| s["context"] == context.as_str() && s["state"] == "success");
                if !passed {
                    blockers.push(format!("required check {context} has not passed"));
                }
            }
        }
        let (comments, next_cursor) = page(self.comments.get(id).cloned().unwrap_or_default(), body)?;
        let mut view = json!({
            "merge_request": merge_request,
            "reviewers": reviewers,
            "approvals": approvals,
            "merge_allowed": blockers.is_empty(),
            "merge_blockers": blockers,
            "comments": comments,
            "next_cursor": next_cursor,
        });
        if let Some(head) = override_head {
            view["override_head"] = head;
            view["override_reason"] = json!("verified by hand");
        }
        if !self.without_checks {
            view["review_blocked"] = json!(review_blocked);
            view["required_checks"] = json!(self.required_checks.0);
            view["statuses"] = json!(statuses);
        }
        Ok(Json(view).into_response())
    }

    fn statuses_of(&self, repository: &str, revision: &str) -> Vec<Value> {
        let key = (repository.to_string(), revision.to_string());
        self.statuses.get(&key).cloned().unwrap_or_default()
    }

    /// Why the author may not merge yet, in the words of review's `merge_blockers` under its default rules (review
    /// required, one approval, the stored `rules`, or the defaults): the open state and the draft
    /// first, then the current change requests at any round, then the approvals unless a reviewer's rounds reached the limit.
    fn blockers(&self, merge_request: &Value, reviewers: &[Value], approvals: usize) -> Vec<String> {
        if merge_request["state"] != "open" {
            return vec![format!(
                "the merge request is {}",
                merge_request["state"].as_str().unwrap_or_default()
            )];
        }
        let mut blockers = Vec::new();
        if merge_request["draft"] == 1 {
            blockers.push("the merge request is a draft".to_string());
        }
        let rules = self.rules.clone().unwrap_or_else(default_rules);
        let round_limit = rules["round_limit"].as_i64().unwrap_or(2);
        let required = rules["approvals_required"].as_i64().unwrap_or(1);
        if rules["review_required"] == false {
            return blockers;
        }
        for r in reviewers
            .iter()
            .filter(|r| r["state"] == "changes_requested" && r["current"] == true)
        {
            let who = r["handle"]
                .as_str()
                .filter(|h| !h.is_empty())
                .or(r["user_id"].as_str())
                .unwrap_or_default();
            blockers.push(format!("{who} requested changes at the current head"));
        }
        let at_round_limit = reviewers
            .iter()
            .any(|r| r["rounds"].as_i64().unwrap_or(0) >= round_limit);
        if !at_round_limit && (approvals as i64) < required {
            blockers.push(format!(
                "{approvals} of {required} required approvals at the current head"
            ));
        }
        blockers
    }

    fn create(&mut self, body: &Value) -> Answer {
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

    fn comment(&mut self, id: &str, body: &Value) -> Answer {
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

    fn push_comment(&mut self, id: &str, body: &Value, root: &str) -> Value {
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

    fn resolve(&mut self, id: &str, body: &Value) -> Answer {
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

    fn review(&mut self, id: &str, body: &Value) -> Answer {
        let state = match body["verdict"].as_str() {
            Some("approve") => "approved",
            Some("request_changes") => "changes_requested",
            _ => return Err((INVALID, "verdict must be approve or request_changes")),
        };
        let caller = self.caller_id.clone();
        if self.find(id)?["author_id"] == caller.as_str() {
            return Err((INVALID, "the author cannot review their own merge request"));
        }
        self.open(id)?;
        let source_head = self.find(id)?["source_head"].clone();
        let asked = text(body, "head");
        if !asked.is_empty() && source_head != asked.as_str() {
            return Err((StatusCode::CONFLICT, "the merge request moved on; review the new head"));
        }
        let verdict = text(body, "verdict");
        let handle = self.handle_of(&caller);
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
        if !text(body, "body").is_empty() {
            let by =
                json!({ "body": body["body"], "model": text(body, "model"), "agent_type": text(body, "agent_type") });
            self.push_comment(id, &by, "");
        }
        Ok(Json(reviewer).into_response())
    }

    /// reviewapi's order: the file, the revision, the flag, then the merge request (NotFound, else not open), then
    /// the cap on a new mark.
    fn viewed(&mut self, id: &str, body: &Value) -> Answer {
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

    fn viewed_files(&mut self, id: &str, body: &Value) -> Answer {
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

    fn timeline(&mut self, id: &str, body: &Value) -> Answer {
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

    fn delete_source(&mut self, id: &str) -> Value {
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

    fn merged_by_source(&self, repository: &str, branches: &[String]) -> Vec<Value> {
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

    fn by_merge_revisions(&self, repository: &str, body: &Value) -> Answer {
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

    /// One of the ops on merge request `id`, by the last segment of its path.
    fn on(&mut self, id: &str, op: &str, body: &Value) -> Answer {
        if !is_uuid_text(id) {
            return Err((StatusCode::NOT_FOUND, ""));
        }
        let id = &id.to_ascii_lowercase();
        if let Some(refusal) = self.write_refusal.filter(|_| op != "get") {
            return Err(refusal);
        }
        match op {
            "get" => return self.get(id, body),
            "comments" => return self.comment(id, body),
            "resolve" => return self.resolve(id, body),
            "review" => return self.review(id, body),
            "viewed" => return self.viewed(id, body),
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
                return Ok(Json(reviewers).into_response());
            }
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
                return Ok(Json(answer).into_response());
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
                return Ok(Json(answer).into_response());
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
                return Ok(Json(answer).into_response());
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
                return Ok(Json(answer).into_response());
            }
            _ => return Err((StatusCode::NOT_FOUND, "")),
        }
    }
}

/// The review routes on `fake`'s state.
pub(super) fn routes() -> Router<FakeGateway> {
    Router::new()
        .route("/review/merge-requests", post(create))
        .route("/review/merge-requests/list", post(list))
        .route("/review/merge-requests/open-counts", post(open_counts))
        .route("/review/activity", post(activity))
        .route("/review/repositories/{id}/rules/get", post(rules))
        .route("/review/repositories/{id}/rules", post(set_rules))
        .route("/review/repositories/{id}/required-checks", post(set_required_checks))
        .route("/review/source-branches/delete", post(delete_source_branches))
        .route("/review/repositories/{id}/branch-cleanup", post(set_branch_cleanup))
        .route("/review/repositories/{id}/merged-sources", post(merged_sources))
        .route("/review/public/repositories/{id}/merged-sources", post(merged_sources))
        .route(
            "/review/repositories/{repository}/revisions/{revision}/statuses/list",
            post(revision_statuses),
        )
        .route(
            "/review/public/repositories/{repository}/revisions/{revision}/statuses/list",
            post(public_revision_statuses),
        )
        .route("/review/repositories/{id}/merge-revisions", post(by_merge_revisions))
        .route("/review/public/merge-requests/list", post(public_list))
        .route("/review/public/merge-requests/{id}/get", post(public_get))
        .route("/review/public/merge-requests/{id}/timeline", post(public_timeline))
        .route("/review/merge-requests/{id}/{op}", post(on))
        .route("/review/merge-requests/{id}/timeline", post(timeline))
        .route("/review/merge-requests/{id}/viewed/list", post(viewed_files))
        .merge(revisions::routes())
}

pub(super) fn answer(result: Answer) -> Response {
    result.unwrap_or_else(|(status, text)| (status, text).into_response())
}

/// Records the call, waits `review_delay` and answers the status a read of the review ops is set to fail with.
pub(super) async fn read_fault(fake: &FakeGateway, uri: &Uri, head: &Head, body: &Value) -> Option<Response> {
    let status = record(fake, uri.path().to_string(), head, body);
    let (review_status, delay) = {
        let state = fake.state.lock().unwrap();
        let applies = state.review_status_when.is_none_or(|when| when(body));
        let delays = state.review_delay_when.is_none_or(|when| when(body));
        (
            state.review_status.clone().filter(|_| applies),
            state.review_delay.filter(|_| delays),
        )
    };
    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }
    status.or(review_status).map(IntoResponse::into_response)
}

async fn list(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    if let Some(fault) = read_fault(&fake, &uri, &head, &body).await {
        return fault;
    }
    answer(fake.state.lock().unwrap().reviews.list(&body))
}

/// `review.activity`: the page of `Reviews::activity` after the offset `cursor`, or `review_activity_status`. As the
/// contract says, a limit of 0 reads `DEFAULT_PAGE_LIMIT`, `MAX_ACTIVITY_LIMIT` clamps a larger one and a negative one
/// is Invalid.
async fn activity(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(mut body): Json<Value>) -> Response {
    let status = record(&fake, uri.path().to_string(), &head, &body);
    let state = fake.state.lock().unwrap();
    if let Some((status, text)) = status.or(state.review_activity_status.clone()) {
        return (status, text).into_response();
    }
    let limit = body["limit"].as_i64().unwrap_or(0);
    if limit < 0 {
        return (INVALID, "limit must not be negative").into_response();
    }
    // 0 stays 0: `page` reads it as `DEFAULT_PAGE_LIMIT` (50), which is `MAX_ACTIVITY_LIMIT` too.
    body["limit"] = json!(limit.min(crate::gateway::review::MAX_ACTIVITY_LIMIT));
    answer(
        page(state.reviews.activity.clone(), &body)
            .map(|(items, next_cursor)| Json(json!({ "items": items, "next_cursor": next_cursor })).into_response()),
    )
}

async fn open_counts(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    if let Some(fault) = read_fault(&fake, &uri, &head, &body).await {
        return fault;
    }
    let readable: Vec<String> = fake
        .lore
        .state
        .lock()
        .unwrap()
        .repositories
        .iter()
        .filter_map(super::hex)
        .collect();
    answer(fake.state.lock().unwrap().reviews.open_counts(&body, &readable))
}

async fn create(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    answer(fake.state.lock().unwrap().reviews.create(&body))
}

async fn on(
    Extract(fake): Extract<FakeGateway>,
    Path((id, op)): Path<(String, String)>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    answer(fake.state.lock().unwrap().reviews.on(&id, &op, &body))
}

/// review's defaults: review required, round limit 2, one approval, override allowed, revision 0.
fn default_rules() -> Value {
    json!({ "review_required": true, "round_limit": 2, "approvals_required": 1, "override_allowed": true, "revision": 0 })
}

async fn rules(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    if let Some(fault) = read_fault(&fake, &uri, &head, &body).await {
        return fault;
    }
    let state = fake.state.lock().unwrap();
    let mut rules = state.reviews.rules.clone().unwrap_or_else(default_rules);
    if !state.reviews.without_checks {
        let (contexts, revision) = &state.reviews.required_checks;
        rules["required_checks"] = json!({ "contexts": contexts, "revision": revision });
    }
    if !state.reviews.without_cleanup {
        let (enabled, revision) = state.reviews.cleanup;
        rules["branch_cleanup"] = json!({ "enabled": enabled, "revision": revision });
    }
    Json(rules).into_response()
}

/// `review.deleteSourceBranches`: a result per id as `deletions` says, else the branch of a merged request is deleted.
async fn delete_source_branches(
    Extract(fake): Extract<FakeGateway>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    let mut state = fake.state.lock().unwrap();
    let reviews = &mut state.reviews;
    if reviews.without_cleanup {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(refusal) = reviews.delete_refusal {
        return refusal.into_response();
    }
    let ids = texts(&body, "merge_request_ids");
    if ids.len() > 50 {
        return (INVALID, "at most 50 merge requests").into_response();
    }
    let answers: Vec<Value> = ids.iter().map(|id| reviews.delete_source(id)).collect();
    Json(answers).into_response()
}

/// `review.mergedBySource` and its public twin.
async fn merged_sources(
    Extract(fake): Extract<FakeGateway>,
    Path(repository): Path<String>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(fault) = read_fault(&fake, &uri, &head, &body).await {
        return fault;
    }
    let state = fake.state.lock().unwrap();
    if state.reviews.without_cleanup {
        return StatusCode::NOT_FOUND.into_response();
    }
    let branches = texts(&body, "branches");
    if branches.len() > 100 || branches.iter().any(|b| !is_lore_id(b)) {
        return (INVALID, "branches must be at most 100 branch ids").into_response();
    }
    Json(state.reviews.merged_by_source(&repository, &branches)).into_response()
}

/// `review.setBranchCleanup`: Forbidden comes from the `cleanup_refusal` knob and the `revision` must be the stored
/// one (Conflict).
async fn set_branch_cleanup(
    Extract(fake): Extract<FakeGateway>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    let mut state = fake.state.lock().unwrap();
    if let Some(refusal) = state.reviews.cleanup_refusal {
        return refusal.into_response();
    }
    if body["revision"].as_i64() != Some(state.reviews.cleanup.1) {
        return (
            StatusCode::CONFLICT,
            "the branch cleanup rule changed since it was read",
        )
            .into_response();
    }
    let next = (body["enabled"] == true, state.reviews.cleanup.1 + 1);
    state.reviews.cleanup = next;
    Json(json!({ "enabled": next.0, "revision": next.1 })).into_response()
}

/// `review.setRequiredChecks`: Forbidden comes from the `checks_refusal` knob and the `revision` must be the stored
/// one (Conflict).
async fn set_required_checks(
    Extract(fake): Extract<FakeGateway>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    let mut state = fake.state.lock().unwrap();
    if let Some(refusal) = state.reviews.checks_refusal {
        return refusal.into_response();
    }
    if body["revision"].as_i64() != Some(state.reviews.required_checks.1) {
        return (StatusCode::CONFLICT, "the required checks changed since they were read").into_response();
    }
    let next = state.reviews.required_checks.1 + 1;
    state.reviews.required_checks = (texts(&body, "contexts"), next);
    Json(json!({ "contexts": state.reviews.required_checks.0, "revision": next })).into_response()
}

async fn revision_statuses(
    Extract(fake): Extract<FakeGateway>,
    Path((repository, revision)): Path<(String, String)>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if fake
        .state
        .lock()
        .unwrap()
        .reviews
        .unreadable
        .iter()
        .any(|r| *r == repository)
    {
        record(&fake, uri.path().to_string(), &head, &body);
        return StatusCode::NOT_FOUND.into_response();
    }
    statuses_answer(&fake, &repository, &revision, &uri, &head, &body).await
}

/// The public read. Like `review.publicGet` here it hands every field on, so a test sees what the portal itself leaves
/// out; review answers context, state and time only.
async fn public_revision_statuses(
    Extract(fake): Extract<FakeGateway>,
    Path((repository, revision)): Path<(String, String)>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    statuses_answer(&fake, &repository, &revision, &uri, &head, &body).await
}

async fn statuses_answer(
    fake: &FakeGateway,
    repository: &str,
    revision: &str,
    uri: &Uri,
    head: &Head,
    body: &Value,
) -> Response {
    if let Some(fault) = read_fault(fake, uri, head, body).await {
        return fault;
    }
    let state = fake.state.lock().unwrap();
    if state.reviews.without_checks {
        return StatusCode::NOT_FOUND.into_response();
    }
    Json(state.reviews.statuses_of(repository, revision)).into_response()
}

/// `review.setRules`: Forbidden comes from the `rules_refusal` knob, a `round_limit` or `approvals_required` out of
/// range is Invalid (review's `check_rules` wording), the `revision` must be the stored one (Conflict), and the
/// stored revision rises by one.
async fn set_rules(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    let mut state = fake.state.lock().unwrap();
    if let Some(refusal) = state.reviews.rules_refusal {
        return refusal.into_response();
    }
    let (limit, approvals) = (
        body["rules"]["round_limit"].as_i64(),
        body["rules"]["approvals_required"].as_i64(),
    );
    if !limit.is_some_and(|n| (1..=20).contains(&n)) {
        return (StatusCode::BAD_REQUEST, "round_limit must be 1 to 20").into_response();
    }
    if !approvals.is_some_and(|n| (0..=10).contains(&n)) {
        return (StatusCode::BAD_REQUEST, "approvals_required must be 0 to 10").into_response();
    }
    let stored = state.reviews.rules.clone().unwrap_or_else(default_rules);
    let revision = stored["revision"].as_i64().unwrap_or(0);
    if body["revision"].as_i64() != Some(revision) {
        return (StatusCode::CONFLICT, "the rules changed since they were read").into_response();
    }
    let mut next = body["rules"].clone();
    next["revision"] = json!(revision + 1);
    state.reviews.rules = Some(next.clone());
    Json(next).into_response()
}

async fn viewed_files(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(fault) = read_fault(&fake, &uri, &head, &body).await {
        return fault;
    }
    answer(fake.state.lock().unwrap().reviews.viewed_files(&id, &body))
}

async fn timeline(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(fault) = read_fault(&fake, &uri, &head, &body).await {
        return fault;
    }
    answer(fake.state.lock().unwrap().reviews.timeline(&id, &body))
}

fn clear_user_ids(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let reviewers = map.get("kind").and_then(Value::as_str) == Some("reviewers");
            for (key, entry) in map.iter_mut() {
                if matches!(key.as_str(), "author_id" | "user_id" | "actor_id" | "override_by") {
                    *entry = json!("");
                } else if let (true, "detail", Some(detail)) = (reviewers, key.as_str(), entry.as_str()) {
                    *entry = json!(reviewers_detail_without_ids(detail));
                } else {
                    clear_user_ids(entry);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(clear_user_ids),
        _ => {}
    }
}

/// A reviewers timeline row's `detail` with each removed reviewer named by user id named "unknown user", as
/// review's public reads rewrite it.
fn reviewers_detail_without_ids(detail: &str) -> String {
    let token = |token: &str| {
        let label = token.trim_start_matches(['+', '-']);
        if is_uuid_text(label) {
            format!("{}{UNKNOWN_USER}", &token[..token.len() - label.len()])
        } else {
            token.to_string()
        }
    };
    detail.split(',').map(token).collect::<Vec<_>>().join(",")
}

/// `response` with every user id of its JSON body empty, as the public ops answer.
async fn without_user_ids(response: Response) -> Response {
    if !response.status().is_success() {
        return response;
    }
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let mut value: Value = serde_json::from_slice(&bytes).unwrap();
    clear_user_ids(&mut value);
    (parts.status, Json(value)).into_response()
}

async fn public_list(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    if text(&body, "repository").is_empty() {
        record(&fake, uri.path().to_string(), &head, &body);
        return (INVALID, "repository must not be empty").into_response();
    }
    let listed = without_user_ids(list(Extract(fake), uri, head, Json(body)).await).await;
    without_review_states(listed).await
}

/// `response` with no `review_states`: `publicList` never computes or carries the review state, even when the request
/// asks for it (home-activity-and-pins invariant 5).
async fn without_review_states(response: Response) -> Response {
    if !response.status().is_success() {
        return response;
    }
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let mut value: Value = serde_json::from_slice(&bytes).unwrap();
    if let Some(page) = value.as_object_mut() {
        page.remove("review_states");
    }
    (parts.status, Json(value)).into_response()
}

async fn public_get(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    without_user_ids(on(Extract(fake), Path((id, "get".to_string())), uri, head, Json(body)).await).await
}

async fn public_timeline(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    without_user_ids(timeline(Extract(fake), Path(id), uri, head, Json(body)).await).await
}

async fn by_merge_revisions(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(fault) = read_fault(&fake, &uri, &head, &body).await {
        return fault;
    }
    answer(fake.state.lock().unwrap().reviews.by_merge_revisions(&id, &body))
}
