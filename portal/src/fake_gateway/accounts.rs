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
        self.rows
            .iter()
            .map(|row| row["display_name"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    /// The `suspended_by` of the agent `id`.
    pub(crate) fn suspended_by(&self, id: &str) -> Option<String> {
        self.rows
            .iter()
            .find(|row| row["id"] == id)
            .map(|row| row["suspended_by"].as_str().unwrap_or_default().to_string())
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
        self.rows
            .iter_mut()
            .find(|r| r["id"] == id.as_str())
            .ok_or((StatusCode::NOT_FOUND, ""))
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

/// The fake's profile, login sessions, and Personal Access Tokens, plus fault-injection hooks.
pub(crate) struct Profile {
    pub(crate) user_id: String,
    pub(crate) display_name: String,
    pub(crate) handle: String,
    pub(crate) profile_name: Option<String>,
    pub(crate) show_profile_name: bool,
    pub(crate) identities: Vec<Value>,
    pub(crate) sessions: Vec<Value>,
    pub(crate) pats: Vec<Value>,
    created_pats: u32,
    pub(crate) me_status: Option<(StatusCode, String)>,
    pub(crate) me_delay: Option<std::time::Duration>,
    pub(crate) profile_write_status: Option<(StatusCode, String)>,
    pub(crate) sessions_status: Option<(StatusCode, String)>,
    pub(crate) pats_status: Option<(StatusCode, String)>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            user_id: "user-1".to_string(),
            display_name: "Aiko".to_string(),
            handle: "aiko.tanaka".to_string(),
            profile_name: None,
            show_profile_name: false,
            identities: vec![json!({ "provider": "swarog", "subject": "user-1" })],
            sessions: Vec::new(),
            pats: Vec::new(),
            created_pats: 0,
            me_status: None,
            me_delay: None,
            profile_write_status: None,
            sessions_status: None,
            pats_status: None,
        }
    }
}

impl Profile {
    pub(crate) fn add_session(&mut self, id: &str, client_name: &str, grant_kind: &str) -> Value {
        let row = json!({
            "id": id,
            "client_id": format!("client-{grant_kind}"),
            "client_name": client_name,
            "grant_kind": grant_kind,
            "user_agent": "Mozilla/5.0",
            "ip": "192.0.2.10",
            "created_at": NOW,
            "last_used_at": NOW,
            "access_expires_at": "2026-12-11T12:00:00Z",
        });
        self.sessions.push(row.clone());
        row
    }

    pub(crate) fn add_pat(&mut self, name: &str, access: &str, resource: Option<&str>) -> Value {
        self.created_pats += 1;
        let n = self.created_pats;
        let row = json!({
            "id": format!("00000000-0000-4000-b000-{n:012x}"),
            "name": name,
            "prefix": format!("lore_pat_fake{n:04}"),
            "access": access,
            "resource": resource,
            "created_at": NOW,
            "expires_at": "2027-03-10T12:00:00Z",
            "last_used_at": null,
        });
        self.pats.push(row.clone());
        row
    }

    fn me_json(&self) -> Value {
        json!({
            "user_id": self.user_id,
            "display_name": self.display_name,
            "handle": self.handle,
            "profile_name": self.profile_name,
            "show_profile_name": self.show_profile_name,
            "identities": self.identities,
        })
    }

    fn me(&self) -> Answer {
        Ok(Json(self.me_json()).into_response())
    }

    fn update_profile(&mut self, body: &Value) -> Answer {
        let raw = body.get("profile_name").and_then(Value::as_str).map(str::trim);
        let profile_name = raw.filter(|s| !s.is_empty()).map(str::to_string);
        if let Some(name) = &profile_name {
            if name.len() > 128 || name.chars().any(char::is_control) {
                return Err((INVALID, "profile name is invalid"));
            }
        }
        let show = body.get("show_profile_name").and_then(Value::as_bool).unwrap_or(false);
        self.profile_name = profile_name;
        self.show_profile_name = show;
        Ok(Json(self.me_json()).into_response())
    }

    fn list_sessions(&self) -> Answer {
        Ok(Json(json!(self.sessions)).into_response())
    }

    fn revoke_session(&mut self, body: &Value) -> Answer {
        let id = body.get("family_id").and_then(Value::as_str).unwrap_or_default();
        let before = self.sessions.len();
        self.sessions.retain(|r| r["id"] != id);
        let revoked = self.sessions.len() != before;
        Ok(Json(json!({ "revoked": revoked })).into_response())
    }

    fn list_pats(&self) -> Answer {
        Ok(Json(json!(self.pats)).into_response())
    }

    fn create_pat(&mut self, body: &Value) -> Answer {
        let name = body
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if name.is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
            return Err((INVALID, "pat name is invalid"));
        }
        let access = body.get("access").and_then(Value::as_str).unwrap_or_default();
        if access != "read" && access != "write" {
            return Err((INVALID, "pat access must be read or write"));
        }
        let resource = body
            .get("resource")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let days = body.get("expires_in_days").and_then(Value::as_u64).unwrap_or(0);
        if !(1..=365).contains(&days) {
            return Err((INVALID, "expires_in_days out of range"));
        }
        let report = body.get("report").and_then(Value::as_bool).unwrap_or(false);
        if report && resource.is_none() {
            return Err((INVALID, "a token that reports needs one repository"));
        }
        let mut summary = self.add_pat(name, access, resource);
        if report {
            summary["report"] = json!(true);
            if let Some(row) = self.pats.last_mut() {
                row["report"] = json!(true);
            }
        }
        let token = format!(
            "{}secret_{}",
            summary["prefix"].as_str().unwrap_or("lore_pat_"),
            self.created_pats
        );
        Ok((StatusCode::CREATED, Json(json!({ "token": token, "summary": summary }))).into_response())
    }

    fn revoke_pat(&mut self, body: &Value) -> Answer {
        let id = body.get("pat_id").and_then(Value::as_str).unwrap_or_default();
        let before = self.pats.len();
        self.pats.retain(|r| r["id"] != id);
        let revoked = self.pats.len() != before;
        Ok(Json(json!({ "revoked": revoked })).into_response())
    }
}

/// The account routes on `fake`'s state.
pub(super) fn routes() -> Router<FakeGateway> {
    Router::new()
        .route("/accounts/agents", get(list).post(create))
        .route("/accounts/agents/disable", post(disable))
        .route("/accounts/agents/enable", post(enable))
        .route("/accounts/agents/delete", post(delete))
        .route("/accounts/me", get(me))
        .route("/accounts/profile", post(update_profile))
        .route("/accounts/sessions", get(list_sessions))
        .route("/accounts/sessions/revoke", post(revoke_session))
        .route("/accounts/pats", get(list_pats).post(create_pat))
        .route("/accounts/pats/revoke", post(revoke_pat))
}

/// A list sends no body; one that does is recorded with its text.
async fn list(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, body: String) -> Response {
    let body = if body.is_empty() {
        Value::Null
    } else {
        Value::String(body)
    };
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

async fn me(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, body: String) -> Response {
    let body = if body.is_empty() {
        Value::Null
    } else {
        Value::String(body)
    };
    let status = record(&fake, uri.path().to_string(), &head, &body);
    let delay = fake.state.lock().unwrap().profile.me_delay;
    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }
    let state = fake.state.lock().unwrap();
    if let Some(status) = status.or_else(|| state.profile.me_status.clone()) {
        return status.into_response();
    }
    answer(state.profile.me())
}

async fn update_profile(
    Extract(fake): Extract<FakeGateway>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    profile_write(&fake, uri, &head, &body, None, Profile::update_profile)
}

async fn list_sessions(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, body: String) -> Response {
    let body = if body.is_empty() {
        Value::Null
    } else {
        Value::String(body)
    };
    let status = record(&fake, uri.path().to_string(), &head, &body);
    let state = fake.state.lock().unwrap();
    if let Some(status) = status.or_else(|| state.profile.sessions_status.clone()) {
        return status.into_response();
    }
    answer(state.profile.list_sessions())
}

async fn revoke_session(
    Extract(fake): Extract<FakeGateway>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    profile_write(
        &fake,
        uri,
        &head,
        &body,
        Some(|p| p.sessions_status.clone()),
        Profile::revoke_session,
    )
}

async fn list_pats(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, body: String) -> Response {
    let body = if body.is_empty() {
        Value::Null
    } else {
        Value::String(body)
    };
    let status = record(&fake, uri.path().to_string(), &head, &body);
    let state = fake.state.lock().unwrap();
    if let Some(status) = status.or_else(|| state.profile.pats_status.clone()) {
        return status.into_response();
    }
    answer(state.profile.list_pats())
}

async fn create_pat(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    profile_write(
        &fake,
        uri,
        &head,
        &body,
        Some(|p| p.pats_status.clone()),
        Profile::create_pat,
    )
}

async fn revoke_pat(Extract(fake): Extract<FakeGateway>, uri: Uri, head: Head, Json(body): Json<Value>) -> Response {
    profile_write(
        &fake,
        uri,
        &head,
        &body,
        Some(|p| p.pats_status.clone()),
        Profile::revoke_pat,
    )
}

/// The status one op group answers instead of writing, when set.
type GroupStatus = fn(&Profile) -> Option<(StatusCode, String)>;

fn profile_write(
    fake: &FakeGateway,
    uri: Uri,
    head: &Head,
    body: &Value,
    group_status: Option<GroupStatus>,
    op: fn(&mut Profile, &Value) -> Answer,
) -> Response {
    let status = record(fake, uri.path().to_string(), head, body);
    let mut state = fake.state.lock().unwrap();
    if let Some(status) = status
        .or_else(|| group_status.and_then(|f| f(&state.profile)))
        .or_else(|| state.profile.profile_write_status.clone())
    {
        return status.into_response();
    }
    answer(op(&mut state.profile, body))
}
