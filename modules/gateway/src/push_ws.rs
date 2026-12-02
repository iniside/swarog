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

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use futures::FutureExt;
use ipnet::IpNet;
use push::{ConnId, Message, Target};
use opsapi::Status;
use serde_json::value::RawValue;
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore};
use tokio::task::{AbortHandle, JoinSet};

use crate::keys::{KeyCheck, KeyDenial};
use crate::{front_envelope, AdmissionDenial, FrontDoor};

/// Grace [`PushHub::shutdown`] gives every live connection to write its typed close
/// before the remaining tasks are aborted.
///
/// INVARIANT (`Gateway::stop`'s whole budget, re-derived — see [`crate::DESCRIBE_STOP_GRACE`]):
///
/// ```text
///   PUSH_STOP_GRACE       500ms
/// + DESCRIBE_STOP_GRACE  2000ms
/// + POOL_STOP_BUDGET     2000ms
/// = 4500ms  <  5000ms = MODULE_STOP_GRACE_MS (default)   → 500ms headroom
/// ```
///
/// 500ms is sized for the write it covers, not for a stalled peer: each task only has to
/// put one small close frame on an already-open socket, and a peer that cannot absorb it
/// is exactly what the abort after this grace is for.
const PUSH_STOP_GRACE: Duration = Duration::from_millis(500);

/// The aggregate bounds and deadlines of the `/push` surface. Constructed by a
/// composition root (`cmd/server`, `cmd/gateway-svc`) from env and handed to the module
/// via `Gateway::with_push_limits`; the module itself never reads env. The [`Default`]
/// values apply to any process whose root wired none.
///
/// The fields are public, and only [`PushLimits::from_values`] checks that
/// `liveness_timeout` exceeds `reverify_interval`; limits built as a struct literal must
/// uphold it themselves, or every idle healthy connection closes on a tick.
#[derive(Clone, Debug)]
pub struct PushLimits {
    /// Sockets this process serves at once, authenticated or still handshaking.
    pub max_connections: usize,
    /// Sockets one resolved client IP may hold (see [`PushLimits::trusted_proxies`]).
    pub max_per_ip: usize,
    /// Sockets one player may hold across devices. The longest-bound one is closed when a
    /// new one would exceed this, so a player's newest device always connects.
    pub max_per_player: usize,
    /// Event frames one connection may have pending, TOTAL across its hub lanes, before
    /// the queue evicts the oldest frame of its longest lane. Replies (ack, results) are
    /// not counted and never evicted.
    pub queue_depth: usize,
    /// Inbound message and frame cap applied to the upgrade; over it a bound connection
    /// closes `frame_too_large` (during the handshake the socket is dropped untyped). It
    /// bounds the ESCAPED frame, so a JSON string field carrying quotes or backslashes
    /// needs up to 6x its unescaped size. axum's own defaults are 64 MiB/16 MiB.
    pub max_frame_bytes: usize,
    /// How long a socket may stay unauthenticated after the upgrade.
    pub handshake_grace: Duration,
    /// Bound on one outbound write, so a peer that stops reading cannot pin the task.
    pub write_deadline: Duration,
    /// How often a live connection's bind-time bearer is re-verified (and a ping is
    /// written).
    pub reverify_interval: Duration,
    /// How long a connection may keep running while re-verification is UNAVAILABLE.
    /// An accounts outage must not log every player out, so an unavailable verdict
    /// keeps the connection — but not forever.
    pub max_stale: Duration,
    /// How long a bound connection may go without any inbound frame before the re-verify
    /// tick closes it with `CloseCode::LivenessTimeout`.
    pub liveness_timeout: Duration,
    /// The trusted-proxy set the per-IP cap resolves a client address against. An
    /// `X-Forwarded-For` from an UNTRUSTED direct peer is ignored, so a forged header
    /// cannot mint a fresh bucket per connection.
    pub trusted_proxies: Vec<IpNet>,
    /// Whether a bind and a last-disconnect broadcast `push.presence` to every bound
    /// connection on this front. OFF by default: each transition is O(connections) here
    /// and the front has no friends graph to narrow the audience with, so the fan-out is
    /// quadratic in a population that does not care about most of it.
    pub presence: bool,
    /// Invokes one connection may have dispatched and not yet written a result for.
    pub invoke_max_in_flight: usize,
    /// Bound on one invoke's dispatch; on elapse the client gets an `Unavailable` result.
    pub invoke_timeout: Duration,
    /// Per-connection refill rate (frames/s) of the bucket every inbound frame is charged
    /// to before it is parsed.
    pub inbound_rps: u32,
    /// Capacity of that per-connection bucket.
    pub inbound_burst: u32,
    /// Per-client-IP refill rate (invokes/s) shared by every connection from that IP.
    pub invoke_ip_rps: u32,
    /// Capacity of that per-IP bucket.
    pub invoke_ip_burst: u32,
}

impl Default for PushLimits {
    fn default() -> PushLimits {
        PushLimits {
            max_connections: 100_000,
            max_per_ip: 64,
            max_per_player: 8,
            queue_depth: 64,
            max_frame_bytes: 128 * 1024,
            handshake_grace: Duration::from_secs(10),
            write_deadline: Duration::from_secs(10),
            reverify_interval: Duration::from_secs(60),
            max_stale: Duration::from_secs(900),
            liveness_timeout: Duration::from_secs(90),
            trusted_proxies: Vec::new(),
            presence: false,
            invoke_max_in_flight: 16,
            invoke_timeout: Duration::from_secs(30),
            inbound_rps: 10,
            inbound_burst: 20,
            invoke_ip_rps: 20,
            invoke_ip_burst: 40,
        }
    }
}

impl PushLimits {
    pub fn new() -> PushLimits {
        PushLimits::default()
    }

    /// Parses a `TRUSTED_PROXY_CIDRS`-shaped list into [`PushLimits::trusted_proxies`]
    /// through `httpmw`'s parser — the same authority `core/app`'s rate limiter uses, so
    /// the two cannot disagree about which peers may forward a client address.
    pub fn with_trusted_proxies(mut self, csv: &str) -> anyhow::Result<PushLimits> {
        self.trusted_proxies = httpmw::parse_cidrs(csv)
            .map_err(|e| anyhow::anyhow!("push: parse trusted proxy CIDRs: {e}"))?;
        Ok(self)
    }

    /// Builds the limits from configuration VALUES, `get` returning what the composition
    /// root found for each name. It takes a lookup rather than reading the environment so
    /// the module never touches env (a checker builds these with no wiring at all) and so
    /// the failure branches below are reachable without mutating process env — the
    /// `admission_budget_from_value` precedent, which each front main also drives from a
    /// raw value.
    ///
    /// A name that is ABSENT or blank keeps this build's default (for
    /// `PUSH_LIVENESS_TIMEOUT_MS`, 1.5x the effective re-verify interval). A name that is PRESENT
    /// but unusable — unparseable, or `0` for a cap or a deadline where zero cannot mean
    /// "disabled", or a liveness timeout not above the re-verify interval — FAILS STARTUP
    /// naming the offender. **This is deliberately stricter
    /// than the precedent it borrows its shape from**: `admission_budget_from_value` falls
    /// back to its default on garbage, whereas a bound an operator typed and got silently
    /// dropped is a cap they believe is in force and is not.
    pub fn from_values(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<PushLimits> {
        fn value(raw: Option<String>) -> Option<String> {
            raw.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
        }
        fn count<T>(name: &str, raw: Option<String>, current: T) -> anyhow::Result<T>
        where
            T: std::str::FromStr + std::fmt::Display + Default + PartialEq,
        {
            match value(raw) {
                None => Ok(current),
                Some(v) => match v.parse::<T>() {
                    Ok(n) if n != T::default() => Ok(n),
                    _ => anyhow::bail!(
                        "{name}={v:?} is invalid: expected a positive integer (unset it \
                         for the default of {current})"
                    ),
                },
            }
        }
        fn ms(name: &str, raw: Option<String>, current: Duration) -> anyhow::Result<Duration> {
            match value(raw) {
                None => Ok(current),
                Some(v) => match v.parse::<u64>() {
                    Ok(0) | Err(_) => anyhow::bail!(
                        "{name}={v:?} is invalid: expected a positive number of \
                         milliseconds (unset it for the default of {}ms)",
                        current.as_millis()
                    ),
                    Ok(n) => Ok(Duration::from_millis(n)),
                },
            }
        }

        fn flag(name: &str, raw: Option<String>, current: bool) -> anyhow::Result<bool> {
            match value(raw) {
                None => Ok(current),
                Some(v) => match v.to_ascii_lowercase().as_str() {
                    "1" | "true" | "on" | "yes" => Ok(true),
                    "0" | "false" | "off" | "no" => Ok(false),
                    _ => anyhow::bail!(
                        "{name}={v:?} is invalid: expected 1/0, true/false, on/off or \
                         yes/no (unset it for the default of {current})"
                    ),
                },
            }
        }

        let d = PushLimits::default();
        let reverify_interval = ms(REVERIFY_MS, get(REVERIFY_MS), d.reverify_interval)?;
        let liveness_timeout = match value(get(LIVENESS_MS)) {
            None => reverify_interval.mul_f64(1.5),
            raw => {
                let v = ms(LIVENESS_MS, raw, reverify_interval.mul_f64(1.5))?;
                if v <= reverify_interval {
                    anyhow::bail!(
                        "{LIVENESS_MS}={}ms is invalid: it must exceed {REVERIFY_MS} \
                         ({}ms), or every idle connection closes on the first tick",
                        v.as_millis(),
                        reverify_interval.as_millis()
                    );
                }
                v
            }
        };
        let limits = PushLimits {
            max_connections: count(
                MAX_CONNECTIONS,
                get(MAX_CONNECTIONS),
                d.max_connections,
            )?,
            max_per_ip: count(MAX_PER_IP, get(MAX_PER_IP), d.max_per_ip)?,
            max_per_player: count(MAX_PER_PLAYER, get(MAX_PER_PLAYER), d.max_per_player)?,
            queue_depth: count(QUEUE_DEPTH, get(QUEUE_DEPTH), d.queue_depth)?,
            max_frame_bytes: count(MAX_FRAME_BYTES, get(MAX_FRAME_BYTES), d.max_frame_bytes)?,
            handshake_grace: ms(HANDSHAKE_MS, get(HANDSHAKE_MS), d.handshake_grace)?,
            write_deadline: ms(WRITE_MS, get(WRITE_MS), d.write_deadline)?,
            reverify_interval,
            max_stale: ms(MAX_STALE_MS, get(MAX_STALE_MS), d.max_stale)?,
            liveness_timeout,
            presence: flag(PRESENCE, get(PRESENCE), d.presence)?,
            invoke_max_in_flight: count(
                INVOKE_MAX_IN_FLIGHT,
                get(INVOKE_MAX_IN_FLIGHT),
                d.invoke_max_in_flight,
            )?,
            invoke_timeout: ms(INVOKE_TIMEOUT_MS, get(INVOKE_TIMEOUT_MS), d.invoke_timeout)?,
            inbound_rps: count(INBOUND_RPS, get(INBOUND_RPS), d.inbound_rps)?,
            inbound_burst: count(INBOUND_BURST, get(INBOUND_BURST), d.inbound_burst)?,
            invoke_ip_rps: count(INVOKE_IP_RPS, get(INVOKE_IP_RPS), d.invoke_ip_rps)?,
            invoke_ip_burst: count(INVOKE_IP_BURST, get(INVOKE_IP_BURST), d.invoke_ip_burst)?,
            ..d
        };
        // The SAME trusted-proxy set `core/app`'s rate limiter resolves a client IP
        // against: a per-IP cap that honoured an untrusted peer's `X-Forwarded-For` would
        // be defeated by a forged header.
        limits.with_trusted_proxies(&get(TRUSTED_PROXIES).unwrap_or_default())
    }
}

/// The names [`PushLimits::from_values`] looks up. Public so a composition root reads the
/// environment under exactly these names and cannot drift from the parser.
pub const MAX_CONNECTIONS: &str = "PUSH_MAX_CONNECTIONS";
pub const MAX_PER_IP: &str = "PUSH_MAX_CONNECTIONS_PER_IP";
pub const MAX_PER_PLAYER: &str = "PUSH_MAX_CONNECTIONS_PER_PLAYER";
pub const QUEUE_DEPTH: &str = "PUSH_QUEUE_DEPTH";
pub const MAX_FRAME_BYTES: &str = "PUSH_MAX_FRAME_BYTES";
pub const HANDSHAKE_MS: &str = "PUSH_HANDSHAKE_TIMEOUT_MS";
pub const WRITE_MS: &str = "PUSH_WRITE_TIMEOUT_MS";
pub const REVERIFY_MS: &str = "PUSH_REVERIFY_INTERVAL_MS";
pub const MAX_STALE_MS: &str = "PUSH_MAX_STALE_MS";
pub const LIVENESS_MS: &str = "PUSH_LIVENESS_TIMEOUT_MS";
pub const PRESENCE: &str = "PUSH_PRESENCE";
pub const INVOKE_MAX_IN_FLIGHT: &str = "PUSH_INVOKE_MAX_IN_FLIGHT";
pub const INVOKE_TIMEOUT_MS: &str = "PUSH_INVOKE_TIMEOUT_MS";
pub const INBOUND_RPS: &str = "PUSH_INBOUND_RPS";
pub const INBOUND_BURST: &str = "PUSH_INBOUND_BURST";
pub const INVOKE_IP_RPS: &str = "PUSH_INVOKE_IP_RPS";
pub const INVOKE_IP_BURST: &str = "PUSH_INVOKE_IP_BURST";
/// Shared with `core/app`'s rate limiter — the one trusted-proxy set per process.
pub const TRUSTED_PROXIES: &str = "TRUSTED_PROXY_CIDRS";

// ---------------------------------------------------------------------------
// The wire frames
// ---------------------------------------------------------------------------

/// The longest group name a join is accepted for, and the most groups one connection may
/// hold. Fixed rather than [`PushLimits`] knobs: they bound what ONE socket can make this
/// process allocate, which the connection cap already bounds in aggregate, and a client
/// that hits either is misusing a seam whose whole membership it rebuilds on the next
/// reconnect anyway.
pub const MAX_GROUP_NAME_BYTES: usize = 128;
const MAX_GROUPS_PER_CONN: usize = 32;

/// The most event lanes one connection holds, INCLUDING the shared lane `""` at index 0;
/// a hub past the first 15 named ones shares that lane.
const MAX_HUBS_PER_CONN: usize = 16;

/// Non-invoke inbound frames (the group verbs) one connection may spend per
/// [`PushLimits::reverify_interval`], refilled on that tick; charged after the
/// per-connection inbound bucket, never for an `invoke`.
///
/// A group verb is the only client input that reaches the process-wide registry `Mutex` —
/// the same lock every `accept`, `bind`, release and `deliver` serializes on, and
/// `deliver` runs inside durable-event handlers holding a transaction. Without a budget an
/// authenticated client sets that lock's acquisition rate by spamming `leave` for a group
/// it never joined (the quota check, and every `leave`, are past the cheap name-length
/// rejection). A client's whole legitimate membership is a handful of joins per
/// reconnect, so 64 per interval is far above real use and bounded regardless of the
/// interval an operator picks.
const MAX_VERBS_PER_INTERVAL: u32 = 64;

/// The longest wire-method name an `invoke` frame is accepted with; longer closes
/// `bad_frame`.
pub const MAX_INVOKE_METHOD_BYTES: usize = 128;

/// The topic a presence transition is published under (see [`PushHub::announce`]).
const PRESENCE_TOPIC: &str = "push.presence";

/// The largest `push::Message` payload this front will broadcast, dropped-and-counted
/// above it.
///
/// NOT [`PushLimits::max_frame_bytes`], which bounds what a CLIENT may send into the
/// upgrade. This bounds what a PRODUCER can make the front hold: an addressed message is
/// enqueued on every connection the target resolves to, so its size is multiplied by the
/// fan-out, and `push::Sink::send` is called synchronously — a durable-event handler
/// holding its delivery transaction's connection pays that cost inline. A push message
/// says "refetch", so 32 KiB is far above any legitimate one.
const MAX_PAYLOAD_BYTES: usize = 32 * 1024;

/// A client→server frame. An unknown `type` deserializes into [`ClientFrame::Other`],
/// which a LIVE connection ignores (a newer client speaking a verb this build does not
/// have stays connected) but which the HANDSHAKE rejects: the first frame is the one
/// place a client must speak this build's grammar.
#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientFrame {
    /// The handshake frame, carrying the credentials a browser cannot put in headers.
    Hello {
        #[serde(default)]
        token: Option<String>,
        #[serde(default)]
        api_key: Option<String>,
    },
    /// Adds this connection to a group, addressable as `push::Target::Group`.
    ///
    /// A join is NOT permission-checked and is not meant to be: any authenticated client
    /// may name any group, so a group addresses an audience, never a privilege. Nothing
    /// only some players may see can be addressed by group alone.
    Join { group: String },
    /// Removes this connection from a group. Membership also dies with the connection —
    /// it is per-process, is not restored on a reconnect, and the client rejoins.
    Leave { group: String },
    #[serde(other)]
    Other,
}

/// The `type` of an inbound frame, read before anything else is parsed so an `invoke` can
/// be told apart from the verbs [`ClientFrame`] carries.
#[derive(serde::Deserialize)]
struct Kind<'a> {
    #[serde(rename = "type", borrow)]
    kind: std::borrow::Cow<'a, str>,
}

/// `{"type":"invoke","id":…,"method":…,"payload":{…}}`: one player op over this socket,
/// answered by a `result` frame with the same `id`. Parsed apart from [`ClientFrame`]
/// because a `RawValue` does not deserialize inside an internally tagged enum.
#[derive(serde::Deserialize)]
struct InvokeFrame {
    id: i64,
    method: String,
    #[serde(default)]
    payload: Option<Box<RawValue>>,
}

/// The presence payload published on [`PRESENCE_TOPIC`].
#[derive(serde::Serialize)]
struct Presence<'a> {
    player_id: &'a str,
    online: bool,
}

/// A server→client frame.
#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ServerFrame<'a> {
    /// The handshake succeeded; the connection is registered under this id.
    Ack { connection_id: ConnId },
    /// One delivered [`push::Message`]. `payload` is base64 (standard alphabet): the
    /// producer's bytes are opaque to every layer between it and the client, so they are
    /// carried in the one JSON-safe encoding that survives non-UTF-8 content instead of
    /// being re-interpreted here.
    Message {
        hub: &'a str,
        topic: &'a str,
        payload: String,
    },
    /// The answer to the `invoke` with the same `id`: `handle_player`'s envelope verbatim.
    Result { id: i64, response: &'a RawValue },
    /// The connection is ending, and why.
    Close {
        code: CloseCode,
        retryable: bool,
        reason: &'a str,
    },
}

/// Why a connection is being closed. The client dispatches on this, so the names are a
/// contract; `retryable` is the only part it must act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum CloseCode {
    /// No bearer, or one the session verifier definitively rejected at bind time; also
    /// sent on re-verify when the bearer now resolves to a different player.
    Unauthorized,
    /// No api key, or one the store definitively does not know.
    ApiKey,
    /// A credential verifier could not answer (accounts/apikeys blip, or the admission
    /// budget elapsed). Never a credential verdict.
    Unavailable,
    /// No credentials arrived within the handshake grace.
    HandshakeTimeout,
    /// A malformed handshake frame.
    Protocol,
    /// A client left [`PushLimits::invoke_max_in_flight`] refused invokes unread. Its
    /// `reason` text is also the body of the HTTP 503 an aggregate cap answers before the
    /// upgrade.
    Capacity,
    /// This player connected from more devices than the per-player cap allows and this
    /// was the oldest.
    Replaced,
    /// Re-verification stopped accepting the bind-time bearer — an expired token and a
    /// revoked session are indistinguishable here, hence retryable.
    SessionExpired,
    /// The process is stopping.
    Shutdown,
    /// A malformed `invoke` frame on a live connection.
    BadFrame,
    /// An inbound frame over [`PushLimits::max_frame_bytes`]. Retryable: the reconnect
    /// restores every stream, and the request itself belongs on HTTP or QUIC.
    FrameTooLarge,
    /// No inbound frame, not even a pong, within [`PushLimits::liveness_timeout`].
    LivenessTimeout,
}

impl CloseCode {
    /// Whether the client should reconnect. `false` means the connection failed for a
    /// reason a retry reproduces: reconnecting would spin.
    ///
    /// [`CloseCode::Replaced`] is deliberately NOT retryable even though a retry would
    /// succeed: the evicted device reconnecting would evict the next-oldest, and a pair
    /// of devices over the cap would evict each other forever.
    fn retryable(self) -> bool {
        match self {
            CloseCode::Unauthorized
            | CloseCode::ApiKey
            | CloseCode::Protocol
            | CloseCode::Replaced
            | CloseCode::BadFrame => false,
            CloseCode::Unavailable
            | CloseCode::HandshakeTimeout
            | CloseCode::Capacity
            | CloseCode::SessionExpired
            | CloseCode::Shutdown
            | CloseCode::FrameTooLarge
            | CloseCode::LivenessTimeout => true,
        }
    }

    /// The RFC 6455 close code carried on the protocol-level close frame, for a client
    /// that reads only that (a browser's `CloseEvent`).
    fn ws_code(self) -> u16 {
        match self {
            CloseCode::Unauthorized
            | CloseCode::ApiKey
            | CloseCode::Protocol
            | CloseCode::BadFrame => 1008,
            CloseCode::FrameTooLarge => 1009,
            CloseCode::Replaced | CloseCode::SessionExpired | CloseCode::LivenessTimeout => {
                1000
            }
            CloseCode::Unavailable | CloseCode::HandshakeTimeout | CloseCode::Capacity => 1013,
            CloseCode::Shutdown => 1001,
        }
    }

    fn reason(self) -> &'static str {
        match self {
            CloseCode::Unauthorized => "unauthorized",
            CloseCode::ApiKey => "missing or invalid api key",
            CloseCode::Unavailable => "credential verification unavailable",
            CloseCode::HandshakeTimeout => "no handshake within the grace period",
            CloseCode::Protocol => "malformed handshake frame",
            CloseCode::Capacity => "push capacity exhausted",
            CloseCode::Replaced => "replaced by a newer connection for this player",
            CloseCode::SessionExpired => "session no longer valid",
            CloseCode::Shutdown => "server shutting down",
            CloseCode::BadFrame => "malformed invoke frame",
            CloseCode::FrameTooLarge => "inbound frame over the size cap",
            CloseCode::LivenessTimeout => "no inbound frame within the liveness timeout",
        }
    }

    fn frame(self) -> String {
        serde_json::to_string(&ServerFrame::Close {
            code: self,
            retryable: self.retryable(),
            reason: self.reason(),
        })
        .expect("close frame serialization cannot fail")
    }
}

/// Maps a credential denial onto a close code. The one mapping both the bind-time
/// admission and the re-verify tick use, so `/push` cannot classify an outage as a
/// rejection on one path and not the other: an unavailable verifier NEVER becomes a
/// credential verdict.
fn close_for(denial: &AdmissionDenial) -> CloseCode {
    match denial {
        AdmissionDenial::Key(k) => match k {
            KeyDenial::Unavailable => CloseCode::Unavailable,
            _ => CloseCode::ApiKey,
        },
        AdmissionDenial::MissingBearer | AdmissionDenial::InvalidSession => {
            CloseCode::Unauthorized
        }
        AdmissionDenial::SessionUnavailable | AdmissionDenial::Timeout => CloseCode::Unavailable,
    }
}

/// The hub a topic belongs to: its prefix before the first `.`, or `""` with no dot.
fn hub_of(topic: &str) -> &str {
    topic.split_once('.').map_or("", |(hub, _)| hub)
}

// ---------------------------------------------------------------------------
// The per-connection queue
// ---------------------------------------------------------------------------

/// What the connection task pulls out of its queue.
///
/// The frame is a SHARED handle, not a `String`: one broadcast enqueues the same bytes to
/// every addressed connection, and [`PushHub::deliver`] runs synchronously on the
/// producer's thread — a per-connection copy there would let one message allocate its size
/// times the front's whole connection count before the producer's call returns.
enum Outbound {
    Text(Arc<str>),
    /// An invoke's result; its in-flight permit is released once the frame is written.
    Result(Arc<str>, OwnedSemaphorePermit),
    Close(CloseCode),
}

/// One reply-lane entry. Never evicted: every entry is bounded by the invoke admission in
/// [`Inbound::frame`] (results by the in-flight permit they carry, rejections by
/// [`ConnQueue::unwritten_rejections`]) or is the one ack.
enum Reply {
    Frame(Arc<str>),
    Result(Arc<str>, OwnedSemaphorePermit),
    Rejection(Arc<str>),
}

/// One connection's outbound queue: a reply lane (never evicted) and per-hub event lanes
/// that share one total bound, evicting the OLDEST frame of the longest lane when full.
///
/// A `tokio` mpsc cannot drop its head, and dropping the NEWEST is the wrong end: the
/// durable copy of anything that matters is in the producing module's tables and a push
/// message only says "refetch", so the freshest message is the one worth keeping. The
/// lanes are guarded by a `std::sync::Mutex` held for a push/pop and never across an
/// await; a capacity-1 mpsc carries the WAKEUP only, so a coalesced signal can never
/// lose a message (the reader always drains the lanes before it waits again).
struct ConnQueue {
    state: Mutex<QueueState>,
    wake: mpsc::Sender<()>,
    capacity: usize,
}

struct QueueState {
    reply: VecDeque<Reply>,
    events: Vec<(Box<str>, VecDeque<Arc<str>>)>,
    event_len: usize,
    next: usize,
    /// Set once; preempts any pending frame — a close is the one frame worth blocking
    /// the queue's backlog for.
    close: Option<CloseCode>,
}

impl ConnQueue {
    fn new(capacity: usize) -> (Arc<ConnQueue>, mpsc::Receiver<()>) {
        let (wake, rx) = mpsc::channel(1);
        let queue = ConnQueue {
            state: Mutex::new(QueueState {
                reply: VecDeque::new(),
                events: vec![(Box::from(""), VecDeque::new())],
                event_len: 0,
                next: 0,
                close: None,
            }),
            wake,
            capacity: capacity.max(1),
        };
        (Arc::new(queue), rx)
    }

    /// Offers one event frame to `hub`'s lane, evicting the OLDEST frame of the longest
    /// lane while the event lanes hold `capacity` frames. Synchronous and non-blocking by
    /// contract: a producer may be holding a database transaction's connection.
    ///
    /// `false` means the connection is already closing and the frame was not queued —
    /// what [`PushHub::deliver`] counts, so a `Delivered::Local(n)` counts connections
    /// the frame was enqueued to.
    fn push(&self, hub: &str, text: Arc<str>) -> bool {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.close.is_some() {
                return false;
            }
            let lane = match state.events.iter().position(|(name, _)| &**name == hub) {
                Some(lane) => lane,
                None if state.events.len() < MAX_HUBS_PER_CONN => {
                    state.events.push((Box::from(hub), VecDeque::new()));
                    state.events.len() - 1
                }
                None => 0,
            };
            while state.event_len >= self.capacity {
                let mut longest = 0;
                for (index, (_, frames)) in state.events.iter().enumerate() {
                    if frames.len() > state.events[longest].1.len() {
                        longest = index;
                    }
                }
                state.events[longest].1.pop_front();
                state.event_len -= 1;
                DROPS.record("connection queue full, oldest evicted");
            }
            state.events[lane].1.push_back(text);
            state.event_len += 1;
        }
        let _ = self.wake.try_send(());
        true
    }

    /// Queues a reply frame, which is never evicted; `false` means the connection is
    /// already closing and the frame was not queued.
    fn push_reply(&self, reply: Reply) -> bool {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.close.is_some() {
                return false;
            }
            state.reply.push_back(reply);
        }
        let _ = self.wake.try_send(());
        true
    }

    /// Rejection entries queued and not yet taken by the writer.
    fn unwritten_rejections(&self) -> usize {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.reply.iter().filter(|reply| matches!(reply, Reply::Rejection(_))).count()
    }

    /// Ends the connection with `code`. Idempotent — the FIRST reason wins, so a
    /// shutdown landing on an already-closing connection cannot relabel it.
    fn close(&self, code: CloseCode) {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.close.is_some() {
                return;
            }
            state.close = Some(code);
        }
        let _ = self.wake.try_send(());
    }

    /// The next outbound item, awaiting one if the queue is empty.
    ///
    /// Cancel-safe: everything before the `await` is synchronous, so a lost race in a
    /// `select!` cannot consume an item. A coalesced wakeup cannot strand a message
    /// either — the lanes are drained before each wait, so a wakeup only matters while it
    /// is empty.
    async fn recv(&self, wake: &mut mpsc::Receiver<()>) -> Option<Outbound> {
        loop {
            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(code) = state.close {
                    return Some(Outbound::Close(code));
                }
                match state.reply.pop_front() {
                    Some(Reply::Frame(text) | Reply::Rejection(text)) => {
                        return Some(Outbound::Text(text))
                    }
                    Some(Reply::Result(text, permit)) => {
                        return Some(Outbound::Result(text, permit))
                    }
                    None => {}
                }
                if let Some(text) = state.pop_event() {
                    return Some(Outbound::Text(text));
                }
            }
            wake.recv().await?;
        }
    }
}

impl QueueState {
    /// The front frame of the first non-empty event lane at or after `next`, advancing
    /// `next` past it so non-empty lanes alternate.
    fn pop_event(&mut self) -> Option<Arc<str>> {
        let lanes = self.events.len();
        for offset in 0..lanes {
            let lane = (self.next + offset) % lanes;
            if let Some(text) = self.events[lane].1.pop_front() {
                self.event_len -= 1;
                self.next = (lane + 1) % lanes;
                return Some(text);
            }
        }
        None
    }
}

/// The process-wide drop counters, one per REASON a frame is discarded. A drop is
/// invisible by construction — nobody is waiting on the frame — so counting it at the one
/// place it happens is the only signal an operator gets, and separate counters keep a
/// stalled reader from hiding a producer that is over the payload cap.
static DROPS: Drops = Drops::new();
static OVERSIZE: Drops = Drops::new();
static STALE: Drops = Drops::new();

/// Counts dropped frames. The first drop warns, every later one logs at `debug!` with the
/// running total: a stalled client would otherwise emit one warning per produced message.
struct Drops {
    total: AtomicU64,
    warned: AtomicBool,
}

impl Drops {
    const fn new() -> Drops {
        Drops {
            total: AtomicU64::new(0),
            warned: AtomicBool::new(false),
        }
    }

    fn record(&self, why: &str) {
        let total = self.total.fetch_add(1, Ordering::Relaxed) + 1;
        if self.warned.swap(true, Ordering::Relaxed) {
            tracing::debug!(dropped_total = total, "push: dropped a frame ({why})");
        } else {
            tracing::warn!(
                dropped_total = total,
                "push: dropped a frame ({why}); further occurrences log at debug"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// The connection registry
// ---------------------------------------------------------------------------

/// Every connection this process owns, under ONE lock.
///
/// One `Mutex` over one struct, not a lock per map: a fan-out walking the groups while a
/// disconnect edits the per-player index is a real inversion, and three independent locks
/// would make the order in which they are taken the thing that decides whether it
/// deadlocks. Nothing here is ever held across an `.await` — a caller clones what it
/// needs out, drops the guard, then awaits.
pub(crate) struct PushHub {
    limits: PushLimits,
    state: Mutex<HubState>,
    /// Woken every time a connection releases its slot, so [`PushHub::shutdown`] waits
    /// on the drain instead of polling for it.
    drained: tokio::sync::Notify,
    /// The per-client-IP invoke budget, shared by every connection from one IP.
    invoke_limiter: Arc<httpmw::IpLimiter>,
    /// Each backplane producer's high-water `seq`. The map lock is held only to fetch, insert or
    /// evict; it never blocks on an entry lock (eviction only `try_lock`s an unshared entry).
    origins: Mutex<HashMap<u64, Arc<Mutex<Origin>>>>,
}

/// One backplane producer's ordering state, see [`deliver_batch`].
struct Origin {
    hw: u64,
    last_seen: tokio::time::Instant,
}

/// How long a producer may stay silent before a NEW producer's arrival evicts its entry.
/// A late batch is dispatched within about `EDGE_STREAM_GRACE` (30s) of a newer one from
/// the same producer, so an evicted entry can no longer let a late batch through.
const ORIGIN_IDLE_EVICT: Duration = Duration::from_secs(300);

struct HubState {
    /// Set by [`PushHub::shutdown`]. Tested and the insert performed under the SAME
    /// guard in [`PushHub::accept`] — testing it separately would let an upgrade that
    /// passed the test register into an already-drained map and never be closed.
    closing: bool,
    conns: HashMap<ConnId, Conn>,
    /// Connections per player in BIND order — [`PushHub::bind`] is the only writer, and
    /// it runs after the handshake, so this is not accept order: a socket that spent its
    /// whole handshake grace binds behind one that upgraded later and bound immediately.
    /// The cap evicts the front, i.e. the connection that has been a live PLAYER
    /// connection longest, which is the one this ordering is meant to name; an unbound
    /// socket carries no player identity and is bounded by the handshake grace instead.
    by_player: HashMap<String, VecDeque<ConnId>>,
    per_ip: HashMap<IpAddr, usize>,
    /// Group membership, filled by the hub's join/leave verbs. Cleared per connection
    /// here because membership dies with the connection.
    groups: HashMap<String, HashSet<ConnId>>,
}

impl HubState {
    /// Every queue `target` names, cloned out so the caller can drop the registry guard
    /// before it writes to any of them.
    ///
    /// `All` means every BOUND connection, not every socket: a connection that has not
    /// finished its handshake has no identity to address, must not learn who else is
    /// online, and its task treats a queued frame as a routing defect
    /// ([`handshake`]'s queue branch).
    fn resolve(&self, target: &Target) -> Vec<Arc<ConnQueue>> {
        match target {
            Target::Player(player) => self
                .by_player
                .get(player)
                .map(|ids| ids.iter().filter_map(|id| self.addressable(id)).collect())
                .unwrap_or_default(),
            Target::Group(name) => self
                .groups
                .get(name)
                .map(|ids| ids.iter().filter_map(|id| self.addressable(id)).collect())
                .unwrap_or_default(),
            Target::All => self
                .conns
                .values()
                .filter(|conn| conn.player.is_some())
                .map(|conn| conn.queue.clone())
                .collect(),
        }
    }

    fn addressable(&self, id: &ConnId) -> Option<Arc<ConnQueue>> {
        let conn = self.conns.get(id)?;
        conn.player.as_ref()?;
        Some(conn.queue.clone())
    }
}

struct Conn {
    /// `None` until the handshake binds an identity to the socket.
    player: Option<String>,
    queue: Arc<ConnQueue>,
    /// Set by the connection task before it does anything else, so a shutdown can force
    /// down a task that will not observe its queue.
    abort: Option<AbortHandle>,
    groups: HashSet<String>,
}

/// What [`PushHub::bind`] observed, for the caller to act on once the registry guard is
/// released.
struct Bound {
    /// This is the player's FIRST bound connection on this front — the offline→online
    /// transition a presence announcement reports.
    first: bool,
    /// The connection the per-player cap evicted, to be closed by the caller.
    evicted: Option<Arc<ConnQueue>>,
}

/// Why an upgrade was refused before it happened.
enum AcceptError {
    Closing,
    Full,
    IpFull,
}

impl PushHub {
    pub(crate) fn new(limits: PushLimits) -> PushHub {
        let invoke_limiter = httpmw::IpLimiter::new(
            "push_invoke",
            f64::from(limits.invoke_ip_rps),
            limits.invoke_ip_burst,
        );
        PushHub {
            invoke_limiter,
            limits,
            state: Mutex::new(HubState {
                closing: false,
                conns: HashMap::new(),
                by_player: HashMap::new(),
                per_ip: HashMap::new(),
                groups: HashMap::new(),
            }),
            drained: tokio::sync::Notify::new(),
            origins: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn limits(&self) -> &PushLimits {
        &self.limits
    }

    /// Starts reaping idle per-IP invoke buckets; without it the limiter refuses every new
    /// IP once its visitor table is full. The caller owns (and aborts) the task.
    pub(crate) fn spawn_invoke_limiter_eviction(&self) -> tokio::task::JoinHandle<()> {
        self.invoke_limiter.spawn_eviction_task()
    }

    /// Takes a connection slot for `ip` and mints its [`ConnId`]. The returned [`Slot`]
    /// owns the release path: dropping it — on a completed connection, a failed upgrade,
    /// or a panicking task — frees the aggregate counters and removes the connection
    /// from every index.
    fn accept(self: &Arc<Self>, ip: IpAddr) -> Result<(Slot, mpsc::Receiver<()>), AcceptError> {
        let (queue, wake) = ConnQueue::new(self.limits.queue_depth);
        let id = ConnId::mint();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closing {
                return Err(AcceptError::Closing);
            }
            if state.conns.len() >= self.limits.max_connections {
                return Err(AcceptError::Full);
            }
            let per_ip = state.per_ip.entry(ip).or_insert(0);
            if *per_ip >= self.limits.max_per_ip {
                return Err(AcceptError::IpFull);
            }
            *per_ip += 1;
            state.conns.insert(
                id,
                Conn {
                    player: None,
                    queue: queue.clone(),
                    abort: None,
                    groups: HashSet::new(),
                },
            );
        }
        Ok((
            Slot {
                hub: self.clone(),
                id,
                ip,
                queue,
            },
            wake,
        ))
    }

    fn attach_abort(&self, id: ConnId, abort: AbortHandle) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(conn) = state.conns.get_mut(&id) {
            conn.abort = Some(abort);
        }
    }

    /// Binds a verified player to an accepted connection, enforcing the per-player cap by
    /// evicting the longest-bound one (see [`HubState::by_player`] on why that is not the
    /// same as the earliest-accepted one). Everything the caller must act on happens AFTER
    /// the guard is dropped, so [`Bound`] carries it out rather than this doing it here.
    fn bind(&self, id: ConnId, player: &str) -> Option<Bound> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        {
            // A `None` here means the slot was released underneath us; the task is about
            // to end anyway, so there is nothing to bind and nothing to evict.
            let conn = state.conns.get_mut(&id)?;
            conn.player = Some(player.to_string());
        }
        let ids = state.by_player.entry(player.to_string()).or_default();
        ids.push_back(id);
        let first = ids.len() == 1;
        let over_cap = ids.len() > self.limits.max_per_player;
        let evicted_id = if over_cap { ids.pop_front() } else { None };
        let evicted =
            evicted_id.and_then(|id| state.conns.get(&id).map(|conn| conn.queue.clone()));
        Some(Bound { first, evicted })
    }

    /// Adds `id` to group `name`, refusing an over-long name and a connection already
    /// holding [`MAX_GROUPS_PER_CONN`] groups. Idempotent: re-joining a group the
    /// connection already holds succeeds and consumes no further quota.
    ///
    /// A join is deliberately NOT permission-checked — see [`ClientFrame::Join`].
    fn join(&self, id: ConnId, name: &str) -> bool {
        if name.is_empty() || name.len() > MAX_GROUP_NAME_BYTES {
            return false;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = state.conns.get_mut(&id) else {
            return false;
        };
        if !conn.groups.contains(name) && conn.groups.len() >= MAX_GROUPS_PER_CONN {
            return false;
        }
        conn.groups.insert(name.to_string());
        state.groups.entry(name.to_string()).or_default().insert(id);
        true
    }

    /// Whether a group name of `len` bytes is refused by the real [`PushHub::join`], over a
    /// hub with one accepted connection — the executable body of the conformance gate's
    /// input-byte-cap case for [`MAX_GROUP_NAME_BYTES`].
    pub(crate) fn conformance_group_name_rejected(len: usize) -> bool {
        let hub = Arc::new(PushHub::new(PushLimits::default()));
        let (slot, _wake) = hub
            .accept(IpAddr::V4(Ipv4Addr::LOCALHOST))
            .unwrap_or_else(|_| panic!("a fresh hub accepts its first connection"));
        !hub.join(slot.id, &"g".repeat(len))
    }

    /// Whether an `invoke` frame whose method is `len` bytes is refused by the real
    /// [`parse_invoke`] — the executable body of the conformance gate's input-byte-cap case
    /// for [`MAX_INVOKE_METHOD_BYTES`].
    pub(crate) fn conformance_invoke_method_rejected(len: usize) -> bool {
        let frame = serde_json::json!({
            "type": "invoke",
            "id": 1,
            "method": "m".repeat(len),
            "payload": {},
        });
        parse_invoke(frame.to_string().as_bytes()).is_err()
    }

    /// Removes `id` from group `name`. `false` when it was not a member — the client's
    /// view of its own membership is advisory, so this is not an error.
    fn leave(&self, id: ConnId, name: &str) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = state.conns.get_mut(&id) else {
            return false;
        };
        if !conn.groups.remove(name) {
            return false;
        }
        if let Some(members) = state.groups.get_mut(name) {
            members.remove(&id);
            if members.is_empty() {
                state.groups.remove(name);
            }
        }
        true
    }

    /// Resolves `target` against this process's connections and enqueues `msg` to each,
    /// answering how many accepted it.
    ///
    /// The registry guard covers the resolution ONLY: the addressed queues are cloned out
    /// and the guard dropped before anything is enqueued, so this never awaits and cannot
    /// deadlock against a connection task editing the registry. That is the whole reason
    /// `push::Sink::send` is synchronous — a caller may be a durable-event handler holding
    /// its delivery transaction's connection.
    ///
    /// What that caller pays is bounded in BOTH dimensions: one frame allocation per call
    /// regardless of fan-out (each queue holds a shared handle), and a payload over
    /// [`MAX_PAYLOAD_BYTES`] delivered to nobody and counted — the `0` it then answers is
    /// a drop, not an empty target set.
    fn deliver(&self, target: &Target, msg: &Message) -> usize {
        if msg.payload.len() > MAX_PAYLOAD_BYTES {
            OVERSIZE.record("payload over the outbound cap");
            return 0;
        }
        let hub = hub_of(&msg.topic);
        let frame: Arc<str> = Arc::from(
            serde_json::to_string(&ServerFrame::Message {
                hub,
                topic: &msg.topic,
                payload: base64::engine::general_purpose::STANDARD.encode(&msg.payload),
            })
            .expect("message frame serialization cannot fail"),
        );
        let queues = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.resolve(target)
        };
        // `frame.clone()` is a refcount bump: the bytes are allocated ONCE per call, not
        // once per addressed connection.
        queues.into_iter().filter(|queue| queue.push(hub, frame.clone())).count()
    }

    /// Broadcasts one presence transition to every bound connection.
    ///
    /// The ONE gate on [`PushLimits::presence`], so neither emission site can be enabled
    /// without the other. `Target::All` because this front has no friends graph to narrow
    /// the audience with: with one, presence would address a group.
    ///
    /// MUST be called with no registry guard held — it takes the same non-reentrant lock.
    /// A caller must also have DECIDED the transition under the guard that performed the
    /// mutation ([`PushHub::bind`] for online, [`Slot::drop`] for offline); re-reading the
    /// registry here to decide would let a reconnect land in between and latch a stale
    /// verdict.
    fn announce(&self, player: &str, online: bool) {
        if !self.limits.presence {
            return;
        }
        // A stopping front announces nothing: every queue already carries its close, so
        // each departing connection would walk every other one to deliver zero frames.
        if self.state.lock().unwrap_or_else(|e| e.into_inner()).closing {
            return;
        }
        let payload = serde_json::to_vec(&Presence { player_id: player, online })
            .expect("presence payload serialization cannot fail");
        self.deliver(&Target::All, &Message::new(PRESENCE_TOPIC, payload));
    }

    /// Signals every live connection to close, waits (bounded) for their tasks to write
    /// it, then aborts whatever is left.
    ///
    /// The wait is on the registry draining rather than on task handles: a connection
    /// removes itself through its [`Slot`] guard on EVERY exit path, so an empty registry
    /// is the honest "everyone is gone" signal, and a task that ignores its queue is
    /// covered by the abort.
    ///
    /// The abort handles are collected AFTER the grace, not before it. A connection
    /// accepted just before this runs attaches its handle from its own task, which may not
    /// have been scheduled yet when the flag is set — snapshotting the handles up front
    /// would leave exactly that connection in nobody's list, and a peer that stopped
    /// reading would then keep the task (and the socket) alive past module stop.
    pub(crate) async fn shutdown(&self) {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closing = true;
            for conn in state.conns.values() {
                conn.queue.close(CloseCode::Shutdown);
            }
        }
        let deadline = tokio::time::Instant::now() + PUSH_STOP_GRACE;
        loop {
            // `enable()` performs the registration a bare `notified()` only does on its
            // FIRST POLL: without it, a last `Slot::drop` landing between the check below
            // and the await would notify nobody and this would burn the whole grace.
            let drained = self.drained.notified();
            tokio::pin!(drained);
            drained.as_mut().enable();
            if self.live() == 0 {
                return;
            }
            if tokio::time::timeout_at(deadline, drained).await.is_err() {
                break;
            }
        }
        let aborts: Vec<AbortHandle> = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.conns.values().filter_map(|c| c.abort.clone()).collect()
        };
        for abort in aborts {
            abort.abort();
        }
    }

    fn live(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).conns.len()
    }
}

/// One connection's slot in the registry: the ONE release path for the aggregate
/// counters and every index entry. Held by the connection task (and by the upgrade
/// callback until it runs), so a task that panics, is aborted, or never upgrades at all
/// still frees what it took.
struct Slot {
    hub: Arc<PushHub>,
    id: ConnId,
    ip: IpAddr,
    queue: Arc<ConnQueue>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        // The removal DECIDES the online→offline transition, under the same guard that
        // performs it: exactly one removal can empty a player's deque. Deciding afterwards
        // — by re-reading the registry — would let the player's reconnect bind in between,
        // announce itself online, and then be overwritten by this connection's stale
        // offline, latching "offline" on a player who is connected.
        let departed = {
            let mut state = self.hub.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(count) = state.per_ip.get_mut(&self.ip) {
                *count -= 1;
                if *count == 0 {
                    state.per_ip.remove(&self.ip);
                }
            }
            let mut departed = None;
            if let Some(conn) = state.conns.remove(&self.id) {
                if let Some(player) = conn.player {
                    if let Some(ids) = state.by_player.get_mut(&player) {
                        ids.retain(|id| *id != self.id);
                        if ids.is_empty() {
                            state.by_player.remove(&player);
                            departed = Some(player);
                        }
                    }
                }
                for name in conn.groups {
                    if let Some(members) = state.groups.get_mut(&name) {
                        members.remove(&self.id);
                        if members.is_empty() {
                            state.groups.remove(&name);
                        }
                    }
                }
            }
            departed
        };
        // Unconditional: `shutdown` waits on this, so an exit path that skipped it would
        // make the stop grace elapse in full.
        self.hub.drained.notify_waiters();
        // Announced from the release path, not from the connection task, so a connection
        // that was aborted or panicked still reports its player's departure.
        if let Some(player) = departed {
            self.hub.announce(&player, false);
        }
    }
}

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
    /// [`MAX_PAYLOAD_BYTES`] is refused before any of it.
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

impl PushHub {
    /// The ordering entry for `producer`, inserted on first sight. Inserting is also when
    /// entries idle past [`ORIGIN_IDLE_EVICT`] are evicted, so the map is bounded by the
    /// producers seen in that window.
    fn origin(&self, producer: u64) -> Arc<Mutex<Origin>> {
        let mut origins = self.origins.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(origin) = origins.get(&producer) {
            return origin.clone();
        }
        let now = tokio::time::Instant::now();
        let fresh = |seen: tokio::time::Instant| {
            now.saturating_duration_since(seen) <= ORIGIN_IDLE_EVICT
        };
        origins.retain(|_, origin| {
            // A clone exists only while a delivery holds it, and clones are made under this
            // map lock, so an entry with no clone is not mid-delivery and cannot become so
            // while it is being evicted — and its lock is free.
            if Arc::strong_count(origin) > 1 {
                return true;
            }
            match origin.try_lock() {
                Ok(o) => fresh(o.last_seen),
                Err(std::sync::TryLockError::Poisoned(e)) => fresh(e.into_inner().last_seen),
                Err(std::sync::TryLockError::WouldBlock) => true,
            }
        });
        let origin = Arc::new(Mutex::new(Origin {
            hw: 0,
            last_seen: now,
        }));
        origins.insert(producer, origin.clone());
        origin
    }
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

fn parse_hello(bytes: &[u8]) -> Result<Credentials, Option<CloseCode>> {
    match serde_json::from_slice::<ClientFrame>(bytes) {
        Ok(ClientFrame::Hello { token, api_key }) => Ok(Credentials {
            bearer: token,
            api_key,
        }),
        // A group verb before the handshake is as wrong as an unknown one: the first frame
        // is the one place a client must speak this build's grammar, and nothing can be
        // joined by a connection with no identity.
        Ok(ClientFrame::Join { .. }) | Ok(ClientFrame::Leave { .. }) => {
            Err(Some(CloseCode::Protocol))
        }
        Ok(ClientFrame::Other) | Err(_) => Err(Some(CloseCode::Protocol)),
    }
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

/// Whether a socket read failed because the peer sent a frame or message over the
/// upgrade's size cap. axum wraps tungstenite's error opaquely, so the only way to tell
/// it apart is the downcast.
fn is_frame_too_large(err: axum::Error) -> bool {
    err.into_inner()
        .downcast::<tungstenite::Error>()
        .is_ok_and(|err| matches!(*err, tungstenite::Error::Capacity(_)))
}

/// A per-connection token bucket over the tokio clock. Owned by the one connection task,
/// so it takes no lock.
struct InboundBucket {
    rate: f64,
    burst: f64,
    tokens: f64,
    last: tokio::time::Instant,
}

impl InboundBucket {
    fn new(rate: u32, burst: u32) -> InboundBucket {
        InboundBucket {
            rate: f64::from(rate),
            burst: f64::from(burst),
            tokens: f64::from(burst),
            last: tokio::time::Instant::now(),
        }
    }

    fn allow(&mut self) -> bool {
        let now = tokio::time::Instant::now();
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + elapsed * self.rate).min(self.burst);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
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

/// Parses a frame already probed as `invoke`, refusing a malformed one and an over-long
/// method with [`CloseCode::BadFrame`].
fn parse_invoke(bytes: &[u8]) -> Result<InvokeFrame, CloseCode> {
    match serde_json::from_slice::<InvokeFrame>(bytes) {
        Ok(invoke) if invoke.method.len() <= MAX_INVOKE_METHOD_BYTES => Ok(invoke),
        _ => Err(CloseCode::BadFrame),
    }
}

/// Serializes the `result` frame for `id` around `response`, which is embedded as JSON.
fn result_frame(id: i64, response: &[u8]) -> Arc<str> {
    let fallback;
    let response: &RawValue = match serde_json::from_slice(response) {
        Ok(raw) => raw,
        Err(_) => {
            fallback = front_envelope(Status::Internal, "malformed backend response");
            serde_json::from_slice(&fallback).expect("a front envelope is JSON")
        }
    };
    Arc::from(
        serde_json::to_string(&ServerFrame::Result { id, response })
            .expect("result frame serialization cannot fail"),
    )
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
