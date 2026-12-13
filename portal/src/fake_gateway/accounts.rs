//! The agent account ops on the fake gateway, served from an in-memory list (`Agents`): `GET /accounts/agents`
//! (`accounts.listAgents`), `POST /accounts/agents` (`accounts.createAgent`) and `POST /accounts/agents/disable`,
//! `.../enable` and `.../delete`. Every agent is the caller's. It keeps the module's rules: a blank name is Invalid,
//! a create at the limit Conflict, an unknown id NotFound and an enable of an operator's suspension Forbidden; a too-long
//! name and a name with no free handle are not kept (the module's byte cap and handle draw), so a test answers them
//! through `agents_write_status`.

use axum::extract::State as Extract;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use super::review::{answer, text, Answer, NOW};
use super::{record, FakeGateway, Head};
use crate::gateway::accounts::MAX_AGENTS_PER_PARENT;

/// The fake's agents, as `accountsapi::AgentSummary` objects ordered by id.
#[derive(Default)]
pub(crate) struct Agents {
    rows: Vec<Value>,
    created: u32,
}

const INVALID: StatusCode = StatusCode::BAD_REQUEST;

impl Agents {
    /// Adds an agent named `display_name` held by `suspended_by` (`none`, `parent` or `operator`) and answers it.
    pub(crate) fn add(&mut self, display_name: &str, suspended_by: &str) -> Value {
        self.created += 1;
        let n = self.created;
        let row = json!({
            "id": format!("00000000-0000-4000-a000-{n:012x}"),
            "handle": format!("{display_name}#{:04}", 1000 + n),
            "display_name": display_name,
            "created_at": NOW,
            "suspended": suspended_by != "none",
            "suspended_by": suspended_by,
        });
        self.rows.push(row.clone());
        row
    }

    /// Holds every agent as its parent's own suspension does: `suspended` with `suspended_by` left as it is.
    pub(crate) fn hold_all(&mut self) {
        for row in &mut self.rows {
            row["suspended"] = json!(true);
        }
    }

    /// The agents' display names, in order.
    pub(crate) fn names(&self) -> Vec<String> {
        self.rows.iter().map(|row| row["display_name"].as_str().unwrap_or_default().to_string()).collect()
    }

    /// The `suspended_by` of the agent `id`.
    pub(crate) fn suspended_by(&self, id: &str) -> Option<String> {
        self.rows.iter().find(|row| row["id"] == id).map(|row| row["suspended_by"].as_str().unwrap_or_default().to_string())
    }

    fn list(&self) -> Answer {
        Ok(Json(json!(self.rows)).into_response())
    }

    fn create(&mut self, body: &Value) -> Answer {
        let name = text(body, "displayName");
        if name.is_empty() {
            return Err((INVALID, "display name is required"));
        }
        if self.rows.len() >= MAX_AGENTS_PER_PARENT {
            return Err((StatusCode::CONFLICT, "agent limit reached"));
        }
        let row = self.add(&name, "none");
        Ok((StatusCode::CREATED, Json(row)).into_response())
    }

    fn row(&mut self, body: &Value) -> Result<&mut Value, (StatusCode, &'static str)> {
        let id = text(body, "agentId");
        self.rows.iter_mut().find(|r| r["id"] == id.as_str()).ok_or((StatusCode::NOT_FOUND, ""))
    }

    fn disable(&mut self, body: &Value) -> Answer {
        let row = self.row(body)?;
        if row["suspended_by"] == "none" {
            row["suspended_by"] = json!("parent");
            row["suspended"] = json!(true);
        }
        Ok(Json(row.clone()).into_response())
    }

    fn enable(&mut self, body: &Value) -> Answer {
        let row = self.row(body)?;
        if row["suspended_by"] == "operator" {
            return Err((StatusCode::FORBIDDEN, "an operator suspended this agent"));
        }
        row["suspended_by"] = json!("none");
        row["suspended"] = json!(false);
        Ok(Json(row.clone()).into_response())
    }

    fn delete(&mut self, body: &Value) -> Answer {
        let id = text(body, "agentId");
        let before = self.rows.len();
        self.rows.retain(|r| r["id"] != id.as_str());
        if self.rows.len() == before {
            return Err((StatusCode::NOT_FOUND, ""));
        }
        Ok(StatusCode::NO_CONTENT.into_response())
    }
}

/// The agent account routes on `fake`'s state.
pub(super) fn routes() -> Router<FakeGateway> {
    Router::new()
        .route("/accounts/agents", get(list).post(create))
        .route("/accounts/agents/disable", post(disable))
        .route("/accounts/agents/enable", post(enable))
        .route("/accounts/agents/delete", post(delete))
}

/// A list sends no body; one that does is recorded with its text.
async fn list(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, body: String) -> Response {
    let body = if body.is_empty() { Value::Null } else { Value::String(body) };
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    answer(fake.state.lock().unwrap().agents.list())
}

async fn create(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    write(&fake, uri, &head, &body, Agents::create)
}

async fn disable(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    write(&fake, uri, &head, &body, Agents::disable)
}

async fn enable(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    write(&fake, uri, &head, &body, Agents::enable)
}

async fn delete(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    write(&fake, uri, &head, &body, Agents::delete)
}

fn write(fake: &FakeGateway, uri: Uri, head: &Head, body: &Value, op: fn(&mut Agents, &Value) -> Answer) -> Response {
    let status = record(fake, uri.path().to_string(), head, body);
    let mut state = fake.state.lock().unwrap();
    if let Some(status) = status.or_else(|| state.agents_write_status.clone()) {
        return status.into_response();
    }
    answer(op(&mut state.agents, body))
}
