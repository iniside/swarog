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

#[path = "review_drafts.rs"]
mod drafts;
#[cfg(test)]
#[path = "review_gate_tests.rs"]
mod gate_tests;
#[path = "review_revisions.rs"]
mod revisions;
#[path = "review_rules.rs"]
mod rules_ops;
#[path = "review_writes.rs"]
mod writes;

use rules_ops::{
    default_rules, rules, set_branch_approvals, set_branch_cleanup, set_path_owners, set_required_checks, set_rules,
};

/// Every timestamp the fake writes.
pub(crate) const NOW: &str = "2026-12-10T12:00:00Z";

/// One rule of the code owners as `(pattern, (handle, may review)s)`.
pub(crate) type FakeRule = (String, Vec<(String, bool)>);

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
    /// Each user's draft comments (`reviewapi::DraftComment` objects), oldest first, by (user id, merge request id).
    pub(crate) drafts: BTreeMap<(String, String), Vec<Value>>,
    /// Answer as a gateway without draft comments: none of their ops, and no verdict `comment`.
    pub(crate) without_drafts: bool,
    /// What `review.drafts` answers instead of the list, when set.
    pub(crate) drafts_status: Option<StatusCode>,
    /// `review.drafts` answers after this long.
    pub(crate) drafts_delay: Option<std::time::Duration>,
    /// What `review.mergeNow` answers instead of merging: a status and its reason, or a `reviewapi::MergeAnswer`.
    pub(crate) merge_answer: Option<Result<Value, (StatusCode, &'static str)>>,
    /// `review.mergeNow` answers after this long.
    pub(crate) merge_delay: Option<std::time::Duration>,
    /// What `get` answers as `running_merge` and `last_refusal` of a merge request, by id.
    pub(crate) merge_standing: BTreeMap<String, (Option<Value>, Option<Value>)>,
    /// What `get` answers as `merged_kind`, by id.
    pub(crate) merged_kinds: BTreeMap<String, String>,
    /// Refuse a squash as a gateway that only merges.
    pub(crate) without_squash: bool,
    /// Answer as a gateway without `review.mergeNow`.
    pub(crate) without_merge: bool,
    /// What `review.updateBranch` answers; unset, the gateway has no such route.
    pub(crate) update_answer: Option<Result<Value, (StatusCode, &'static str)>>,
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
    /// The approvals per branch as `(branch id, number)`, and their revision.
    pub(crate) approvals: (Vec<(String, i64)>, i64),
    /// The answer `review.setBranchApprovals` gives instead of writing, when set.
    pub(crate) approvals_refusal: Option<(StatusCode, &'static str)>,
    /// Answer as a gateway without the numbers: no list in the rules, no number in a view, not the op.
    pub(crate) without_approvals: bool,
    /// Nobody but the authors may review: missing approvals do not block.
    pub(crate) nobody_else: bool,
    /// What `get` answers as `code_owners` of a merge request and the blocker lines it adds, by id.
    pub(crate) code_owners: BTreeMap<String, (Value, Vec<String>)>,
    /// The answer of `review.askOwners`, or its refusal.
    pub(crate) owners_asked: Option<Result<Value, (StatusCode, &'static str)>>,
    /// The code owners and their revision.
    pub(crate) owners: (Vec<FakeRule>, i64),
    /// Owners whose right the gateway could not read, by handle.
    pub(crate) owners_unread: Vec<String>,
    /// The answer `review.setPathOwners` gives instead of writing, when set.
    pub(crate) owners_refusal: Option<(StatusCode, &'static str)>,
    /// Answer as a gateway without code owners: no list in the rules, not the op.
    pub(crate) without_owners: bool,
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
            drafts: BTreeMap::new(),
            without_drafts: false,
            drafts_status: None,
            drafts_delay: None,
            merge_answer: None,
            merge_delay: None,
            merge_standing: BTreeMap::new(),
            merged_kinds: BTreeMap::new(),
            without_squash: false,
            without_merge: false,
            update_answer: None,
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
            approvals: (Vec::new(), 0),
            approvals_refusal: None,
            without_approvals: false,
            nobody_else: false,
            code_owners: BTreeMap::new(),
            owners_asked: None,
            owners: (Vec::new(), 0),
            owners_unread: Vec::new(),
            owners_refusal: None,
            without_owners: false,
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
        let owners = self.code_owners.get(id);
        if let Some((_, lines)) = owners {
            blockers.extend(lines.clone());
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
        if let Some((owners, _)) = owners {
            view["code_owners"] = owners.clone();
        }
        if let Some(kind) = self.merged_kinds.get(id) {
            view["merged_kind"] = json!(kind);
        }
        if let Some((running, refusal)) = self.merge_standing.get(id) {
            if let Some(running) = running {
                view["running_merge"] = running.clone();
            }
            if let Some(refusal) = refusal {
                view["last_refusal"] = refusal.clone();
            }
        }
        if let Some(head) = override_head {
            view["override_head"] = head;
            view["override_reason"] = json!("verified by hand");
        }
        let review_required = self
            .rules
            .as_ref()
            .is_none_or(|rules| rules["review_required"] != false);
        if !self.without_approvals && review_required {
            view["approvals_required"] = json!(self.approvals_asked(&view["merge_request"]));
        }
        if self.nobody_else {
            let required = view["approvals_required"].as_i64().unwrap_or(0);
            view["approvals_waived"] = json!((approvals as i64) < required);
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

    /// The approvals asked of `merge_request`'s target branch: its own number, else the repository's.
    fn approvals_asked(&self, merge_request: &Value) -> i64 {
        let own = self
            .approvals
            .0
            .iter()
            .find(|(b, _)| merge_request["target_branch"] == b.as_str());
        let rules = self.rules.clone().unwrap_or_else(default_rules);
        own.map_or_else(|| rules["approvals_required"].as_i64().unwrap_or(1), |(_, n)| *n)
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
        let required = self.approvals_asked(merge_request);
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
        if !at_round_limit && !self.nobody_else && (approvals as i64) < required {
            blockers.push(format!(
                "{approvals} of {required} required approvals at the current head"
            ));
        }
        blockers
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
        .route("/review/repositories/{id}/branch-approvals", post(set_branch_approvals))
        .route("/review/repositories/{id}/path-owners", post(set_path_owners))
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
        .merge(drafts::routes())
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
    if op == "merge" {
        let delay = fake.state.lock().unwrap().reviews.merge_delay;
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
    }
    answer(fake.state.lock().unwrap().reviews.on(&id, &op, &body))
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

async fn revision_statuses(
    Extract(fake): Extract<FakeGateway>,
    Path((repository, revision)): Path<(String, String)>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if fake.state.lock().unwrap().reviews.unreadable.contains(&repository) {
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
