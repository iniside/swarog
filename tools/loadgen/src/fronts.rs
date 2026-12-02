//! The player fronts behind one call shape: [`Conn::call`] takes an op name and its rpc arguments as
//! one JSON object (path arguments included, under their rpc param names) and answers an [`Outcome`].

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use opscatalog::{OpInfo, OPERATIONS};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::stats::Stats;

pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);
pub const API_KEY: &str = "dev-key-client";

/// (op, path wildcard, rpc param) for every `#[http(path_args(...))]` op loadgen calls.
pub const PATH_ARGS: &[(&str, &str, &str)] = &[
    ("storage.get", "collection", "collection"),
    ("storage.get", "key", "key"),
    ("storage.put", "collection", "collection"),
    ("storage.put", "key", "key"),
    ("notifications.markRead", "id", "notification_id"),
    ("friends.accept", "id", "edge_id"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Front {
    Http,
    Quic,
    Ws,
}

impl Front {
    pub const ALL: [Front; 3] = [Front::Http, Front::Quic, Front::Ws];

    pub fn name(self) -> &'static str {
        match self {
            Front::Http => "http",
            Front::Quic => "quic",
            Front::Ws => "ws",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Failure {
    Http(u16),
    Domain(String),
    Transport,
    Timeout,
    RateLimited,
    ConnectFailed,
    WsClosed(u16),
}

impl Failure {
    pub fn label(&self) -> String {
        match self {
            Failure::Http(code) => format!("http_{code}"),
            Failure::Domain(status) => format!("domain_{status}"),
            Failure::Transport => "transport".to_string(),
            Failure::Timeout => "timeout".to_string(),
            Failure::RateLimited => "rate_limited".to_string(),
            Failure::ConnectFailed => "connect_failed".to_string(),
            Failure::WsClosed(code) => format!("ws_closed_{code}"),
        }
    }
}

/// `Ok` is the op's declared success with its parsed response body.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Ok(Value),
    Failed(Failure),
}

impl Outcome {
    pub fn body(&self) -> Option<&Value> {
        match self {
            Outcome::Ok(body) => Some(body),
            Outcome::Failed(_) => None,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Outcome::Ok(_) => "ok".to_string(),
            Outcome::Failed(failure) => failure.label(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub token: String,
    pub refresh_token: String,
    pub access_expires_in_secs: i64,
}

impl Session {
    pub fn from_guest(body: &Value) -> Option<Session> {
        Some(Session {
            token: body.get("token")?.as_str()?.to_string(),
            refresh_token: body.get("refresh_token")?.as_str()?.to_string(),
            access_expires_in_secs: body.get("access_expires_in_secs")?.as_i64()?,
        })
    }
}

pub struct FrontsConfig {
    pub http_base: String,
    pub quic_addr: String,
    pub server_name: String,
    pub ca: Option<PathBuf>,
}

/// What every player of one generator shares: the one HTTP client, and the counters a
/// connection-holding front bumps when it opens, fails to open or reopens a connection.
pub struct Fronts {
    http: reqwest::Client,
    http_base: Arc<str>,
    stats: Arc<Stats>,
}

impl Fronts {
    pub fn new(config: &FrontsConfig, used: &[Front], stats: Arc<Stats>) -> Result<Fronts, String> {
        if let Some(front) = used.iter().find(|front| **front != Front::Http) {
            return Err(format!(
                "loadgen: the {} front is not implemented yet (loadtest step 2b); run with --fronts 100,0,0",
                front.name()
            ));
        }
        let http = reqwest::Client::builder().build().map_err(|err| format!("loadgen: build HTTP client: {err}"))?;
        Ok(Fronts { http, http_base: Arc::from(config.http_base.trim_end_matches('/')), stats })
    }

    pub fn stats(&self) -> &Arc<Stats> {
        &self.stats
    }

    pub async fn open(&self, front: Front) -> Result<Conn, Failure> {
        match front {
            Front::Http => Ok(Conn::Http(HttpConn {
                client: self.http.clone(),
                base: Arc::clone(&self.http_base),
                token: None,
            })),
            Front::Quic | Front::Ws => unreachable!("Fronts::new refuses the {} front until loadtest step 2b", front.name()),
        }
    }
}

/// One player's handle on its front.
pub enum Conn {
    Http(HttpConn),
}

impl Conn {
    pub fn front(&self) -> Front {
        match self {
            Conn::Http(_) => Front::Http,
        }
    }

    pub fn authenticate(&mut self, session: Session) {
        match self {
            Conn::Http(conn) => conn.token = Some(session.token),
        }
    }

    // No retries: a retry would hide the latency and the failure this run exists to measure.
    pub async fn call(&mut self, op: &'static str, body: Value) -> Outcome {
        let call = async {
            match self {
                Conn::Http(conn) => conn.call(op, body).await,
            }
        };
        match tokio::time::timeout(CALL_TIMEOUT, call).await {
            Ok(outcome) => outcome,
            Err(_) => Outcome::Failed(Failure::Timeout),
        }
    }
}

pub struct HttpConn {
    client: reqwest::Client,
    base: Arc<str>,
    token: Option<String>,
}

impl HttpConn {
    async fn call(&self, op: &'static str, mut body: Value) -> Outcome {
        let row = route(op);
        let path = fill_path(op, row.path, &mut body);
        let method = Method::from_bytes(row.verb.as_bytes())
            .unwrap_or_else(|_| panic!("loadgen: {op} has an invalid verb {:?}", row.verb));
        let mut request = self.client.request(method, format!("{}{path}", self.base)).header("X-Api-Key", API_KEY);
        if row.auth == "player" {
            if let Some(token) = &self.token {
                request = request.bearer_auth(token);
            }
        }
        if !body.is_null() {
            request = request.json(&body);
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => return Outcome::Failed(classify_send_error(&err)),
        };
        let status = response.status().as_u16();
        match response.text().await {
            Ok(text) => classify_http(row.success, status, &text),
            Err(err) => Outcome::Failed(classify_send_error(&err)),
        }
    }
}

/// The catalog row of `op`. An op name absent from the catalog is a programming error.
pub fn route(op: &str) -> &'static OpInfo {
    OPERATIONS
        .iter()
        .find(|row| row.method == op)
        .unwrap_or_else(|| panic!("loadgen: op {op:?} is not in opscatalog::OPERATIONS"))
}

/// Fills each `{wildcard}` of `template` from the body field [`PATH_ARGS`] names and removes that
/// field from the body. A wildcard without a row or a body without the field is a programming error.
pub fn fill_path(op: &str, template: &str, body: &mut Value) -> String {
    let mut path = String::with_capacity(template.len() + 32);
    for segment in template.split('/').skip(1) {
        path.push('/');
        match segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            Some(wildcard) => {
                let field = PATH_ARGS
                    .iter()
                    .find(|(o, w, _)| *o == op && *w == wildcard)
                    .map(|(_, _, field)| *field)
                    .unwrap_or_else(|| panic!("loadgen: {op} {template}: no PATH_ARGS row for {{{wildcard}}}"));
                let value = body
                    .as_object_mut()
                    .and_then(|object| object.remove(field))
                    .unwrap_or_else(|| panic!("loadgen: {op} {template}: body has no {field:?}"));
                match value {
                    Value::String(text) => path.push_str(&text),
                    other => path.push_str(&other.to_string()),
                }
            }
            None => path.push_str(segment),
        }
    }
    path
}

pub fn classify_http(success: u16, status: u16, text: &str) -> Outcome {
    if status == success {
        if text.trim().is_empty() {
            return Outcome::Ok(Value::Null);
        }
        return match serde_json::from_str(text) {
            Ok(body) => Outcome::Ok(body),
            Err(_) => Outcome::Failed(Failure::Transport),
        };
    }
    if status == 429 {
        return Outcome::Failed(Failure::RateLimited);
    }
    Outcome::Failed(Failure::Http(status))
}

pub fn classify_send_error(err: &reqwest::Error) -> Failure {
    if err.is_timeout() {
        Failure::Timeout
    } else if err.is_connect() {
        Failure::ConnectFailed
    } else {
        Failure::Transport
    }
}

#[cfg(test)]
#[path = "fronts_tests.rs"]
mod tests;
