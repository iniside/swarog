//! The user fronts behind one call shape: [`Conn::call`] takes an op name and its rpc arguments as
//! one JSON object (path arguments included, under their rpc param names) and answers an [`Outcome`].
//! [`Conn::authenticate`] attaches a session; a WebSocket answers it by (re)connecting, because its
//! bearer binds at the upgrade.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use edge::{ClientPlaneClient, DevCA, TrustAnchor};
use futures::stream::{SplitSink, SplitStream};
use futures::{SinkExt, StreamExt};
use opscatalog::{OpInfo, OPERATIONS};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{HeaderName, HeaderValue, AUTHORIZATION};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::stats::{FrontCounters, Stats};

pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// The client API key `--api-key` defaults to: the dev stack's seeded client key.
pub const DEFAULT_API_KEY: &str = "dev-key-client";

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
    WsClosed(String),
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
    /// The session a `createGuest` or `refresh` body carries.
    pub fn from_body(body: &Value) -> Option<Session> {
        Some(Session {
            token: body.get("token")?.as_str()?.to_string(),
            refresh_token: body.get("refresh_token")?.as_str()?.to_string(),
            access_expires_in_secs: body.get("access_expires_in_secs")?.as_i64()?,
        })
    }

    /// How long after it was minted the session is refreshed: 80% of the access token's lifetime.
    pub fn refresh_after(&self) -> Duration {
        Duration::from_millis(
            u64::try_from(self.access_expires_in_secs)
                .unwrap_or(0)
                .saturating_mul(800),
        )
    }
}

/// One user's session over the run: its current tokens and when to refresh them.
pub struct SessionKeeper {
    session: Session,
    refresh_at: Instant,
}

impl SessionKeeper {
    pub fn new(session: Session, now: Instant) -> SessionKeeper {
        let refresh_at = now + session.refresh_after();
        SessionKeeper { session, refresh_at }
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn refresh_at(&self) -> Instant {
        self.refresh_at
    }

    pub fn due(&self, now: Instant) -> bool {
        now >= self.refresh_at && !self.session.refresh_token.is_empty()
    }

    // A refresh token is single-use: presented again outside the server's grace window it revokes
    // the whole token family, so it leaves the keeper before the call, whatever the call answers.
    pub fn take_refresh_token(&mut self) -> Option<String> {
        let token = std::mem::take(&mut self.session.refresh_token);
        (!token.is_empty()).then_some(token)
    }

    pub fn rotate(&mut self, next: Session, now: Instant) {
        *self = SessionKeeper::new(next, now);
    }
}

pub struct FrontsConfig {
    pub http_base: String,
    pub quic_addr: String,
    pub server_name: String,
    pub ca: Option<PathBuf>,
    pub api_key: String,
}

pub struct Fronts {
    http: reqwest::Client,
    http_base: Arc<str>,
    api_key: Arc<str>,
    quic: Option<Arc<QuicTarget>>,
    ws_url: Option<Arc<str>>,
    stats: Arc<Stats>,
}

struct QuicTarget {
    api_key: Arc<str>,
    addr: String,
    server_name: String,
    trust: TrustAnchor,
}

impl Fronts {
    pub fn new(config: &FrontsConfig, used: &[Front], stats: Arc<Stats>) -> Result<Fronts, String> {
        HeaderValue::from_str(&config.api_key)
            .map_err(|_| format!("loadgen: --api-key {:?} is not a valid header value", config.api_key))?;
        let api_key: Arc<str> = Arc::from(config.api_key.as_str());
        let http = reqwest::Client::builder()
            .build()
            .map_err(|err| format!("loadgen: build HTTP client: {err}"))?;
        let http_base: Arc<str> = Arc::from(config.http_base.trim_end_matches('/'));
        let quic = if used.contains(&Front::Quic) {
            let trust = match &config.ca {
                Some(ca) => DevCA::load_cert_only(&ca.to_string_lossy())
                    .map_err(|err| format!("loadgen: load --ca {}: {err}", ca.display()))?,
                None => TrustAnchor::system_roots(),
            };
            Some(Arc::new(QuicTarget {
                api_key: Arc::clone(&api_key),
                addr: config.quic_addr.clone(),
                server_name: config.server_name.clone(),
                trust,
            }))
        } else {
            None
        };
        let ws_url = if used.contains(&Front::Ws) {
            Some(Arc::from(ws_url(&http_base)?))
        } else {
            None
        };
        Ok(Fronts {
            http,
            http_base,
            api_key,
            quic,
            ws_url,
            stats,
        })
    }

    pub fn stats(&self) -> &Arc<Stats> {
        &self.stats
    }

    pub fn http_conn(&self) -> HttpConn {
        HttpConn {
            client: self.http.clone(),
            base: Arc::clone(&self.http_base),
            api_key: Arc::clone(&self.api_key),
            token: None,
        }
    }

    /// A QUIC user dials here; a WS user connects when [`Conn::authenticate`] gives it a bearer.
    pub async fn open(&self, front: Front) -> Result<Conn, Failure> {
        match front {
            Front::Http => Ok(Conn::Http(self.http_conn())),
            Front::Quic => {
                let target = Arc::clone(
                    self.quic
                        .as_ref()
                        .expect("loadgen: Fronts::new loads the QUIC target of a run that uses it"),
                );
                let client = dial_quic(&target, self.stats.front(Front::Quic), Dial::Open).await?;
                Ok(Conn::Quic(QuicConn {
                    target,
                    client: Some(client),
                    token: None,
                    stats: Arc::clone(&self.stats),
                }))
            }
            Front::Ws => {
                let url = Arc::clone(
                    self.ws_url
                        .as_ref()
                        .expect("loadgen: Fronts::new derives the WS url of a run that uses it"),
                );
                Ok(Conn::Ws(WsConn::new(
                    url,
                    Arc::clone(&self.api_key),
                    Arc::clone(&self.stats),
                )))
            }
        }
    }
}

/// The `/push` url on the HTTP front door. The WS front is built without TLS, so an `https` base is
/// refused rather than dialed in the clear.
pub fn ws_url(http_base: &str) -> Result<String, String> {
    match http_base.strip_prefix("http://") {
        Some(rest) => Ok(format!("ws://{}/push", rest.trim_end_matches('/'))),
        None => Err(format!(
            "loadgen: the WS front needs an http:// --http-base (no TLS is built in), got {http_base:?}"
        )),
    }
}

/// One user's handle on its front.
pub enum Conn {
    Http(HttpConn),
    Quic(QuicConn),
    Ws(WsConn),
}

impl Conn {
    pub fn front(&self) -> Front {
        match self {
            Conn::Http(_) => Front::Http,
            Conn::Quic(_) => Front::Quic,
            Conn::Ws(_) => Front::Ws,
        }
    }

    /// Makes `session` the bearer of every later call. HTTP and QUIC stamp it per call; a WS socket
    /// binds it at the upgrade, so this (re)connects and can fail.
    pub async fn authenticate(&mut self, session: &Session) -> Result<(), Failure> {
        match self {
            Conn::Http(conn) => {
                conn.token = Some(session.token.clone());
                Ok(())
            }
            Conn::Quic(conn) => {
                conn.token = Some(session.token.clone());
                Ok(())
            }
            Conn::Ws(conn) => conn.bind(&session.token).await,
        }
    }

    /// The close that ended a WS socket, or refused its handshake, for good; `None` while it is open,
    /// reconnectable, or not WS.
    pub fn final_close(&self) -> Option<WsClose> {
        match self {
            Conn::Ws(conn) => conn.final_close(),
            Conn::Http(_) | Conn::Quic(_) => None,
        }
    }

    // No retries: a retry would hide the latency and the failure this run exists to measure.
    pub async fn call(&mut self, op: &'static str, body: Value) -> Outcome {
        let call = async {
            match self {
                Conn::Http(conn) => conn.call(op, body).await,
                Conn::Quic(conn) => conn.call(op, body).await,
                Conn::Ws(conn) => conn.call(op, body).await,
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
    api_key: Arc<str>,
    token: Option<String>,
}

impl HttpConn {
    async fn call(&self, op: &'static str, mut body: Value) -> Outcome {
        let row = route(op);
        let path = fill_path(row, &mut body);
        let method = Method::from_bytes(row.verb.as_bytes())
            .unwrap_or_else(|_| panic!("loadgen: {op} has an invalid verb {:?}", row.verb));
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.base))
            .header("X-Api-Key", &*self.api_key);
        if row.auth == "user" {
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

pub struct QuicConn {
    target: Arc<QuicTarget>,
    client: Option<ClientPlaneClient>,
    token: Option<String>,
    stats: Arc<Stats>,
}

impl QuicConn {
    async fn call(&mut self, op: &'static str, body: Value) -> Outcome {
        if self.client.is_none() {
            match dial_quic(&self.target, self.stats.front(Front::Quic), Dial::Redial).await {
                Ok(client) => self.client = Some(client),
                Err(failure) => return Outcome::Failed(failure),
            }
        }
        let client = self.client.as_ref().expect("loadgen: the QUIC client was dialed above");
        let token = if route(op).auth == "user" {
            self.token.as_deref()
        } else {
            None
        };
        match client
            .call(op, token, Some(&*self.target.api_key), &invoke_payload(body))
            .await
        {
            Ok(bytes) => classify_envelope_bytes(&bytes),
            Err(err) => {
                if matches!(err, edge::Error::Connection(_)) {
                    self.client = None;
                }
                Outcome::Failed(classify_quic_error(&err))
            }
        }
    }
}

/// Why a front dials, which decides the counter a success adds to and whether a failure is left to
/// the call that dialed to record as its outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dial {
    Open,
    Rebind,
    AfterClose,
    Redial,
}

impl Dial {
    fn record(self, counters: &FrontCounters, connected: bool) {
        let bump = |counter: &AtomicU64| {
            counter.fetch_add(1, Ordering::Relaxed);
        };
        if !connected {
            if matches!(self, Dial::Open | Dial::Rebind) {
                bump(&counters.connect_failures_outside_calls);
            }
            return;
        }
        bump(&counters.connections);
        match self {
            Dial::Open => {}
            Dial::Rebind => bump(&counters.session_rebinds),
            Dial::AfterClose => bump(&counters.reconnects_after_close),
            Dial::Redial => bump(&counters.redials),
        }
    }
}

async fn dial_quic(target: &QuicTarget, counters: &FrontCounters, dial: Dial) -> Result<ClientPlaneClient, Failure> {
    let dialed = async {
        let addrs = tokio::net::lookup_host(target.addr.as_str()).await.ok()?;
        for addr in addrs {
            if let Ok(client) = ClientPlaneClient::dial(addr, &target.server_name, &target.trust).await {
                return Some(client);
            }
        }
        None
    };
    let client = dialed.await;
    dial.record(counters, client.is_some());
    client.ok_or(Failure::ConnectFailed)
}

/// The rpc arguments as the user envelope carries them: an op without arguments sends `{}`.
pub fn invoke_payload(body: Value) -> Vec<u8> {
    if body.is_null() {
        return b"{}".to_vec();
    }
    serde_json::to_vec(&body).expect("loadgen: a JSON value always serializes")
}

/// The user envelope `{status, err, value}` a QUIC call answers and a WS `result` frame carries
/// verbatim. Success is `status == "Ok"`; a rate-limit refusal is `Unavailable` naming the limit.
pub fn classify_envelope(mut envelope: Value) -> Outcome {
    match envelope.get("status").and_then(Value::as_str) {
        None => return Outcome::Failed(Failure::Transport),
        Some("Ok") => {}
        Some(status) => {
            let err = envelope.get("err").and_then(Value::as_str).unwrap_or("");
            if status == "Unavailable" && err.contains("rate limit") {
                return Outcome::Failed(Failure::RateLimited);
            }
            return Outcome::Failed(Failure::Domain(status.to_string()));
        }
    }
    Outcome::Ok(envelope.get_mut("value").map_or(Value::Null, Value::take))
}

pub fn classify_envelope_bytes(bytes: &[u8]) -> Outcome {
    match serde_json::from_slice::<Value>(bytes) {
        Ok(envelope) => classify_envelope(envelope),
        Err(_) => Outcome::Failed(Failure::Transport),
    }
}

pub fn classify_quic_error(err: &edge::Error) -> Failure {
    match err {
        edge::Error::Remote(message) if message.contains("rate limit") => Failure::RateLimited,
        _ => Failure::Transport,
    }
}

type WsSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// How a socket ended: the typed close's `code` and `retryable`, or the RFC 6455 close code when
/// the server sent no typed close. A protocol close frame without a typed close is final; a socket
/// that dropped without any close frame (`1006`) is retryable, so
/// the user's next call redials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsClose {
    pub code: String,
    pub retryable: bool,
}

impl WsClose {
    pub fn failure(&self) -> Failure {
        Failure::WsClosed(self.code.clone())
    }
}

/// One server frame, as the WS front reads it.
#[derive(Debug, PartialEq)]
pub enum Frame {
    Ack,
    Result { id: i64, outcome: Outcome },
    Push,
    Close(WsClose),
    Other,
}

#[derive(Deserialize)]
struct FrameTag<'a> {
    #[serde(rename = "type")]
    kind: Option<&'a str>,
}

#[derive(Deserialize)]
struct ResultFrame {
    id: Option<i64>,
    response: Option<Value>,
}

pub fn parse_frame(text: &str) -> Frame {
    let Ok(tag) = serde_json::from_str::<FrameTag<'_>>(text) else {
        return Frame::Other;
    };
    match tag.kind {
        Some("ack") => Frame::Ack,
        Some("message") => Frame::Push,
        Some("result") => match serde_json::from_str::<ResultFrame>(text) {
            Ok(ResultFrame { id: Some(id), response }) => Frame::Result {
                id,
                outcome: response.map_or(Outcome::Failed(Failure::Transport), classify_envelope),
            },
            Ok(ResultFrame { id: None, .. }) | Err(_) => Frame::Other,
        },
        Some("close") => match serde_json::from_str::<Value>(text) {
            Ok(frame) => Frame::Close(WsClose {
                code: frame
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                retryable: frame.get("retryable").and_then(Value::as_bool).unwrap_or(false),
            }),
            Err(_) => Frame::Other,
        },
        _ => Frame::Other,
    }
}

/// The invokes in flight on one socket, by id, and how the socket ended. The server answers invokes
/// in completion order, so a result is matched by its id, never by arrival order.
#[derive(Default)]
pub struct Pending {
    state: Mutex<PendingState>,
}

#[derive(Default)]
struct PendingState {
    waiters: HashMap<i64, oneshot::Sender<Outcome>>,
    closed: Option<WsClose>,
}

impl Pending {
    fn lock(&self) -> std::sync::MutexGuard<'_, PendingState> {
        self.state.lock().expect("loadgen: WS pending map poisoned")
    }

    /// The receiver of invoke `id`'s outcome; the close instead when the socket already ended.
    pub fn register(&self, id: i64) -> Result<oneshot::Receiver<Outcome>, WsClose> {
        let mut state = self.lock();
        if let Some(close) = &state.closed {
            return Err(close.clone());
        }
        let (tx, rx) = oneshot::channel();
        state.waiters.insert(id, tx);
        Ok(rx)
    }

    pub fn forget(&self, id: i64) {
        self.lock().waiters.remove(&id);
    }

    /// Routes one server frame: a result to its waiter, a typed close to [`Pending::close`].
    /// `true` when the frame was a push.
    pub fn dispatch(&self, text: &str) -> bool {
        match parse_frame(text) {
            Frame::Result { id, outcome } => {
                let waiter = self.lock().waiters.remove(&id);
                if let Some(waiter) = waiter {
                    let _ = waiter.send(outcome);
                }
                false
            }
            Frame::Close(close) => {
                self.close(close);
                false
            }
            Frame::Push => true,
            Frame::Ack | Frame::Other => false,
        }
    }

    /// Ends the socket. The first close wins, so the protocol close frame that follows a typed close
    /// does not overwrite it. Every waiter is dropped and its call reads the close.
    pub fn close(&self, close: WsClose) {
        let mut state = self.lock();
        if state.closed.is_none() {
            state.closed = Some(close);
        }
        state.waiters.clear();
    }

    pub fn closed(&self) -> Option<WsClose> {
        self.lock().closed.clone()
    }
}

pub struct WsConn {
    url: Arc<str>,
    api_key: Arc<str>,
    stats: Arc<Stats>,
    token: Option<String>,
    link: Option<WsLink>,
    // The non-retryable close a handshake got instead of its ack: no socket is left to carry it.
    refused: Option<WsClose>,
    next_id: i64,
}

struct WsLink {
    sink: SplitSink<WsSocket, Message>,
    pending: Arc<Pending>,
    reader: JoinHandle<()>,
}

impl Drop for WsLink {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

struct Waiting {
    pending: Arc<Pending>,
    id: i64,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.pending.forget(self.id);
    }
}

impl WsConn {
    fn new(url: Arc<str>, api_key: Arc<str>, stats: Arc<Stats>) -> WsConn {
        WsConn {
            url,
            api_key,
            stats,
            token: None,
            link: None,
            refused: None,
            next_id: 1,
        }
    }

    async fn bind(&mut self, token: &str) -> Result<(), Failure> {
        if let Some(close) = &self.refused {
            return Err(close.failure());
        }
        let dial = if self.token.is_some() { Dial::Rebind } else { Dial::Open };
        self.token = Some(token.to_string());
        self.connect(dial).await
    }

    fn final_close(&self) -> Option<WsClose> {
        if let Some(close) = &self.refused {
            return Some(close.clone());
        }
        self.link.as_ref()?.pending.closed().filter(|close| !close.retryable)
    }

    async fn connect(&mut self, dial: Dial) -> Result<(), Failure> {
        if let Some(mut old) = self.link.take() {
            let _ = tokio::time::timeout(Duration::from_secs(1), old.sink.close()).await;
        }
        let token = self
            .token
            .clone()
            .expect("loadgen: a WS socket connects only with a bearer");
        let opened = match tokio::time::timeout(CALL_TIMEOUT, open_ws(&self.url, &self.api_key, &token)).await {
            Ok(opened) => opened,
            Err(_) => Err(Unopened::Failed(Failure::Timeout)),
        };
        dial.record(self.stats.front(Front::Ws), opened.is_ok());
        match opened {
            Ok((sink, stream)) => {
                let pending = Arc::new(Pending::default());
                let reader = tokio::spawn(read_frames(stream, Arc::clone(&pending), Arc::clone(&self.stats)));
                self.link = Some(WsLink { sink, pending, reader });
                Ok(())
            }
            Err(Unopened::Failed(failure)) => Err(failure),
            Err(Unopened::Closed(close)) => {
                let failure = close.failure();
                if !close.retryable {
                    self.refused = Some(close);
                }
                Err(failure)
            }
        }
    }

    async fn call(&mut self, op: &'static str, body: Value) -> Outcome {
        if let Some(close) = self.final_close() {
            return Outcome::Failed(close.failure());
        }
        let closed = self.link.as_ref().map(|link| link.pending.closed());
        match closed {
            Some(None) => {}
            Some(Some(_)) | None => {
                if self.token.is_none() {
                    return Outcome::Failed(Failure::ConnectFailed);
                }
                let dial = if closed.is_some() {
                    Dial::AfterClose
                } else {
                    Dial::Redial
                };
                if let Err(failure) = self.connect(dial).await {
                    return Outcome::Failed(failure);
                }
            }
        }
        let link = self.link.as_mut().expect("loadgen: the WS socket is connected above");
        let pending = Arc::clone(&link.pending);
        let id = self.next_id;
        self.next_id += 1;
        let receiver = match pending.register(id) {
            Ok(receiver) => receiver,
            Err(close) => return Outcome::Failed(close.failure()),
        };
        let _waiting = Waiting {
            pending: Arc::clone(&pending),
            id,
        };
        let payload = if body.is_null() { json!({}) } else { body };
        let frame = json!({"type": "invoke", "id": id, "method": op, "payload": payload}).to_string();
        if link.sink.send(Message::Text(frame.into())).await.is_err() {
            return Outcome::Failed(pending.closed().map_or(Failure::Transport, |close| close.failure()));
        }
        match receiver.await {
            Ok(outcome) => outcome,
            Err(_) => Outcome::Failed(pending.closed().map_or(Failure::Transport, |close| close.failure())),
        }
    }
}

/// How a `/push` upgrade ended without its ack: a dial that failed, or the server's close.
enum Unopened {
    Failed(Failure),
    Closed(WsClose),
}

async fn open_ws(
    url: &str,
    api_key: &str,
    token: &str,
) -> Result<(SplitSink<WsSocket, Message>, SplitStream<WsSocket>), Unopened> {
    let mut request = url
        .into_client_request()
        .map_err(|_| Unopened::Failed(Failure::ConnectFailed))?;
    let bearer =
        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| Unopened::Failed(Failure::ConnectFailed))?;
    request.headers_mut().insert(AUTHORIZATION, bearer);
    let api_key = HeaderValue::from_str(api_key).map_err(|_| Unopened::Failed(Failure::ConnectFailed))?;
    request
        .headers_mut()
        .insert(HeaderName::from_static("x-api-key"), api_key);
    let (socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(|_| Unopened::Failed(Failure::ConnectFailed))?;
    let (sink, mut stream) = socket.split();
    loop {
        let text = match stream.next().await {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(Message::Binary(bytes))) => String::from_utf8_lossy(&bytes).into_owned().into(),
            // As on an open socket (read_frames), a protocol close without a typed one is final.
            Some(Ok(Message::Close(frame))) => {
                return Err(Unopened::Closed(WsClose {
                    code: protocol_close(frame.as_ref()),
                    retryable: false,
                }));
            }
            Some(Ok(_)) => continue,
            Some(Err(_)) | None => return Err(Unopened::Failed(Failure::ConnectFailed)),
        };
        match parse_frame(&text) {
            Frame::Ack => return Ok((sink, stream)),
            Frame::Close(close) => return Err(Unopened::Closed(close)),
            Frame::Result { .. } | Frame::Push | Frame::Other => {}
        }
    }
}

fn protocol_close(frame: Option<&tokio_tungstenite::tungstenite::protocol::CloseFrame>) -> String {
    frame.map_or_else(|| "1005".to_string(), |frame| u16::from(frame.code).to_string())
}

async fn read_frames(mut stream: SplitStream<WsSocket>, pending: Arc<Pending>, stats: Arc<Stats>) {
    loop {
        let text = match stream.next().await {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(Message::Binary(bytes))) => String::from_utf8_lossy(&bytes).into_owned().into(),
            Some(Ok(Message::Close(frame))) => {
                pending.close(WsClose {
                    code: protocol_close(frame.as_ref()),
                    retryable: false,
                });
                return;
            }
            Some(Ok(_)) => continue,
            Some(Err(_)) | None => {
                pending.close(WsClose {
                    code: "1006".to_string(),
                    retryable: true,
                });
                return;
            }
        };
        if pending.dispatch(&text) {
            stats.front(Front::Ws).push_messages.fetch_add(1, Ordering::Relaxed);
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

/// Fills each `{wildcard}` of `row.path` from the body field of the rpc param
/// [`OpInfo::path_args`] maps to it and removes that field from the body. A wildcard without a
/// mapping or a body without the field is a programming error.
pub fn fill_path(row: &OpInfo, body: &mut Value) -> String {
    let (op, template) = (row.method, row.path);
    let mut path = String::with_capacity(template.len() + 32);
    for segment in template.split('/').skip(1) {
        path.push('/');
        match segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            Some(wildcard) => {
                let field = row
                    .path_args
                    .iter()
                    .find(|(_, w)| *w == wildcard)
                    .map(|(param, _)| *param)
                    .unwrap_or_else(|| panic!("loadgen: {op} {template}: no path_args entry for {{{wildcard}}}"));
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
