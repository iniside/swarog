//! The tracker user and public ops on the fake gateway (`trackerapi::User` and `trackerapi::Items`).

use std::collections::BTreeMap;
use std::time::Duration;

use axum::extract::{Path, State as Extract};
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};

use super::review::{answer, text, Answer, NOW};
use super::{record, FakeGateway, Head};
use crate::gateway::tracker_types::MAX_SHOWN;

#[path = "tracker_doc_ops.rs"]
mod doc_ops;
#[path = "tracker_linked_ops.rs"]
mod linked_ops;
#[path = "tracker_milestone_ops.rs"]
mod milestone_ops;
#[path = "tracker_ops.rs"]
mod ops;
#[path = "tracker_roadmap_ops.rs"]
mod roadmap_ops;
#[path = "tracker_view_ops.rs"]
mod view_ops;

pub(super) const INVALID: StatusCode = StatusCode::BAD_REQUEST;
pub(super) const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
pub(super) const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
pub(super) const CONFLICT: StatusCode = StatusCode::CONFLICT;

const DEFAULT_ACTIONS: [&str; 5] = ["read", "write", "decide", "admin", "create-project"];

pub(crate) struct Tracker {
    pub(crate) caller_id: String,
    pub(crate) caller_handle: String,
    pub(crate) users: Vec<(String, String)>,
    pub(crate) can_create_project: bool,
    pub(crate) unreadable: Vec<String>,
    pub(crate) projects: Vec<Value>,
    pub(crate) members: BTreeMap<String, Vec<Value>>,
    pub(crate) areas: BTreeMap<String, Vec<Value>>,
    /// Path patterns by area id.
    pub(crate) area_paths: BTreeMap<String, Vec<String>>,
    /// Scope mode by project id; a project without one holds `warn`.
    pub(crate) scope_modes: BTreeMap<String, String>,
    pub(crate) vocabulary: Value,
    pub(crate) items: Vec<Value>,
    pub(crate) comments: BTreeMap<String, Vec<Value>>,
    pub(crate) history: BTreeMap<String, Vec<Value>>,
    /// Step events by item key, oldest first (`tracker.stepEvents` answers them newest first).
    pub(crate) step_events: BTreeMap<String, Vec<Value>>,
    pub(crate) links: Vec<Value>,
    pub(crate) decisions: Vec<(String, Value)>,
    pub(crate) documents: Vec<(String, Value)>,
    pub(crate) doc_steps: BTreeMap<(String, String), Vec<Value>>,
    pub(crate) doc_revisions: BTreeMap<(String, String), Vec<Value>>,
    pub(crate) commits: Vec<(String, Value)>,
    /// Milestones by project id; an item is on one through a `milestone` link in `links`.
    pub(crate) milestones: Vec<(String, Value)>,
    /// The milestone's own history rows by milestone id, oldest first; the detail adds the history of the items on it.
    pub(crate) milestone_activity: BTreeMap<String, Vec<Value>>,
    /// Roadmaps by project id; a milestone is on one through its own `roadmap` (see `tracker_roadmap_ops.rs`).
    pub(crate) roadmaps: Vec<(String, Value)>,
    /// Saved views, each with its project id, `owner` (empty for a shared one) and creator id.
    pub(crate) views: Vec<Value>,
    /// Duplicate pairs by project id, in the wire shape.
    pub(crate) pairs: Vec<(String, Value)>,
    /// The (last, next) scan of a project by id; a project never scanned holds two empty times.
    pub(crate) scans: BTreeMap<String, (String, String)>,
    pub(crate) status: Option<(StatusCode, String)>,
    pub(crate) status_when: Option<fn(&str, &Value) -> bool>,
    pub(crate) write_status: Option<(StatusCode, String)>,
    pub(crate) delay: Option<Duration>,
    pub(crate) delay_when: Option<fn(&str, &Value) -> bool>,
    pub(crate) max_shown: usize,
    pub(crate) max_doc_commits: usize,
    next_id: u64,
    item_seq: BTreeMap<String, i64>,
}

impl Default for Tracker {
    fn default() -> Self {
        Self {
            caller_id: "user-ann".to_string(),
            caller_handle: "Ann#1234".to_string(),
            users: vec![
                ("user-ann".to_string(), "Ann#1234".to_string()),
                ("user-bob".to_string(), "Bob#5678".to_string()),
            ],
            can_create_project: true,
            unreadable: Vec::new(),
            projects: Vec::new(),
            members: BTreeMap::new(),
            areas: BTreeMap::new(),
            area_paths: BTreeMap::new(),
            scope_modes: BTreeMap::new(),
            vocabulary: json!({
                "types": [
                    { "name": "bug", "description": "Bug", "position": 1, "archived": false },
                    { "name": "task", "description": "Task", "position": 2, "archived": false },
                    { "name": "feature", "description": "Feature", "position": 3, "archived": false },
                ],
                "flags": [
                    { "name": "urgent", "description": "Urgent", "position": 1, "archived": false },
                    { "name": "regression", "description": "Regression", "position": 2, "archived": false },
                ],
                "priorities": [
                    { "name": "p0", "description": "Critical", "position": 1, "archived": false },
                    { "name": "p1", "description": "High", "position": 2, "archived": false },
                    { "name": "p2", "description": "Normal", "position": 3, "archived": false },
                ],
                "doc_types": [
                    { "name": "plan", "description": "Plan", "position": 1, "archived": false },
                    { "name": "research", "description": "Research", "position": 2, "archived": false },
                    { "name": "reference", "description": "Reference", "position": 3, "archived": false },
                ],
            }),
            items: Vec::new(),
            comments: BTreeMap::new(),
            history: BTreeMap::new(),
            step_events: BTreeMap::new(),
            links: Vec::new(),
            decisions: Vec::new(),
            documents: Vec::new(),
            doc_steps: BTreeMap::new(),
            doc_revisions: BTreeMap::new(),
            commits: Vec::new(),
            milestones: Vec::new(),
            milestone_activity: BTreeMap::new(),
            roadmaps: Vec::new(),
            views: Vec::new(),
            pairs: Vec::new(),
            scans: BTreeMap::new(),
            status: None,
            status_when: None,
            write_status: None,
            delay: None,
            delay_when: None,
            max_shown: MAX_SHOWN,
            max_doc_commits: 50,
            next_id: 0,
            item_seq: BTreeMap::new(),
        }
    }
}

pub(super) fn next_uuid(next_id: &mut u64) -> String {
    *next_id += 1;
    format!("10000000-0000-4000-8000-{:012x}", *next_id)
}

pub(super) fn texts(body: &Value, key: &str) -> Vec<String> {
    body[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

impl Tracker {
    pub(crate) fn add_project(&mut self, key: &str, name: &str, public: bool) -> Value {
        let id = next_uuid(&mut self.next_id);
        let project = json!({
            "id": id,
            "key": key,
            "name": name,
            "description": "",
            "public": public,
            "actions": DEFAULT_ACTIONS,
            "repository": "",
        });
        self.projects.push(project.clone());
        self.members.insert(
            id,
            vec![json!({ "user": self.caller_id, "handle": self.caller_handle, "role": "admin" })],
        );
        project
    }

    pub(crate) fn add_area(&mut self, project: &str, name: &str) -> Value {
        let pid = self.project_id(project).expect("project exists");
        let area = json!({ "id": next_uuid(&mut self.next_id), "name": name, "archived": false });
        self.areas.entry(pid).or_default().push(area.clone());
        area
    }

    pub(crate) fn add_item(&mut self, project: &str, title: &str, item_type: &str, state: &str) -> Value {
        let proj = self
            .projects
            .iter()
            .find(|p| p["id"] == project || p["key"] == project)
            .expect("project")
            .clone();
        let pid = text(&proj, "id");
        let pkey = text(&proj, "key");
        let seq = self.item_seq.entry(pid.clone()).or_insert(0);
        *seq += 1;
        let key = format!("{pkey}-{}", *seq);
        let id = next_uuid(&mut self.next_id);
        let item = json!({
            "id": id,
            "key": key,
            "project": pid,
            "title": title,
            "body": "",
            "item_type": item_type,
            "priority": "",
            "flags": [],
            "area": "",
            "state": state,
            "decision_subject": "",
            "owner": self.caller_handle,
            "delegate": "",
            "version": 1,
            "created_by": self.caller_handle,
            "on_behalf_of": "",
            "model": "",
            "created_at": NOW,
            "updated_at": NOW,
            "claimed_by": "",
            "claimed_for": "",
            "claim_model": "",
            "claim_expires_at": "",
        });
        self.items.push(item.clone());
        item
    }

    pub(crate) fn add_comment(&mut self, key: &str, body: &str) -> Value {
        let comment = json!({
            "id": next_uuid(&mut self.next_id),
            "author": self.caller_handle,
            "on_behalf_of": "",
            "model": "",
            "body": body,
            "created_at": NOW,
        });
        self.comments.entry(key.to_string()).or_default().push(comment.clone());
        comment
    }

    pub(crate) fn add_decision(&mut self, project: &str, mut decision: Value) -> Value {
        let pid = self.project_id(project).expect("project exists");
        if text(&decision, "id").is_empty() {
            decision["id"] = json!(next_uuid(&mut self.next_id));
        }
        if text(&decision, "decided_at").is_empty() {
            decision["decided_at"] = json!(NOW);
        }
        self.decisions.push((pid, decision.clone()));
        decision
    }

    pub(crate) fn add_document(
        &mut self,
        project: &str,
        slug: &str,
        doc_type: &str,
        status: &str,
        title: &str,
        body: &str,
    ) -> Value {
        let pid = self.project_id(project).expect("project exists");
        let doc = json!({
            "id": next_uuid(&mut self.next_id),
            "slug": slug,
            "doc_type": doc_type,
            "status": status,
            "title": title,
            "body": body,
            "version": 1,
            "created_by": self.caller_handle,
            "updated_by": self.caller_handle,
            "on_behalf_of": "",
            "model": "",
            "created_at": NOW,
            "updated_at": NOW,
        });
        self.documents.push((pid, doc.clone()));
        doc
    }

    pub(crate) fn add_doc_step(&mut self, project: &str, slug: &str, step: Value) {
        let pid = self.project_id(project).expect("project exists");
        self.doc_steps.entry((pid, slug.to_string())).or_default().push(step);
    }

    /// A structured plan `slug` (planmarkdown's own render, version 1, section `Why`, steps `1` and `2` tagged `core`)
    /// with a task item and a document step row for each step, as the module stores a synced plan.
    pub(crate) fn add_structured_plan(&mut self, project: &str, slug: &str) -> Value {
        use planmarkdown::{Plan, Section, Step};
        let mut steps = Vec::new();
        for (id, title) in [("1", "First"), ("2", "Second")] {
            let item = self.add_item(project, &format!("{id}: {title}"), "task", "open");
            let key = text(&item, "key");
            steps.push((
                Step {
                    id: id.into(),
                    key: Some(key),
                    title: title.into(),
                    tags: vec!["core".into()],
                    body: format!("{id} text."),
                },
                item,
            ));
        }
        let body = planmarkdown::render(&Plan {
            title: "Plan".into(),
            priority: String::new(),
            area: String::new(),
            version: 1,
            sections: vec![
                Section {
                    title: "Why".into(),
                    body: "Old.".into(),
                },
                Section {
                    title: "Steps".into(),
                    body: String::new(),
                },
            ],
            steps: steps.iter().map(|(s, _)| s.clone()).collect(),
        });
        let doc = self.add_document(project, slug, "plan", "draft", "Plan", &body);
        self.documents.last_mut().expect("the document just added").1["structured"] = json!(true);
        for (i, (step, item)) in steps.iter().enumerate() {
            self.add_doc_step(
                project,
                slug,
                json!({
                    "id": step.id, "key": step.key, "title": item["title"], "state": "open", "claimed_for": null,
                    "position": i + 1, "tags": step.tags,
                }),
            );
        }
        doc
    }

    pub(crate) fn add_doc_revision(&mut self, project: &str, slug: &str, rev: Value) {
        let pid = self.project_id(project).expect("project exists");
        self.doc_revisions.entry((pid, slug.to_string())).or_default().push(rev);
    }

    pub(crate) fn add_commit(&mut self, project: &str, commit: Value) {
        let pid = self.project_id(project).expect("project exists");
        self.commits.push((pid, commit));
    }
}

pub(super) fn routes() -> Router<FakeGateway> {
    Router::new()
        .route("/tracker/projects", post(create_project))
        .route("/tracker/projects/list", post(list_projects))
        .route("/tracker/projects/by-repository", post(project_by_repository))
        .route("/tracker/projects/{id}/get", post(get_project))
        .route("/tracker/projects/{id}/delete", post(delete_project))
        .route("/tracker/projects/{id}/visibility", post(set_visibility))
        .route("/tracker/projects/{id}/repository", post(set_repository))
        .route("/tracker/projects/{id}/members/list", post(members))
        .route("/tracker/projects/{id}/members", post(add_member))
        .route("/tracker/projects/{id}/members/change", post(change_member))
        .route("/tracker/projects/{id}/members/remove", post(remove_member))
        .route("/tracker/projects/{id}/areas/list", post(areas))
        .route("/tracker/projects/{id}/areas", post(add_area))
        .route("/tracker/projects/{id}/areas/rename", post(rename_area))
        .route("/tracker/projects/{id}/areas/archive", post(archive_area))
        .route("/tracker/projects/{id}/areas/paths", post(set_area_paths))
        .route("/tracker/projects/{id}/scope/mode", post(set_scope_mode))
        .route("/tracker/projects/{id}/scope", post(step_scope))
        .route("/tracker/vocabulary", post(vocabulary))
        .route("/tracker/public/projects/list", post(public_projects))
        .route(
            "/tracker/public/projects/by-repository",
            post(public_project_by_repository),
        )
        .route("/tracker/public/projects/{id}/get", post(public_project))
        .route("/tracker/public/projects/{id}/areas/list", post(public_areas))
        .route("/tracker/public/vocabulary", post(public_vocabulary))
        .route("/tracker/projects/{id}/items", post(create_item))
        .route("/tracker/projects/{id}/items/list", post(list_items))
        .route("/tracker/items/{key}/get", post(get_item))
        .route("/tracker/items/{key}/history", post(item_history))
        .route("/tracker/items/{key}/step-events/list", post(step_events))
        .route("/tracker/items/{key}/comments/list", post(item_comments))
        .route("/tracker/items/{key}/links/list", post(item_links))
        .route("/tracker/items/{key}/comment", post(comment))
        .route("/tracker/items/{key}/decision", post(record_decision))
        .route("/tracker/projects/{id}/documents/decision", post(document_decision))
        .route("/tracker/projects/{id}/decisions", post(decisions))
        .route("/tracker/items/{key}/link", post(link))
        .route("/tracker/items/{key}/unlink", post(unlink))
        .route("/tracker/items/{key}/fields", post(set_fields))
        .route("/tracker/items/{key}/state", post(set_state))
        .route("/tracker/items/{key}/unclaim", post(unclaim))
        .route("/tracker/my-claims", post(my_claims))
        .route("/tracker/commits", post(commits))
        .route("/tracker/projects/{id}/documents/status", post(set_document_status))
        .route("/tracker/projects/{id}/documents/plan-edit", post(edit_plan))
        .route("/tracker/projects/{id}/documents/get", post(get_document))
        .route("/tracker/projects/{id}/documents/list", post(list_documents))
        .route("/tracker/projects/{id}/documents/revisions", post(document_revisions))
        .route("/tracker/projects/{id}/items/linked", post(items_linked_to))
        .route(
            "/tracker/public/projects/{id}/items/linked",
            post(public_items_linked_to),
        )
        .route("/tracker/public/items/{key}/get", post(public_item))
        .route("/tracker/public/items/{key}/history", post(public_item_history))
        .route("/tracker/public/items/{key}/comments/list", post(public_item_comments))
        .route("/tracker/public/items/{key}/links/list", post(public_item_links))
        .route("/tracker/public/projects/{id}/items/list", post(public_items))
        .route("/tracker/public/projects/{id}/decisions", post(public_decisions))
        .route("/tracker/public/commits", post(public_commits))
        .route("/tracker/public/projects/{id}/documents/get", post(public_document))
        .route("/tracker/public/projects/{id}/documents/list", post(public_documents))
        .route(
            "/tracker/public/projects/{id}/documents/revisions",
            post(public_document_revisions),
        )
        .merge(milestone_ops::routes())
        .merge(roadmap_ops::routes())
        .merge(view_ops::routes())
}

async fn preflight(
    fake: &FakeGateway,
    uri: &Uri,
    head: &Head,
    body: &Value,
    is_write: bool,
    require_auth: bool,
) -> Option<Response> {
    let path = uri.path().to_string();
    let global = record(fake, path.clone(), head, body);
    let (status, delay) = {
        let state = fake.state.lock().unwrap();
        let t = &state.tracker;
        let applies = t.status_when.is_none_or(|when| when(&path, body));
        let delays = t.delay_when.is_none_or(|when| when(&path, body));
        let st = global.or_else(|| t.status.clone().filter(|_| applies)).or_else(|| {
            if is_write {
                t.write_status.clone()
            } else {
                None
            }
        });
        (st, t.delay.filter(|_| delays))
    };
    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }
    if let Some(status) = status {
        return Some(status.into_response());
    }
    if require_auth && !head.headers.contains_key(header::AUTHORIZATION) {
        return Some(StatusCode::UNAUTHORIZED.into_response());
    }
    None
}

async fn run_read(
    fake: FakeGateway,
    uri: Uri,
    head: Head,
    body: Value,
    f: impl FnOnce(&Tracker) -> Answer,
) -> Response {
    if let Some(resp) = preflight(
        &fake,
        &uri,
        &head,
        &body,
        false,
        !uri.path().starts_with("/tracker/public/"),
    )
    .await
    {
        return resp;
    }
    answer(f(&fake.state.lock().unwrap().tracker))
}

async fn run_write(
    fake: FakeGateway,
    uri: Uri,
    head: Head,
    body: Value,
    f: impl FnOnce(&mut Tracker) -> Answer,
) -> Response {
    if let Some(resp) = preflight(&fake, &uri, &head, &body, true, true).await {
        return resp;
    }
    answer(f(&mut fake.state.lock().unwrap().tracker))
}

async fn create_project(Extract(f): Extract<FakeGateway>, u: Uri, h: Head, Json(b): Json<Value>) -> Response {
    run_write(f, u, h, b.clone(), |t| t.create_project(&b)).await
}
async fn list_projects(Extract(f): Extract<FakeGateway>, u: Uri, h: Head, Json(b): Json<Value>) -> Response {
    run_read(f, u, h, b.clone(), |t| t.list_projects(&b, false)).await
}
async fn public_projects(Extract(f): Extract<FakeGateway>, u: Uri, h: Head, Json(b): Json<Value>) -> Response {
    run_read(f, u, h, b.clone(), |t| t.list_projects(&b, true)).await
}
async fn project_by_repository(Extract(f): Extract<FakeGateway>, u: Uri, h: Head, Json(b): Json<Value>) -> Response {
    run_read(f, u, h, b.clone(), |t| t.project_by_repo(&b, false)).await
}
async fn public_project_by_repository(
    Extract(f): Extract<FakeGateway>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.project_by_repo(&b, true)).await
}
async fn get_project(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b, |t| {
        t.readable_project(&id, false).map(|p| Json(p).into_response())
    })
    .await
}
async fn public_project(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b, |t| {
        t.readable_project(&id, true).map(|p| Json(p).into_response())
    })
    .await
}
async fn delete_project(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.delete_project(&id, &b)).await
}
async fn set_visibility(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.set_visibility(&id, &b)).await
}
async fn set_repository(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.set_repository(&id, &b)).await
}
async fn members(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b, |t| t.members(&id)).await
}
async fn add_member(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.add_member(&id, &b)).await
}
async fn change_member(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.change_member(&id, &b)).await
}
async fn remove_member(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.remove_member(&id, &b)).await
}
async fn areas(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b, |t| t.areas(&id, false)).await
}
async fn public_areas(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b, |t| t.areas(&id, true)).await
}
async fn add_area(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.add_area_op(&id, &b)).await
}
async fn rename_area(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.rename_area(&id, &b)).await
}
async fn archive_area(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.archive_area(&id, &b)).await
}
async fn set_area_paths(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.set_area_paths(&id, &b)).await
}
async fn set_scope_mode(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.set_scope_mode(&id, &b)).await
}
async fn step_scope(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b, |t| t.step_scope(&id)).await
}
async fn vocabulary(Extract(f): Extract<FakeGateway>, u: Uri, h: Head, Json(b): Json<Value>) -> Response {
    run_read(f, u, h, b, |t| Ok(Json(t.vocabulary.clone()).into_response())).await
}
async fn public_vocabulary(Extract(f): Extract<FakeGateway>, u: Uri, h: Head, Json(b): Json<Value>) -> Response {
    run_read(f, u, h, b, |t| Ok(Json(t.vocabulary.clone()).into_response())).await
}
async fn create_item(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.create_item(&id, &b)).await
}
async fn list_items(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.list_items(&id, &b, false)).await
}
async fn public_items(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.list_items(&id, &b, true)).await
}
async fn get_item(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b, |t| t.get_item(&k, false)).await
}
async fn public_item(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b, |t| t.get_item(&k, true)).await
}
async fn item_history(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.item_history(&k, &b, false)).await
}
async fn public_item_history(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.item_history(&k, &b, true)).await
}
async fn step_events(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.step_events(&k, &b)).await
}
async fn item_comments(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.item_comments(&k, &b, false)).await
}
async fn public_item_comments(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.item_comments(&k, &b, true)).await
}
async fn item_links(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.item_links(&k, &b, false)).await
}
async fn public_item_links(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.item_links(&k, &b, true)).await
}
async fn items_linked_to(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.items_linked_to(&id, &b, false)).await
}
async fn public_items_linked_to(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.items_linked_to(&id, &b, true)).await
}
async fn comment(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.comment(&k, &b)).await
}
async fn record_decision(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.record_decision(&k, &b)).await
}
async fn document_decision(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.document_decision(&id, &b)).await
}
async fn set_document_status(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.set_document_status(&id, &b)).await
}
async fn edit_plan(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.edit_plan(&id, &b)).await
}
async fn decisions(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.decisions(&id, &b, false)).await
}
async fn public_decisions(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.decisions(&id, &b, true)).await
}
async fn link(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.link(&k, &b)).await
}
async fn unlink(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.unlink(&k, &b)).await
}
async fn set_fields(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.set_fields(&k, &b)).await
}
async fn set_state(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.set_state(&k, &b)).await
}
async fn unclaim(
    Extract(f): Extract<FakeGateway>,
    Path(k): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_write(f, u, h, b.clone(), |t| t.unclaim(&k, &b)).await
}
async fn my_claims(Extract(f): Extract<FakeGateway>, u: Uri, h: Head, Json(b): Json<Value>) -> Response {
    run_read(f, u, h, b.clone(), |t| t.my_claims(&b)).await
}
async fn commits(Extract(f): Extract<FakeGateway>, u: Uri, h: Head, Json(b): Json<Value>) -> Response {
    run_read(f, u, h, b.clone(), |t| t.commits(&b, false)).await
}
async fn public_commits(Extract(f): Extract<FakeGateway>, u: Uri, h: Head, Json(b): Json<Value>) -> Response {
    run_read(f, u, h, b.clone(), |t| t.commits(&b, true)).await
}
async fn get_document(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.get_document(&id, &b, false)).await
}
async fn public_document(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.get_document(&id, &b, true)).await
}
async fn list_documents(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.list_documents(&id, &b, false)).await
}
async fn public_documents(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.list_documents(&id, &b, true)).await
}
async fn document_revisions(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.document_revisions(&id, &b, false)).await
}
async fn public_document_revisions(
    Extract(f): Extract<FakeGateway>,
    Path(id): Path<String>,
    u: Uri,
    h: Head,
    Json(b): Json<Value>,
) -> Response {
    run_read(f, u, h, b.clone(), |t| t.document_revisions(&id, &b, true)).await
}
