//! A fake Swarog gateway in-process: `POST /lore/repositories/list` over loopback HTTP/1, answering
//! the repositories of a fake loreserver's state (`repositories`, the signed-in user's) as `lore.list`
//! pages. It records each call's path, `X-Api-Key`, bearer and body, and can answer every call with
//! one status instead.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::State as Extract;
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
        let app = Router::new().route("/lore/repositories/list", post(list)).with_state(self.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        addr
    }
}

async fn list(Extract(fake): Extract<FakeGateway>, headers: HeaderMap, Json(body): Json<serde_json::Value>) -> Response {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let call = Call {
        path: "/lore/repositories/list".to_string(),
        api_key: text(API_KEY_HEADER),
        bearer: text(header::AUTHORIZATION.as_str()),
        body: body.clone(),
    };
    let (status, page) = {
        let mut state = fake.state.lock().unwrap();
        state.calls.push(call);
        (state.status.clone(), state.page)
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
        .map(|(id, name)| serde_json::json!({ "id": id, "name": name, "actions": ["read"] }))
        .collect();
    let next = if end < ids.len() { end.to_string() } else { String::new() };
    Json(serde_json::json!({ "repositories": repositories, "next": next })).into_response()
}
