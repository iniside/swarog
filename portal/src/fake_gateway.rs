//! A fake Swarog gateway in-process over loopback HTTP/1: `POST /lore/repositories/list` answering
//! the repositories of a fake loreserver's state (`repositories`, the signed-in user's) as `lore.list`
//! pages, `POST /lore/repositories` (`lore.create`), `POST /lore/repositories/{id}/delete`
//! (`lore.delete`), `POST /lore/repositories/{id}/members/list` (`lore.members`) and the member
//! writes `POST /lore/repositories/{id}/members`, `.../members/change` and `.../members/remove`
//! (`lore.addMember`, `lore.changeMember`, `lore.removeMember`), `.../protect` (`lore.protect`) and
//! `.../visibility` (`lore.setVisibility`). It records each call's path, `X-Api-Key`, bearer and body, and can answer every
//! call, or only the writes, with one status instead.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, State as Extract};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use tokio::net::TcpListener;

use crate::gateway::API_KEY_HEADER;
use crate::lore::fake_lore::FakeLore;
use crate::lore::RepositoryId;

/// One call as the fake took it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Call {
    pub(crate) path: String,
    pub(crate) api_key: Option<String>,
    pub(crate) bearer: Option<String>,
    pub(crate) body: serde_json::Value,
}

#[derive(Default)]
pub(crate) struct State {
    /// Every call answers this status, with `body` as its text.
    pub(crate) status: Option<(StatusCode, String)>,
    /// The most repositories one page holds, below the request's `limit`; 0 is no bound of its own.
    pub(crate) page: usize,
    /// The caller's actions on every listed repository; none set answers `["read"]`.
    pub(crate) actions: Option<Vec<String>>,
    /// Every create, delete, member write, protect and visibility write answers this status, with `body` as its text.
    pub(crate) write_status: Option<(StatusCode, String)>,
    /// A create's `visibility`; none set answers what the create asked for.
    pub(crate) visibility: Option<&'static str>,
    /// The answer of `lore.members`; none set answers no member and no grantable role.
    pub(crate) members: Option<serde_json::Value>,
    pub(crate) calls: Vec<Call>,
}

#[derive(Clone)]
pub(crate) struct FakeGateway {
    pub(crate) state: Arc<Mutex<State>>,
    lore: FakeLore,
}

impl FakeGateway {
    /// A gateway whose `lore.list` answers `lore`'s `repositories`.
    pub(crate) fn over(lore: &FakeLore) -> FakeGateway {
        FakeGateway { state: Arc::default(), lore: lore.clone() }
    }

    pub(crate) fn calls(&self) -> Vec<Call> {
        self.state.lock().unwrap().calls.clone()
    }

    /// Serves the fake on a loopback port.
    pub(crate) async fn serve(&self) -> SocketAddr {
        let app = Router::new()
            .route("/lore/repositories/list", post(list))
            .route("/lore/repositories", post(create))
            .route("/lore/repositories/{id}/delete", post(delete))
            .route("/lore/repositories/{id}/members/list", post(members))
            .route("/lore/repositories/{id}/members", post(write))
            .route("/lore/repositories/{id}/members/{write}", post(write))
            .route("/lore/repositories/{id}/protect", post(write))
            .route("/lore/repositories/{id}/visibility", post(write))
            .with_state(self.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        addr
    }
}

/// Records the call to `path`: the status every call answers, if set.
fn record(
    fake: &FakeGateway,
    path: String,
    headers: &HeaderMap,
    body: &serde_json::Value,
) -> Option<(StatusCode, String)> {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let call = Call {
        path,
        api_key: text(API_KEY_HEADER),
        bearer: text(header::AUTHORIZATION.as_str()),
        body: body.clone(),
    };
    let mut state = fake.state.lock().unwrap();
    state.calls.push(call);
    state.status.clone()
}

/// The repository id every create answers.
pub(crate) const CREATED_ID: &str = "00112233445566778899aabbccddeeff";

async fn create(
    Extract(fake): Extract<FakeGateway>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, "/lore/repositories".to_string(), &headers, &body);
    let state = fake.state.lock().unwrap();
    if let Some((status, text)) = status.or_else(|| state.write_status.clone()) {
        return (status, text).into_response();
    }
    let created = serde_json::json!({
        "id": CREATED_ID,
        "name": body["name"],
        "visibility": state.visibility.unwrap_or(if body["public"].as_bool().unwrap_or(false) { "public" } else { "private" }),
    });
    (StatusCode::CREATED, Json(created)).into_response()
}

async fn delete(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, format!("/lore/repositories/{id}/delete"), &headers, &body);
    let write_status = fake.state.lock().unwrap().write_status.clone();
    if let Some((status, text)) = status.or(write_status) {
        return (status, text).into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn members(
    Extract(fake): Extract<FakeGateway>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, format!("/lore/repositories/{id}/members/list"), &headers, &body);
    if let Some((status, text)) = status {
        return (status, text).into_response();
    }
    let members = fake.state.lock().unwrap().members.clone();
    Json(members.unwrap_or_else(|| serde_json::json!({ "members": [], "grantable": [] }))).into_response()
}

/// `lore.addMember`, `lore.changeMember`, `lore.removeMember`, `lore.protect` and
/// `lore.setVisibility`, recorded under the path they were called on.
async fn write(
    Extract(fake): Extract<FakeGateway>,
    uri: axum::http::Uri,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let status = record(&fake, uri.path().to_string(), &headers, &body);
    let write_status = fake.state.lock().unwrap().write_status.clone();
    if let Some((status, text)) = status.or(write_status) {
        return (status, text).into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn list(Extract(fake): Extract<FakeGateway>, headers: HeaderMap, Json(body): Json<serde_json::Value>) -> Response {
    let status = record(&fake, "/lore/repositories/list".to_string(), &headers, &body);
    let (page, actions) = {
        let state = fake.state.lock().unwrap();
        (state.page, state.actions.clone().unwrap_or_else(|| vec!["read".to_string()]))
    };
    if let Some((status, text)) = status {
        return (status, text).into_response();
    }
    let ids: Vec<(String, String)> = fake
        .lore
        .state
        .lock()
        .unwrap()
        .repositories
        .iter()
        .filter_map(|r| <[u8; 16]>::try_from(r.id.as_ref()).ok().map(|id| (RepositoryId(id).hex(), r.name.clone())))
        .collect();
    let start: usize = body["cursor"].as_str().unwrap_or_default().parse().unwrap_or(0);
    let mut limit = body["limit"].as_u64().unwrap_or(0) as usize;
    if page > 0 {
        limit = limit.min(page);
    }
    let end = (start + limit).min(ids.len());
    let repositories: Vec<_> = ids[start.min(end)..end]
        .iter()
        .map(|(id, name)| serde_json::json!({ "id": id, "name": name, "actions": actions }))
        .collect();
    let next = if end < ids.len() { end.to_string() } else { String::new() };
    Json(serde_json::json!({ "repositories": repositories, "next": next })).into_response()
}
