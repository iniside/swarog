//! `GET /push` — the WebSocket transport half of the push hub: the upgrade, the
//! credential handshake, the per-connection registry and the per-connection task.
//!
//! It owns SOCKETS and their addressing, not the hub model (`core/push` owns
//! `ConnId`/`Target`/`Message`). What lives here is everything that would otherwise be
//! spread across an accept path: the aggregate bounds, the one place a connection is
//! inserted and removed, the task that reads/writes one socket, and — through
//! [`LocalSink`] — the resolution of a `push::Target` against the connections this
//! process owns.
//!
//! **Auth happens AFTER the upgrade, deliberately.** A browser cannot set headers on a
//! WebSocket dial, so a bearer must also be accepted as the first frame; and a credential
//! refusal must be a typed close the client can act on (`retryable`) rather than an HTTP
//! status it never sees. Credentials are read from `Authorization`/`X-Api-Key` when present and
//! from that first frame otherwise — NEVER from the query string, which lands in access
//! logs, proxy history and browser history.
//!
//! **The aggregate caps are taken BEFORE the upgrade** ([`PushHub::accept`]) so an
//! unauthenticated socket cannot sit in the handshake for free: a connection occupies its
//! slot from the accept to the moment its [`Slot`] guard drops, whether it ever
//! authenticated or not. A cap refusal is therefore an HTTP 503 before the upgrade, not a
//! typed close.

// Read only by the cfg(test) module below: `push_ws_tests.rs` names it through
// `use super::*`.
#[cfg(test)]
use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
// Read only by the cfg(test) module below: `push_ws_tests.rs` decodes frames through
// `use super::*`.
#[cfg(test)]
use base64::Engine;
use futures::FutureExt;
use ipnet::IpNet;
use push::{ConnId, Message, Target};
use opsapi::Status;
use tokio::sync::{mpsc, oneshot, Semaphore};
// Read only by the cfg(test) module below: `push_ws_tests.rs` names it in a helper's
// return type through `use super::*`, and the `Outbound`/`Reply` variants that carry it
// moved to `queue.rs`.
#[cfg(test)]
use tokio::sync::OwnedSemaphorePermit;
use tokio::task::JoinSet;

// `AdmissionDenial`/`KeyDenial` are read only by the cfg(test) module below:
// `push_ws_tests.rs` reaches them through `use super::*`, and the code that named
// them moved to `frame.rs`.
#[cfg(test)]
use crate::AdmissionDenial;
use crate::keys::KeyCheck;
#[cfg(test)]
use crate::keys::KeyDenial;
use crate::{front_envelope, FrontDoor};

mod frame;
mod hub;
mod limits;
mod queue;

// The frame protocol, re-bound for this module and, through `use super::*`, for
// `push_ws_tests.rs`. `InvokeFrame` is deliberately NOT bound: nothing names it (it is
// only `parse_invoke`'s inferred return type), so a binding for it would be an
// `unused_imports` warning in every build; it stays reachable as `frame::InvokeFrame`
// from inside this module's subtree.
use frame::{
    ClientFrame, CloseCode, Kind, ServerFrame, close_for, is_frame_too_large, parse_hello,
    parse_invoke, result_frame,
};

// The fan-out registry, re-bound for this module and, through `use super::*`, for
// `push_ws_tests.rs`. `PushHub` is `pub(crate) use`, not a private `use`, because
// `limits.rs` and `queue.rs` carry intra-doc links to `crate::push_ws::PushHub::shutdown`,
// `::announce` and `::deliver` in files this step may not edit. `Bound`, `Origin` and
// `HubState` are deliberately NOT bound: nothing names them (the tests read `bind`'s fields
// through an inferred type and reach `HubState`'s through `hub.state`), so a binding would be
// an `unused_imports` warning in every build; they stay reachable as `hub::Bound`,
// `hub::Origin` and `hub::HubState` from inside this module's subtree. `Conn` and `hub_of`
// are private to `hub.rs` and have no reader outside it.
pub(crate) use hub::PushHub;
use hub::{AcceptError, Slot};

// Read only by the cfg(test) module below: `push_ws_tests.rs` reaches it through
// `use super::*` and advances tokio time past it.
#[cfg(test)]
use hub::ORIGIN_IDLE_EVICT;

pub use limits::PushLimits;
pub use limits::{MAX_GROUP_NAME_BYTES, MAX_INVOKE_METHOD_BYTES};
use limits::MAX_VERBS_PER_INTERVAL;
// Read only by the cfg(test) module below: `push_ws_tests.rs` reaches these through
// `use super::*`, and the code that names them moved to `limits.rs` with them (and, for
// `MAX_HUBS_PER_CONN`, to `queue.rs`).
#[cfg(test)]
use limits::{
    HANDSHAKE_MS, INBOUND_BURST, INBOUND_RPS, INVOKE_IP_BURST, INVOKE_IP_RPS,
    INVOKE_MAX_IN_FLIGHT, INVOKE_TIMEOUT_MS, LIVENESS_MS, MAX_CONNECTIONS, MAX_FRAME_BYTES,
    MAX_GROUPS_PER_CONN, MAX_HUBS_PER_CONN, MAX_PAYLOAD_BYTES, MAX_PER_IP, MAX_PER_PLAYER,
    MAX_STALE_MS, PRESENCE, PRESENCE_TOPIC, PUSH_STOP_GRACE, QUEUE_DEPTH, REVERIFY_MS,
    TRUSTED_PROXIES, WRITE_MS,
};

// The per-connection queue, re-bound for this module and, through `use super::*`, for
// `push_ws_tests.rs`. `DROPS`, `Drops` and `QueueState` are deliberately NOT bound:
// `DROPS`'s only reader moved to `queue.rs` with it, and the other two are named from
// `queue.rs` alone, so a binding for any of them would be an `unused_imports` warning in
// every build; they stay reachable as `queue::DROPS`, `queue::Drops` and
// `queue::QueueState` from inside this module's subtree.
use queue::{ConnQueue, InboundBucket, Outbound, Reply, STALE};

// ---------------------------------------------------------------------------
// The sink
// ---------------------------------------------------------------------------

/// This process's [`push::Sink`]: it answers a [`Target`] from the connections the front
/// door owns, which is what makes the monolith need no backplane at all.
///
/// Contributed to `push::SINK_SLOT` by `Gateway::init` and installed by `app::run` after
/// Build, so `ctx.push()` in a gateway-hosting process resolves locally while a process
/// without a front door answers `push::Error::NoSink` until a backplane sender is wired
/// into it.
pub(crate) struct LocalSink {
    hub: Arc<PushHub>,
}

impl LocalSink {
    pub(crate) fn new(hub: Arc<PushHub>) -> LocalSink {
        LocalSink { hub }
    }
}

impl push::Sink for LocalSink {
    /// Awaits nothing and performs no I/O (see [`PushHub::deliver`]). What the caller's
    /// thread does pay is one frame allocation plus, per addressed connection, a refcount
    /// bump and one uncontended-in-practice queue mutex; a payload over
    /// [`MAX_PAYLOAD_BYTES`](crate::push_ws::limits::MAX_PAYLOAD_BYTES) is refused before any
    /// of it.
    ///
    /// The count is connections the frame was ENQUEUED to. A socket that dies before its
    /// queue drains, or whose lane later evicts the frame under a newer one, is still
    /// counted — which is as much as any best-effort sink can honestly claim.
    fn send(&self, target: &Target, msg: &Message) -> Result<push::Delivered, push::Error> {
        Ok(push::Delivered::Local(self.hub.deliver(target, msg)))
    }
}

// ---------------------------------------------------------------------------
// The inbound backplane face
// ---------------------------------------------------------------------------

/// The wire method a backplane batch arrives as.
///
/// `core/remote`'s sender declares the SAME string in its own constant; nothing links the
/// two, so a rename on either side answers `edge::Error::UnknownMethod` on every batch —
/// a total push outage that looks exactly like every front being down and fails no boot.
const DELIVER_METHOD: &str = "push.deliver";

/// The registration `Gateway::init` contributes to `edge::EDGE_SLOT`, unconditionally.
///
/// `app::run` applies it only where the process serves an internal edge, so the monolith —
/// whose producers reach these same sockets through [`LocalSink`] — never installs it, and
/// this module never learns which topology it is in.
pub(crate) fn deliver_registration(hub: Arc<PushHub>) -> edge::EdgeReg {
    edge::EdgeReg::new(move |server: &mut edge::Server| {
        let handler: edge::Handler = Arc::new(move |req: Vec<u8>| {
            let hub = hub.clone();
            Box::pin(async move { deliver_batch(&hub, &req) })
        });
        server.handle(DELIVER_METHOD, handler);
    })
}

/// Replays one encoded batch into the local hub in order, unless a newer batch from the
/// same producer has already been applied, in which case the whole batch is dropped.
///
/// A message addressed to nobody on this front is a normal `0`, not a failure: every front
/// receives every batch and filters locally, which is what keeps the design neutral to how
/// many fronts the fleet runs.
fn deliver_batch(hub: &PushHub, req: &[u8]) -> edge::HandlerResult {
    let batch = push::decode_batch(req)?;
    let origin = hub.origin(batch.producer);
    // Held across every enqueue: releasing it between the seq check and the enqueue would
    // let a newer batch enqueue in between, which is the inversion this gate exists to stop.
    let mut origin = origin.lock().unwrap_or_else(|e| e.into_inner());
    if batch.seq <= origin.hw {
        STALE.record("stale backplane batch (late after a newer one)");
        return Ok(Vec::new());
    }
    origin.hw = batch.seq;
    origin.last_seen = tokio::time::Instant::now();
    for envelope in &batch.envelopes {
        hub.deliver(&envelope.target, &envelope.msg);
    }
    Ok(Vec::new())
}

// ---------------------------------------------------------------------------
// The route
// ---------------------------------------------------------------------------

/// `GET /push`: resolves the client address, takes a connection slot, and upgrades.
///
/// The caps are enforced HERE, before the upgrade, so an unauthenticated socket cannot
/// occupy the process for free; the credential check runs after it, in the connection
/// task, because a refusal must reach the client as a typed close.
pub(crate) async fn upgrade(
    front: Arc<FrontDoor>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let hub = front.push_hub();
    let limits = hub.limits().clone();
    let ip = client_ip(&headers, peer.map(|c| c.0), &limits.trusted_proxies);
    let (slot, wake) = match hub.accept(ip) {
        Ok(accepted) => accepted,
        Err(AcceptError::Closing) => {
            return (StatusCode::SERVICE_UNAVAILABLE, "push is shutting down").into_response()
        }
        Err(AcceptError::Full) | Err(AcceptError::IpFull) => {
            return (StatusCode::SERVICE_UNAVAILABLE, CloseCode::Capacity.reason())
                .into_response()
        }
    };

    let bearer = crate::bearer(&headers);
    let api_key = crate::api_key_header(&headers);
    ws.max_message_size(limits.max_frame_bytes)
        .max_frame_size(limits.max_frame_bytes)
        .on_upgrade(move |socket| async move {
            // `on_upgrade` spawns a DETACHED task and drops its `JoinHandle`, so the task
            // below — not this one — is the connection, and its abort handle is what
            // `shutdown` can act on. The handle is delivered through a oneshot the task
            // awaits FIRST, so it is attached before the connection reads a frame; a
            // shutdown that races the spawn still sees it, because `shutdown` collects the
            // handles after its grace rather than up front.
            let (abort_tx, abort_rx) = oneshot::channel();
            let task = tokio::spawn(async move {
                let Ok(abort) = abort_rx.await else { return };
                slot.hub.attach_abort(slot.id, abort);
                run(front, slot, wake, socket, bearer, api_key).await;
            });
            let _ = abort_tx.send(task.abort_handle());
            let _ = task.await;
        })
}

/// Resolves the connection's client address for the per-IP cap: the direct peer, or the
/// forwarded address ONLY when that peer is a trusted proxy (`httpmw::client_ip`, the
/// same walk the app-level rate limiter runs).
///
/// A missing `ConnectInfo` (a test harness calling the router directly) collapses every
/// such connection into one bucket rather than exempting them from the cap.
fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>, trusted: &[IpNet]) -> IpAddr {
    let remote = peer.map(|p| p.ip()).unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    httpmw::client_ip(
        remote,
        headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()),
        headers.get("x-real-ip").and_then(|v| v.to_str().ok()),
        trusted,
    )
}

// ---------------------------------------------------------------------------
// The connection task
// ---------------------------------------------------------------------------

async fn run(
    front: Arc<FrontDoor>,
    slot: Slot,
    mut wake: mpsc::Receiver<()>,
    mut socket: WebSocket,
    header_bearer: Option<String>,
    header_api_key: Option<String>,
) {
    let limits = slot.hub.limits().clone();

    let creds = match handshake(
        &mut socket,
        &slot,
        &mut wake,
        header_bearer,
        header_api_key,
        limits.handshake_grace,
    )
    .await
    {
        Ok(creds) => creds,
        Err(Some(code)) => return write_close(&mut socket, code, limits.write_deadline).await,
        Err(None) => return,
    };

    let identity = match front
        .admit(
            creds.api_key.as_deref(),
            creds.bearer.as_deref(),
            opsapi::AuthReq::Player,
            // Presence and validity only: a fixed route has no wire method to match a
            // policy against.
            KeyCheck::PresenceOnly,
        )
        .await
    {
        Ok(identity) => identity,
        Err(denial) => {
            return write_close(&mut socket, close_for(&denial), limits.write_deadline).await
        }
    };
    // Admitted against `AuthReq::Player`, which denies a missing bearer and resolves an
    // identity only from a verified session, so both are `Some` here.
    let (Some(player), Some(bearer)) = (identity.player_id().map(str::to_string), creds.bearer)
    else {
        return write_close(&mut socket, CloseCode::Unauthorized, limits.write_deadline).await;
    };

    let bound = slot.hub.bind(slot.id, &player);
    let first = bound.as_ref().is_some_and(|bound| bound.first);
    if let Some(evicted) = bound.and_then(|bound| bound.evicted) {
        evicted.close(CloseCode::Replaced);
    }
    enqueue_ack(&slot.queue, slot.id);

    // `first` was decided inside `bind`, under the guard that pushed this connection onto
    // the player's deque; announcing here, with that guard gone, is the emission only.
    if first {
        slot.hub.announce(&player, true);
    }

    // The matching offline announcement belongs to `Slot::drop`, which runs when this
    // returns — and on the paths this never returns from.
    let inbound = Inbound::new(front, &slot, bearer, creds.api_key, &limits);
    serve(inbound, &mut wake, &mut socket, &player).await;
}

/// Queues the handshake ack on the reply lane, so no event backlog can evict or delay it.
fn enqueue_ack(queue: &ConnQueue, id: ConnId) -> bool {
    queue.push_reply(Reply::Frame(Arc::from(
        serde_json::to_string(&ServerFrame::Ack { connection_id: id })
            .expect("ack serialization cannot fail"),
    )))
}

struct Credentials {
    bearer: Option<String>,
    api_key: Option<String>,
}

/// Collects the credentials: the headers when a client could set them, otherwise the
/// first frame, within `grace`.
///
/// `Err(None)` means the peer is already gone and there is nothing to write back.
async fn handshake(
    socket: &mut WebSocket,
    slot: &Slot,
    wake: &mut mpsc::Receiver<()>,
    header_bearer: Option<String>,
    header_api_key: Option<String>,
    grace: Duration,
) -> Result<Credentials, Option<CloseCode>> {
    if header_bearer.is_some() && header_api_key.is_some() {
        return Ok(Credentials {
            bearer: header_bearer,
            api_key: header_api_key,
        });
    }
    let wait = async {
        loop {
            tokio::select! {
                // A shutdown reaches an unauthenticated socket the same way it reaches a
                // live one — through its queue — so a handshake in flight cannot outlive
                // the grace of a stopping process.
                out = slot.queue.recv(wake) => match out {
                    Some(Outbound::Close(code)) => return Err(Some(code)),
                    // `HubState::resolve` never names a connection with no player, so a
                    // frame here would mean the hub addressed an unauthenticated socket —
                    // a routing defect, not a frame to swallow.
                    Some(Outbound::Text(_) | Outbound::Result(..)) => {
                        unreachable!("nothing is queued to a connection before it binds")
                    }
                    // The queue's sender lives in the registry entry this connection still
                    // holds, so this is unreachable; ending is the safe answer either way.
                    None => return Err(None),
                },
                msg = socket.recv() => match msg {
                    None | Some(Err(_)) | Some(Ok(WsMessage::Close(_))) => return Err(None),
                    Some(Ok(WsMessage::Text(text))) => return parse_hello(text.as_bytes()),
                    Some(Ok(WsMessage::Binary(bytes))) => return parse_hello(&bytes),
                    Some(Ok(_)) => continue,
                },
            }
        }
    };
    let hello = match tokio::time::timeout(grace, wait).await {
        Ok(result) => result?,
        Err(_elapsed) => return Err(Some(CloseCode::HandshakeTimeout)),
    };
    Ok(Credentials {
        // A header, when the client could set one, outranks the frame: it is the value
        // the HTTP layer already saw.
        bearer: header_bearer.or(hello.bearer),
        api_key: header_api_key.or(hello.api_key),
    })
}

/// The live connection: outbound frames, inbound frames, invoke completions, and the
/// re-verification tick.
async fn serve(
    mut inbound: Inbound<'_>,
    wake: &mut mpsc::Receiver<()>,
    socket: &mut WebSocket,
    player: &str,
) {
    let slot = inbound.slot;
    let limits = inbound.limits;
    let mut reverify = tokio::time::interval(limits.reverify_interval);
    reverify.tick().await; // the first tick fires immediately; the bearer was just verified
    let mut last_ok = Instant::now();
    let mut last_inbound = tokio::time::Instant::now();
    let mut close: Option<CloseCode> = None;

    loop {
        // Deliberately UNBIASED. A close preempts inside the queue branch already (the
        // queue answers it ahead of any pending frame), while a biased order would let a
        // producer that keeps the queue non-empty starve inbound reads forever.
        tokio::select! {
            out = slot.queue.recv(wake) => match out {
                Some(Outbound::Close(code)) => {
                    close = Some(code);
                    break;
                }
                Some(Outbound::Text(text)) => {
                    let frame = WsMessage::Text(text.to_string());
                    if write(socket, frame, limits.write_deadline).await.is_err() {
                        break;
                    }
                }
                Some(Outbound::Result(text, permit)) => {
                    let frame = WsMessage::Text(text.to_string());
                    let written = write(socket, frame, limits.write_deadline).await;
                    drop(permit);
                    if written.is_err() {
                        break;
                    }
                }
                None => break,
            },
            msg = socket.recv() => {
                if let Some(Ok(_)) = msg {
                    last_inbound = tokio::time::Instant::now();
                }
                match msg {
                    None | Some(Ok(WsMessage::Close(_))) => break,
                    Some(Err(err)) => {
                        if is_frame_too_large(err) {
                            close = Some(CloseCode::FrameTooLarge);
                        }
                        break;
                    }
                    Some(Ok(WsMessage::Text(text))) => {
                        if let Some(code) = inbound.frame(text.as_bytes()) {
                            close = Some(code);
                            break;
                        }
                    }
                    Some(Ok(WsMessage::Binary(bytes))) => {
                        if let Some(code) = inbound.frame(&bytes) {
                            close = Some(code);
                            break;
                        }
                    }
                    // Ping/Pong: axum answers a ping itself; any inbound frame, a pong
                    // included, refreshes `last_inbound` for the liveness check.
                    Some(Ok(_)) => {}
                }
            },
            Some(joined) = inbound.tasks.join_next(), if !inbound.tasks.is_empty() => {
                if let Err(err) = joined {
                    if err.is_panic() {
                        tracing::warn!(conn = %slot.id, "push: invoke task panicked");
                    }
                }
            },
            _ = reverify.tick() => {
                inbound.verbs = MAX_VERBS_PER_INTERVAL;
                if last_inbound.elapsed() > limits.liveness_timeout {
                    close = Some(CloseCode::LivenessTimeout);
                    break;
                }
                if write(socket, WsMessage::Ping(Vec::new()), limits.write_deadline).await.is_err() {
                    break;
                }
                match inbound.front.reverify_push(&inbound.bearer).await {
                    Ok(identity) if identity.player_id() == Some(player) => {
                        last_ok = Instant::now();
                    }
                    // A token that now resolves to a DIFFERENT player is not this
                    // connection's credential any more.
                    Ok(_) => {
                        close = Some(CloseCode::Unauthorized);
                        break;
                    }
                    Err(denial) => match close_for(&denial) {
                        // No verdict was reached: keep the connection, retry on the next
                        // tick, and only give up once it has been stale too long.
                        CloseCode::Unavailable => {
                            if last_ok.elapsed() > limits.max_stale {
                                close = Some(CloseCode::Unavailable);
                                break;
                            }
                        }
                        _ => {
                            close = Some(CloseCode::SessionExpired);
                            break;
                        }
                    },
                }
            }
        }
    }
    if let Some(code) = close {
        write_close(socket, code, limits.write_deadline).await;
    }
}

/// Everything one live connection needs to admit and run its inbound frames.
struct Inbound<'a> {
    front: Arc<FrontDoor>,
    slot: &'a Slot,
    bearer: String,
    api_key: Option<String>,
    limits: &'a PushLimits,
    bucket: InboundBucket,
    verbs: u32,
    in_flight: Arc<Semaphore>,
    /// Dropped with the connection, which aborts every invoke still running.
    tasks: JoinSet<()>,
}

impl<'a> Inbound<'a> {
    fn new(
        front: Arc<FrontDoor>,
        slot: &'a Slot,
        bearer: String,
        api_key: Option<String>,
        limits: &'a PushLimits,
    ) -> Self {
        Inbound {
            front,
            slot,
            bearer,
            api_key,
            limits,
            bucket: InboundBucket::new(limits.inbound_rps, limits.inbound_burst),
            verbs: MAX_VERBS_PER_INTERVAL,
            in_flight: Arc::new(Semaphore::new(
                limits.invoke_max_in_flight.min(Semaphore::MAX_PERMITS),
            )),
            tasks: JoinSet::new(),
        }
    }

    /// Admits one inbound frame. `Some` is the close the connection ends with.
    ///
    /// Every frame is charged to the per-connection bucket before any byte of it is
    /// parsed, so the shared per-IP limiter's lock is reached at most at that rate.
    fn frame(&mut self, bytes: &[u8]) -> Option<CloseCode> {
        if !self.bucket.allow() {
            return None;
        }
        let is_invoke = serde_json::from_slice::<Kind>(bytes)
            .is_ok_and(|kind| kind.kind == "invoke");
        if !is_invoke {
            // Over budget the verb is DROPPED, not fatal: the cost this refuses is the
            // registry lock, and a client that overspends is throttled rather than
            // disconnected.
            if self.verbs > 0 {
                self.verbs -= 1;
                on_client_frame(self.slot, bytes);
            }
            return None;
        }
        let ip_allowed = self.slot.hub.invoke_limiter.allow(self.slot.ip);
        let invoke = match parse_invoke(bytes) {
            Ok(invoke) => invoke,
            Err(code) => return Some(code),
        };
        if !ip_allowed {
            return self.reject(invoke.id, "rate limited");
        }
        let Ok(permit) = self.in_flight.clone().try_acquire_owned() else {
            return self.reject(invoke.id, "too many in-flight invokes");
        };
        let payload = invoke
            .payload
            .map_or_else(|| b"{}".to_vec(), |raw| raw.get().as_bytes().to_vec());
        let front = self.front.clone();
        let queue = self.slot.queue.clone();
        let bearer = self.bearer.clone();
        let api_key = self.api_key.clone();
        let timeout = self.limits.invoke_timeout;
        self.tasks.spawn(async move {
            let dispatch = front.handle_player(invoke.method, Some(bearer), api_key, payload);
            // A Local op runs domain code in this task: a panic in it must still answer the
            // invoke, or the client waits forever on an id that will never come back.
            let bounded = AssertUnwindSafe(tokio::time::timeout(timeout, dispatch));
            let response = match bounded.catch_unwind().await {
                Ok(Ok(response)) => response,
                Ok(Err(_elapsed)) => front_envelope(Status::Unavailable, "invoke timed out"),
                Err(_panic) => {
                    tracing::warn!("push: invoke dispatch panicked");
                    front_envelope(Status::Internal, "invoke failed")
                }
            };
            queue.push_reply(Reply::Result(result_frame(invoke.id, &response), permit));
        });
        None
    }

    /// Answers a refused invoke with an `Unavailable` result, or closes `capacity` when
    /// the client has left [`PushLimits::invoke_max_in_flight`] rejections unread.
    fn reject(&self, id: i64, why: &str) -> Option<CloseCode> {
        if self.slot.queue.unwritten_rejections() >= self.limits.invoke_max_in_flight {
            return Some(CloseCode::Capacity);
        }
        let response = front_envelope(Status::Unavailable, why);
        self.slot.queue.push_reply(Reply::Rejection(result_frame(id, &response)));
        None
    }
}

/// Applies one frame from a LIVE connection: the group verbs, and nothing else.
///
/// Every rejection — an unknown verb, a second `hello`, malformed JSON, an over-long or
/// over-quota group — is ignored rather than fatal. A newer client speaking a verb this
/// build does not have must stay connected, and a refused join costs the client only the
/// membership it asked for.
fn on_client_frame(slot: &Slot, bytes: &[u8]) {
    match serde_json::from_slice::<ClientFrame>(bytes) {
        Ok(ClientFrame::Join { group }) => {
            if !slot.hub.join(slot.id, &group) {
                // The name itself is attacker-supplied and unbounded up to the frame cap,
                // so only its length is logged.
                tracing::debug!(
                    conn = %slot.id,
                    group_len = group.len(),
                    "push: group join refused"
                );
            }
        }
        Ok(ClientFrame::Leave { group }) => {
            slot.hub.leave(slot.id, &group);
        }
        Ok(ClientFrame::Hello { .. }) | Ok(ClientFrame::Other) | Err(_) => {}
    }
}

/// Writes the typed close: the JSON frame a client dispatches on, then the protocol-level
/// close a browser sees as a `CloseEvent`. Both writes are bounded and their failures
/// ignored — the connection is ending either way.
async fn write_close(socket: &mut WebSocket, code: CloseCode, deadline: Duration) {
    let _ = write(socket, WsMessage::Text(code.frame()), deadline).await;
    let _ = write(
        socket,
        WsMessage::Close(Some(CloseFrame {
            code: code.ws_code(),
            reason: code.reason().into(),
        })),
        deadline,
    )
    .await;
}

/// One bounded write. A peer that stops reading fills the kernel buffer and would
/// otherwise pin this task for as long as it likes.
async fn write(socket: &mut WebSocket, msg: WsMessage, deadline: Duration) -> Result<(), ()> {
    match tokio::time::timeout(deadline, socket.send(msg)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) | Err(_) => Err(()),
    }
}

#[cfg(test)]
#[path = "push_ws_tests.rs"]
mod tests;
