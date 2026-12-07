//! `gateway` — the front-door lifecycle module, hosted ONLY by the front processes
//! (the monolith `cmd/server` and `cmd/gateway-svc`; a domain `*-svc` NEVER hosts it,
//! serving its ops over the internal mTLS edge instead — archcheck-enforced). It
//! fronts the process's op surface on TWO public planes through ONE shared façade
//! ([`FrontDoor`]):
//!
//!   - **HTTP** — one axum FALLBACK handler mounted onto the shared `Context` router,
//!     so `app` stays topology-blind (the leaf-slot seam). Port of Go's
//!     `modules/gateway` (`gateway.go` + `backend.go`).
//!   - **Player QUIC** — an [`edge::PlayerHandler`] installed on a shared
//!     [`edge::PlayerServer`] (when `main` wires one via
//!     [`Gateway::with_player_edge`]). The player speaks the wire request shape
//!     directly, so this plane skips the HTTP body/path translation but shares
//!     EVERYTHING else: the same route table, the same auth-once boundary, the same
//!     backend selection.
//!
//! For an HTTP request it does, in order:
//!   1. **Match** the request (verb + path, with `{wild}` path segments) against the
//!      `Operation`s modules contributed to `opsapi::SLOT`. No match → 404, and the
//!      fallback is invisible: only otherwise-unmatched routes reach it, so it never
//!      shadows `/healthz`/`/readyz` (added by `app`).
//!   2. **API-key check** (post-match, pre-auth): every op-dispatched request must
//!      carry an `X-Api-Key` header naming a known, unrevoked key whose policy allows
//!      the matched method (see [`KeyVerifier`]) — missing → 401, unknown/revoked →
//!      401, policy miss → 403. Non-op routes (`/healthz`, `/metrics`,
//!      the passthroughs) never reach this check by construction.
//!   3. **Auth-once:** for an `AuthReq::Player` op it verifies the `Authorization:
//!      Bearer <token>` header via the [`SessionVerifier`] and threads the resolved
//!      player_id as an `opsapi::Identity`. This is the SINGLE trust boundary —
//!      downstream (local invoker or peer over the edge) never re-verifies. An
//!      `AuthReq::None` op runs with `Identity::none()`.
//!   4. **Decode** the HTTP body + matched path wildcards into the wire request via
//!      the op's `OpBinding::decode`.
//!   5. **Dispatch** on the topology-correct backend (`RouteTable::dispatch`): a
//!      [`LocalBackend`] when this process holds the op's `LocalInvoker`, else a
//!      [`RemoteBackend`] over the provider's self-healing `remote::Pool` (round-robin
//!      across the resolved instance set; a dead instance recovers internally via the
//!      pool's per-instance reconnect + probe skip-dead — the pool is permanent, never
//!      evicted on a call error).
//!   6. Reduce the wire response via `OpBinding::encode` — an encode-`Err` carries the
//!      domain `Status` (→ its HTTP code); an `Ok` writes the op's declared `success`
//!      code with the domain body.
//!
//! A player-QUIC request runs the same match/auth/dispatch, minus the HTTP
//! translation — see [`FrontDoor::player_handler`] for the pinned response grammar.
//!
//! Beside the fallback the router carries ONE fixed route, `GET /push`: the server→client
//! WebSocket (see `push_ws`). It is credentialed through the same authorities — the api
//! key is checked for presence and validity, the bearer through the same verifier — but
//! answers a typed close instead of an HTTP status, because a client only ever sees the
//! socket.
//!
//! ## Lazy route table (the init-ordering sidestep) + eager startup validation
//! Modules contribute their `OpSet`s during their own `init`, and the gateway's
//! `init` may run first. So the SERVING table is NOT built during `init`: the
//! [`FrontDoor`] holds a [`std::sync::OnceLock`] and builds the table from
//! `ctx.contributions(...)` on the FIRST request — by which time every module's
//! `init` has run (requests only arrive after `app::run` finishes Build and starts
//! serving). But collisions in the contributed slots (two modules claiming the same
//! method id, two routes matching the same request set, two peers for one provider)
//! must not lurk until the first request hits them: [`Gateway::start`] — which runs
//! after ALL module `init`s — eagerly calls [`FrontDoor::build_table`] once, turning
//! any such collision into a loud startup failure in BOTH topologies. The lazy path
//! then rebuilds without re-checking (validation has already passed).
//!
//! ## D2 routing-as-data (managed `cmd/gateway-svc`) — the dynamic table
//! A dedicated front-door process hosts no provider module, so its slots carry NO
//! `Operation`s: there is nothing to build a route from at compile time. When the
//! composition root calls [`Gateway::with_describe_routing`], the [`FrontDoor`] instead
//! holds a SWAPPABLE table ([`TableCell::Dynamic`]) that a `start`-driven loop rebuilds
//! from each peer's runtime `__describe` manifest (`opsapi::databind` turns every
//! `OpManifest` into an `Operation`+`OpBinding`), re-fetched on [`DESCRIBE_REFRESH_INTERVAL`]
//! so a peer that was DOWN at boot is routed once it comes up. The first pass runs
//! synchronously in `start` (routes ready before serving; a BUILD rejection — a collision
//! across describe-contributed peers via the SAME `build_from_parts` authority, or a peer
//! advertising a method outside its own provider prefix — fails startup loudly), a describe
//! FETCH failure is tolerated (error-keeps-last per peer). The
//! module stays topology-blind — the composition root decides the mode, exactly as it
//! decides [`Gateway::with_player_edge`]. The monolith/standalone path above is UNCHANGED.

mod admit;
mod backend;
pub mod conformance;
mod front;
mod keys;
mod proxy;
mod push_ws;
mod reply;
mod route;
mod route_table;
mod verifier;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
#[cfg(test)]
use axum::http::header;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
#[cfg(test)]
use axum::Router;
#[cfg(test)]
use contrib::Slots;
use lifecycle::{Context, Module};
use opsapi::{Caller, OpBinding, Operation, PathArgs};
#[cfg(any(test, doc))]
use opsapi::pattern_overlaps;
#[cfg(test)]
use opsapi::{AuthReq, Error, Identity, LocalInvoker, parse_pattern};

pub(crate) use admit::{
    AdmissionDenial, DEFAULT_ADMISSION_BUDGET, admission_denial_response, api_key_header, bearer,
    verify_bearer,
};
pub(crate) use reply::{
    MAX_BODY_BYTES, error_response, front_envelope, op_error_response, stamp_route_pattern,
    success_response,
};
pub(crate) use route::{
    BackendKind, Route, match_pattern, path_segments, provider_of, select_kind,
};
pub(crate) use route_table::{RouteTable, TableCell};
pub use backend::{LocalBackend, OperationBackend, RemoteBackend};
pub use front::FrontDoor;
pub use push_ws::PushLimits;
pub use keys::{AllowAllKeyVerifier, KeyVerifier, LookupUnavailable, RealKeyVerifier};
pub use verifier::{DevSessionVerifier, JwtVerifier, SessionVerifier, VerifyUnavailable};

use keys::KeyCheck;
#[cfg(test)]
use keys::{KeyDenial, check_api_key};

/// How often the describe-driven route table (D2, managed `cmd/gateway-svc`) re-fetches
/// each peer's `__describe` manifest and rebuilds itself. Mirrors `remote`'s
/// `POOL_REFRESH_INTERVAL` (5s) cadence: frequent enough that a peer that was DOWN at boot
/// (or a describe change) is picked up within seconds without restarting the front door, but
/// not per-request. A core-leaf constant (never reads env — Hard Constraint 1/5); this is
/// dev-fleet scaffolding, so a fixed value is sufficient.
///
/// SCOPE — what refreshes is each peer's MANIFEST, not the fleet. The per-provider peer
/// ADDRESS SET is the BOOT snapshot `opsapi::PEER_SLOT` carries (contributed in `init`
/// before any I/O, so it cannot re-resolve), exactly as for the slot-built C2 table — see
/// the SHARED-VS-SEPARATE note on the dispatch pool. So "dynamic route table" means the
/// OPS a known peer advertises can change while the process runs; a scale event that adds
/// or moves an instance reaches HTTP dispatch on the next process boot. Deliberate for D2;
/// a live route-table re-resolve is out of scope.
const DESCRIBE_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

/// Bound on ONE peer's `__describe` fetch inside a refresh pass ([`DescribeRouter::refresh_once`]).
/// A peer that times out is treated exactly like a peer whose fetch ERRORED: keep-last (it retains
/// its prior manifest, or stays absent if never seen), never a dropped route table.
///
/// This value is squeezed between a FLOOR and a CEILING, and the floor is the one that is easy
/// to get wrong:
///
/// ```text
///   5000ms  = edge's DIAL_DEADLINE      (cold-dial floor — see below)
/// + ~1000ms   margin for the describe round-trip on the freshly-dialed connection
/// = 6000ms  = DESCRIBE_PEER_TIMEOUT
/// < 30000ms = edge's EDGE_STREAM_GRACE  (the server-side ceiling this exists to beat)
/// ```
///
/// FLOOR — it must exceed a COLD DIAL plus one describe round-trip. The fetch it wraps is
/// `remote::describe` → `Pool::call` → `Reconnecting::get()` → `edge::Client::dial`, and that
/// dial is itself allowed 5s (`DIAL_DEADLINE`, `core/edge/src/client.rs:43,91` — `pub(crate)`,
/// hence named by file:line rather than imported). `Reconnecting::get` caches the connection
/// only on SUCCESS (`core/remote/src/lib.rs:331-336`), so cancelling mid-handshake DISCARDS the
/// partial dial: the next pass starts from zero. A timeout below the dial budget therefore does
/// not merely delay a slow peer, it can permanently EXCLUDE a reachable one — gateway and peers
/// booting together, a legitimate ~2s QUIC+mTLS handshake, and every pass cancels it at the same
/// point, so the provider never enters the table and every op to it 404s. The first pass is
/// awaited in `Gateway::start` precisely so routes are ready before serving; silently dropping a
/// reachable peer from THAT table is the worst outcome available here, strictly worse than
/// waiting.
///
/// CEILING — the server bounds a stalled internal stream only at `edge`'s `EDGE_STREAM_GRACE`
/// (30s) and `remote`'s client `describe` adds no timeout of its own (`edge::Client` bounds the
/// DIAL, not the round-trip), so without this bound a half-alive peer holds the pass — and thus
/// startup — for 30s. That is the defect this constant closes.
///
/// It does NOT sit under [`DESCRIBE_STOP_GRACE`] (2s), and deliberately so: a stop landing
/// mid-pass force-aborts the task rather than draining it (bounded and safe — see that
/// constant). Shutdown politeness loses to boot correctness, and the grace cannot be raised to
/// chase this because it shares a budget with `POOL_STOP_BUDGET`.
///
/// NO separate whole-pass budget exists, deliberately. A pass spawns EVERY peer's fetch before
/// joining any ([`DescribeRouter::refresh_once`]), so it is ONE wave by construction and ends
/// within one `DESCRIBE_PEER_TIMEOUT` (6s) whatever the fleet size. A second, overall deadline
/// would add an invariant nothing enforces and, set wrong, reproduce the silent exclusion of a
/// slow-but-REACHABLE peer described above.
///
/// The fan-out is the peer set, not a window: that set is the `opsapi::PEER_SLOT` boot snapshot
/// (one entry per `remote::Stub` in the process's `cmd/*` root, fixed for the process lifetime),
/// and each fetch goes through that provider's one persistent describe `Pool`. The first-pass dial
/// burst is bounded by the boot address set (also fixed for the process lifetime; a pooled
/// `PeerAddr` can carry several addresses): the pool's first call spawns one `probe_loop` per
/// instance, each dialing immediately, plus one fetch dial per provider. That is the same order
/// as the connections the dispatch pools already hold. A smaller cap would only be a fleet-size
/// mirror that silently adds a wave when the fleet outgrows it.
const DESCRIBE_PEER_TIMEOUT: Duration = Duration::from_secs(6);

/// Grace given to the describe-refresh task to observe the stop signal before
/// [`Gateway::stop`] aborts it. Reuses the 2s shape of `remote`'s `PROBE_STOP_GRACE`
/// (the other module-owned background loop torn down this way).
///
/// INVARIANT (the WHOLE `stop`, not just this grace): `lifecycle::App` wraps each module in
/// `timeout(MODULE_STOP_GRACE_MS, m.stop())` and DROPS the future on elapse, so the SUM of
/// everything `Gateway::stop` awaits must stay strictly under it. `Gateway::stop` has exactly
/// three sequential time-bounded awaits (the limiter reaper's abort-and-join is immediate):
///
/// ```text
///   PUSH_STOP_GRACE       500ms   (typed close flushed to every live socket, then abort)
/// + DESCRIBE_STOP_GRACE  2000ms   (task join, then abort)
/// + POOL_STOP_BUDGET     2000ms   (concurrent dispatch-pool teardown)
/// = 4500ms  <  5000ms = MODULE_STOP_GRACE_MS (default)   → 500ms headroom
/// ```
///
/// Adding a fourth awaited step to `stop`, or raising any of the three constants, requires
/// re-checking that sum. If it exceeded the budget the app would abandon `stop` mid-flight — the very
/// leak this ownership exists to close, plus (for pools) a teardown strictly worse than none
/// at all (see [`RouteTable::stop_pools`]).
///
/// MID-PASS STOP — the task is FORCE-ABORTED, by design, and that is fine. The loop's `select!`
/// observes the stop signal only BETWEEN passes (at `ticker.tick()`); the `biased;` there only
/// guarantees the stop wins at that boundary, it cannot interrupt a pass already running. A pass
/// is bounded at one `DESCRIBE_PEER_TIMEOUT` (6s) — every peer is fetched in a single wave —
/// which EXCEEDS this 2s grace. So a stop landing mid-pass hits the abort path rather than draining, and the grace
/// is not raised to chase it (it shares `MODULE_STOP_GRACE_MS` with `POOL_STOP_BUDGET`, per the
/// arithmetic above) because [`DESCRIBE_PEER_TIMEOUT`]'s floor — a cold QUIC dial — is a boot-
/// correctness requirement that outranks shutdown politeness.
///
/// The abort is safe by construction and leaks nothing: the fetch tasks live in a `JoinSet`
/// local to the pass future, so dropping that future aborts every in-flight fetch with it, and
/// `refresh_once` mutates nothing observable (`last_known`, then `install_table`) until its
/// synchronous tail after all fetches have been joined — there is no torn or half-installed
/// table. What an abort costs is one partially-completed refresh of a process that is stopping
/// anyway.
///
/// KNOWN GAP (repo-wide, unenforced convention — NOT closed here): the
/// `< MODULE_STOP_GRACE_MS` invariant above is prose only. `core/app` parses that env var
/// with no floor or clamp, so `MODULE_STOP_GRACE_MS=1000` inverts the relation: `App::stop`
/// drops this whole `stop` future at 1s, before the inner 2s timeout fires, leaving the
/// `JoinHandle` detached and never aborted — the original leak, restored by an env var. The
/// same unenforced convention already exists at `modules/scheduler/src/lib.rs` (4s task
/// grace) and `core/remote/src/lib.rs` (`PROBE_STOP_GRACE`), so the fix belongs in `core/app`
/// (a floor on the parsed knob, or a published minimum) rather than in any one module.
const DESCRIBE_STOP_GRACE: Duration = Duration::from_secs(2);

/// Budget for tearing down ALL of the installed route table's dispatch `remote::Pool`s
/// ([`RouteTable::stop_pools`]) — the last of the three time-bounded awaits in [`Gateway::stop`]. See
/// the arithmetic block on [`DESCRIBE_STOP_GRACE`]: 500 + 2000 + 2000 = 4500ms < 5000ms, the
/// whole point being that `App::stop` must never be the thing that cancels this.
///
/// It is a WHOLE-fan-out budget, not per pool, which is why the fan-out is concurrent: a
/// single `Pool::stop` can legitimately take ~2s (`remote`'s probe grace) and, with a
/// half-open peer, up to `edge`'s 5s `DIAL_DEADLINE` on the connection close. Concurrency
/// makes the fleet's provider count irrelevant to the budget; the timeout then bounds the
/// worst straggler. A pool aborted by this budget loses only its graceful CONNECTION_CLOSE —
/// the process is about to exit regardless.
///
/// KNOWN GAP (belongs in `core/remote`, deliberately NOT closed here): `Pool::stop` empties
/// `instances` but sets no `stopped` fence, and `stop_pools` drains `pools` while leaving the
/// same pool reachable in `remotes`. A dispatch arriving AFTER stop would therefore reach
/// `Pool::call` → `refresh()`, re-resolve the constant address list, reconcile from empty and
/// MINT fresh instances — new probe tasks, new QUIC dials — with no entry in `pools` and no
/// owner able to stop them. This is unreachable today ONLY because of an ordering invariant
/// owned by another crate: `app::run` fully returns from `serve_http` and `shutdown(grace)`s
/// BOTH QUIC fronts BEFORE `ordered_teardown` calls any module's `stop`, so no request can be
/// in flight here. The robust fix is a `stopped: AtomicBool` on `remote::Pool` checked in
/// `refresh()`/`call()` (fail with the existing all-down error). `remote::Stub::stop` has the
/// identical hole, so the fence belongs there, once, for both.
const POOL_STOP_BUDGET: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// Module
// ---------------------------------------------------------------------------

/// The front-door module. Stateless apart from the [`SessionVerifier`] it fronts
/// auth with and the optional shared [`edge::PlayerServer`] it wires the player
/// plane onto; the route table is read lazily from the `Context` on the first
/// request.
pub struct Gateway {
    /// The auth verifier. `None` (the [`Gateway::new`] default) defers resolution
    /// to `init`: a [`JwtVerifier`] over the `accounts.token_state` capability, or —
    /// only when `GATEWAY_DEV_VERIFIER` is explicitly set — the dev fallback; absent
    /// both, startup FAILS loudly (see `verifier::resolve_verifier`). `Some` is a
    /// caller-supplied override (tests).
    verifier: Option<Arc<dyn SessionVerifier>>,
    /// The API-key verifier. `None` (the [`Gateway::new`] default) defers resolution
    /// to `init`: the REAL `apikeys.keys` capability from the registry (TTL-cached),
    /// or — only when `APIKEYS_DEV_ALLOW` is explicitly set — the allow-all dev
    /// fallback; absent both, startup FAILS loudly (see `keys::resolve_key_verifier`).
    /// `Some` is a caller-supplied override (tests).
    key_verifier: Option<Arc<dyn KeyVerifier>>,
    /// When set, the process-wide player-facing QUIC server (built by `main` and
    /// passed as a shared handle). `init` installs the
    /// [`FrontDoor::player_handler`] on it so the process fronts players over QUIC
    /// as well as HTTP. `None` for a process with no public player port.
    player_edge: Option<Arc<Mutex<edge::PlayerServer>>>,
    /// HTTP reverse-proxy passthrough routes `(prefix, origin)` the composition root
    /// wired via [`Gateway::with_passthrough`] (e.g. `("/admin", "127.0.0.1:8085")`).
    /// Handed to the [`FrontDoor`]'s [`proxy::ProxyTable`] at `init`. Empty on the
    /// monolith (no split peers to proxy to), so every unmatched route stays a 404 —
    /// exactly the prior behaviour. Topology lives in `cmd/*`, never read from env here.
    passthroughs: Vec<(String, String)>,
    /// gRPC reverse-proxy routes `(prefix, origin)` the composition root wired via
    /// [`Gateway::with_grpc_passthrough`] (e.g. `("/lore.user.v1.UserService",
    /// "127.0.0.1:8101")`): carried over HTTP/2 with trailers. Empty on the monolith, whose
    /// gRPC services mount on the same router.
    grpc_passthroughs: Vec<(String, String)>,
    /// The credential-admission budget the composition root parsed from
    /// `CREDENTIAL_ADMISSION_TIMEOUT_MS` (via [`Gateway::with_admission_budget`]).
    /// `None` (the [`Gateway::new`] default) leaves the [`FrontDoor`] on
    /// [`DEFAULT_ADMISSION_BUDGET`]. Topology/env lives in `cmd/*`, never read here.
    admission_budget: Option<Duration>,
    /// The `/push` WebSocket bounds the composition root parsed from env (via
    /// [`Gateway::with_push_limits`]). `None` (the [`Gateway::new`] default) leaves the
    /// [`FrontDoor`] on [`PushLimits::default`]. Topology/env lives in `cmd/*`, never
    /// read here.
    push_limits: Option<PushLimits>,
    /// D2 routing-as-data: when set (by the managed `cmd/gateway-svc` via
    /// [`Gateway::with_describe_routing`]), the route table is NOT built from the process
    /// slots (which carry no `Operation`s in that process) but from each peer's runtime
    /// `__describe` manifest, re-fetched on [`DESCRIBE_REFRESH_INTERVAL`]. The module stays
    /// topology-blind: the composition root decides this exactly as it decides
    /// [`Gateway::with_player_edge`]/passthroughs — the module never reads env. `false` (the
    /// default) is the monolith/standalone lazy-from-slots path, UNCHANGED.
    describe_routing: bool,
    /// The [`FrontDoor`] built and mounted in `init`, stored so `start` can eagerly
    /// validate the route table (a collision then fails startup, not the first
    /// request). Interior-mutable because `Module` phases take `&self`; set exactly
    /// once in `init`, read in `start`.
    front_door: OnceLock<Arc<FrontDoor>>,
    /// Stop signal for the D2 describe-refresh loop (`Some` only between `start` and
    /// `stop`, and only on the describe-routing path). Interior-mutable because the
    /// `Module` phases take `&self`; `stop` `take`s it, so a second `stop` is a no-op.
    stop_tx: Mutex<Option<tokio::sync::watch::Sender<bool>>>,
    /// Join handle of that same loop — the module OWNS the task it spawns (lifecycle
    /// constraint 8), so `stop` joins it (or aborts it after [`DESCRIBE_STOP_GRACE`]),
    /// ending the re-fetch and dropping the describe-FETCHER pools the task alone holds.
    /// The DISPATCH pools are NOT covered by this handle — they belong to the installed
    /// `RouteTable` behind the long-lived `FrontDoor`; `stop` releases those separately
    /// through [`FrontDoor::stop_pools`].
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// The `/push` per-IP invoke limiter's idle-bucket reaper (`Some` between `start` and
    /// `stop`).
    limiter_eviction: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// The [`JwtVerifier`] `init` resolved, whose pull loop `start` spawns.
    jwt_verifier: OnceLock<Arc<JwtVerifier>>,
    /// That pull loop (`Some` between `start` and `stop`).
    token_pull: Mutex<Option<verifier::PullTask>>,
}

impl Gateway {
    /// A gateway that resolves its verifier at `init`: the `accounts.token_state`
    /// capability — provided locally by the accounts module or by an `accountsrpc`
    /// remote stub — else a loud startup failure (unless
    /// `GATEWAY_DEV_VERIFIER=1` explicitly enables the dev fallback).
    pub fn new() -> Self {
        Gateway {
            verifier: None,
            key_verifier: None,
            player_edge: None,
            passthroughs: Vec::new(),
            grpc_passthroughs: Vec::new(),
            admission_budget: None,
            push_limits: None,
            describe_routing: false,
            front_door: OnceLock::new(),
            stop_tx: Mutex::new(None),
            task: Mutex::new(None),
            limiter_eviction: Mutex::new(None),
            jwt_verifier: OnceLock::new(),
            token_pull: Mutex::new(None),
        }
    }

    /// A gateway using a caller-supplied verifier — bypasses the `init`-time
    /// resolution entirely (unit tests construct a [`DevSessionVerifier`] here).
    pub fn with_verifier(verifier: Arc<dyn SessionVerifier>) -> Self {
        Gateway {
            verifier: Some(verifier),
            key_verifier: None,
            player_edge: None,
            passthroughs: Vec::new(),
            grpc_passthroughs: Vec::new(),
            admission_budget: None,
            push_limits: None,
            describe_routing: false,
            front_door: OnceLock::new(),
            stop_tx: Mutex::new(None),
            task: Mutex::new(None),
            limiter_eviction: Mutex::new(None),
            jwt_verifier: OnceLock::new(),
            token_pull: Mutex::new(None),
        }
    }

    /// Switches this gateway to D2 routing-as-data (builder-style, cmd-injected like
    /// [`Gateway::with_player_edge`]): the route table is built from each peer's runtime
    /// `__describe` manifest instead of the process slots, and re-fetched on
    /// [`DESCRIBE_REFRESH_INTERVAL`] so a peer that was DOWN at boot is routed once it comes
    /// up. The managed `cmd/gateway-svc` calls this; the monolith/standalone never does (its
    /// modules contribute `Operation`s to the slots directly). The module stays
    /// topology-blind — it does not decide the mode, the composition root does.
    pub fn with_describe_routing(mut self) -> Self {
        self.describe_routing = true;
        self
    }

    /// Overrides the API-key verifier — bypasses the `init`-time resolution of the
    /// `apikeys.keys` capability entirely (builder-style; tests inject a fake here).
    pub fn with_key_verifier(mut self, key_verifier: Arc<dyn KeyVerifier>) -> Self {
        self.key_verifier = Some(key_verifier);
        self
    }

    /// Adds one HTTP reverse-proxy passthrough: an unmatched request under `prefix`
    /// (`/admin`, `/accounts/epic`, `/accounts/oidc`) is proxied to `origin` (a bare `host:port` or a
    /// full URL) instead of 404-ing. Builder-style + accumulating, so a composition
    /// root can wire several. `origin` is resolved by `cmd/*` (typically from env via
    /// its `env_addr` helper); a blank origin is dropped by [`proxy::ProxyTable`], so
    /// the prefix stays a 404 — mirroring the old `from_env` skip-empty semantics.
    pub fn with_passthrough(mut self, prefix: &str, origin: &str) -> Self {
        self.passthroughs.push((prefix.to_string(), origin.to_string()));
        self
    }

    /// Adds one gRPC passthrough: an unmatched request under `prefix` (a bare service
    /// path such as `/lore.user.v1.UserService`) is proxied to `origin` over HTTP/2
    /// (h2c) with its trailers, and a failure answers gRPC UNAVAILABLE. A blank origin is
    /// dropped as on [`Gateway::with_passthrough`], so the prefix stays a 404.
    pub fn with_grpc_passthrough(mut self, prefix: &str, origin: &str) -> Self {
        self.grpc_passthroughs.push((prefix.to_string(), origin.to_string()));
        self
    }

    /// Overrides the credential-admission budget (builder-style, mirrors
    /// [`Gateway::with_passthrough`]). The composition root parses
    /// `CREDENTIAL_ADMISSION_TIMEOUT_MS` and calls this; absent the call the
    /// [`FrontDoor`] stays on [`DEFAULT_ADMISSION_BUDGET`]. See [`FrontDoor::admit`].
    pub fn with_admission_budget(mut self, budget: Duration) -> Self {
        self.admission_budget = Some(budget);
        self
    }

    /// Overrides the `/push` WebSocket bounds (builder-style, mirrors
    /// [`Gateway::with_admission_budget`]). The composition root parses the `PUSH_*`
    /// knobs and the trusted-proxy set and calls this; absent the call the front door
    /// stays on [`PushLimits::default`].
    pub fn with_push_limits(mut self, limits: PushLimits) -> Self {
        self.push_limits = Some(limits);
        self
    }

    /// Additionally fronts players over the shared QUIC [`edge::PlayerServer`]
    /// (builder-style, composable with [`Gateway::with_verifier`]). `main` constructs
    /// the server, hands the SAME handle here and to `app::run` (which `listen`s it
    /// after Build) — `init` installs the front handler in between, so by the time
    /// the port is open the front is wired.
    pub fn with_player_edge(mut self, shared: Arc<Mutex<edge::PlayerServer>>) -> Self {
        self.player_edge = Some(shared);
        self
    }
}

impl Default for Gateway {
    fn default() -> Self {
        Gateway::new()
    }
}

#[async_trait::async_trait]
impl Module for Gateway {
    fn name(&self) -> &str {
        "gateway"
    }

    // No `requires`: the gateway reads opsapi SLOTS (contributions), not services.

    /// Builds ONE [`FrontDoor`] and mounts it on every plane this process fronts:
    /// the axum fallback always, and — when `main` handed a shared player server —
    /// the player-QUIC handler too. No I/O. The façade captures the slot registry +
    /// verifier and lazily builds the route table on first request.
    ///
    /// BOTH verifiers are resolved HERE (phase 2) when none was injected: every
    /// provider's phase-1 `register` — the accounts/apikeys module or its remote
    /// stub — has already run, so `accounts.token_state`/`apikeys.keys` is present iff
    /// this process was wired for it. Absent capability + no explicit
    /// `GATEWAY_DEV_VERIFIER`/`APIKEYS_DEV_ALLOW` fails startup loudly (no silent dev
    /// fallback).
    ///
    /// It also contributes this process's push sink (`push_ws::LocalSink`) to
    /// `push::SINK_SLOT`, which `app::run` installs on `ctx.push()` after Build, and the
    /// inbound `push.deliver` edge face to `edge::EDGE_SLOT`.
    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let verifier = match &self.verifier {
            Some(v) => v.clone(),
            None => {
                let resolved = verifier::resolve_verifier(ctx)?;
                if let Some(jwt) = resolved.pull {
                    // Red while the pull loop has no fresh snapshot, so /readyz shows what
                    // would otherwise only be 503s on requests. Not for the dev verifier.
                    ctx.contribute(httpmw::READINESS_SLOT, jwt.readiness_check());
                    let _ = self.jwt_verifier.set(jwt);
                }
                resolved.verifier
            }
        };
        let key_verifier = match &self.key_verifier {
            Some(v) => v.clone(),
            None => keys::resolve_key_verifier(ctx)?,
        };
        let mut front_door = FrontDoor::new(
            ctx.slots().clone(),
            verifier,
            key_verifier,
            self.passthroughs.clone(),
        )
        .with_grpc_passthrough(self.grpc_passthroughs.clone());
        if let Some(budget) = self.admission_budget {
            front_door = front_door.with_admission_budget(budget);
        }
        if let Some(limits) = &self.push_limits {
            front_door = front_door.with_push_limits(limits.clone());
        }
        if self.describe_routing {
            // D2: the table is swapped in by the `start`-driven describe refresh, not built
            // lazily from the (op-less) slots. Seeded empty → un-routable (404) until the
            // first successful describe fetch installs real routes (fail-closed cold start).
            front_door = front_door.into_dynamic_routing();
        }
        let front_door = Arc::new(front_door);
        ctx.mount(front_door.router());
        // The process's one push sink: `app::run` drains this slot after Build and installs
        // it on `ctx.push()`, so every producer in this process resolves its targets against
        // the sockets `/push` owns. Contributed unconditionally — the module does not know
        // (and must not decide) whether it is the monolith or the split front.
        ctx.contribute(
            push::SINK_SLOT,
            Arc::new(push_ws::LocalSink::new(front_door.push_hub())) as Arc<dyn push::Sink>,
        );
        // The inbound half of the backplane: a producer process's sender fans one ordered
        // batch out to every front over `push.deliver`, and this replays it into the same
        // hub the local sink writes to. Contributed unconditionally; `app::run` installs it
        // only where the process serves an internal edge, so the monolith (whose producers
        // are already local) never applies it.
        ctx.contribute(
            edge::EDGE_SLOT,
            push_ws::deliver_registration(front_door.push_hub()),
        );
        if let Some(shared) = &self.player_edge {
            shared.lock().unwrap().set_handler(front_door.player_handler());
        }
        // Stash the façade so `start` can eagerly validate the route table.
        let _ = self.front_door.set(front_door);
        Ok(())
    }

    /// Eager route-table validation. `start` runs after EVERY module's `init`, so all
    /// `opsapi` slot contributions are present — building the table here turns a
    /// duplicate method id, an overlapping verb+path route, or a duplicate peer
    /// provider into a loud startup failure in BOTH topologies (monolith and
    /// gateway-svc), instead of a silent last-write-wins hybrid discovered on the
    /// first request. The built table is discarded; the [`FrontDoor`] rebuilds it
    /// lazily on first request (validation has passed by then).
    async fn start(&self, ctx: &Context) -> anyhow::Result<()> {
        let front_door = self
            .front_door
            .get()
            .expect("gateway: init runs before start and sets the FrontDoor")
            .clone();
        if self.describe_routing {
            // D2 managed path: the route table comes from each peer's runtime `__describe`,
            // not the slots. The peer address SET per provider is the `PEER_SLOT` the
            // composition root's `remote::Stub`s contributed (present by now — start runs
            // after every module's init). Run one refresh SYNCHRONOUSLY so routes are ready
            // before serving AND so a collision across describe-contributed entries fails
            // startup loudly (build error propagates); a peer merely DOWN at boot is tolerated
            // (its routes are simply absent, picked up by the loop when it comes up). Then
            // spawn the periodic re-fetch.
            let peers: Vec<opsapi::PeerAddr> = ctx.slots().contributions(opsapi::PEER_SLOT);
            let mut router =
                DescribeRouter::new(front_door.clone(), peers, production_describe_fetcher());
            router.refresh_once().await?;
            // Own the loop (lifecycle constraint 8): keep both the stop sender and the join
            // handle so `stop` tears the task down instead of leaving it running past module
            // teardown with the `Arc<FrontDoor>` + per-provider `Pool`s alive.
            let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
            let task = router.spawn(stop_rx);
            *self.stop_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop_tx);
            *self.task.lock().unwrap_or_else(|e| e.into_inner()) = Some(task);
        } else {
            // Monolith/standalone: eager validation of the slot-built table (a collision is a
            // loud startup failure, not a first-request surprise). UNCHANGED.
            front_door.build_table()?;
        }
        let eviction = front_door.push_hub().spawn_invoke_limiter_eviction();
        *self.limiter_eviction.lock().unwrap_or_else(|e| e.into_inner()) = Some(eviction);
        if let Some(jwt) = self.jwt_verifier.get() {
            *self.token_pull.lock().unwrap_or_else(|e| e.into_inner()) = Some(jwt.spawn_pull());
        }
        Ok(())
    }

    /// Tears down every background resource this module owns, in this order:
    ///
    /// 0. the live `/push` WebSocket connections (`PushHub::shutdown`) — each upgraded
    ///    socket runs in a task the module spawned and OUTLIVES the HTTP drain, so
    ///    nothing else would ever end them. They are flushed a typed close within
    ///    `PUSH_STOP_GRACE` and then aborted; that grace is part of the arithmetic on
    ///    [`DESCRIBE_STOP_GRACE`], which sums the three time-bounded awaits;
    /// 0b. the `/push` invoke limiter's idle-bucket reaper and the token-state pull loop —
    ///    each aborted and joined, which completes immediately and adds nothing to the
    ///    grace arithmetic;
    /// 1. the D2 describe-refresh task (grace-then-abort, mirroring `remote::Stub::stop`):
    ///    signal, join within [`DESCRIBE_STOP_GRACE`], else abort and await the abort so the
    ///    task is not leaked;
    /// 2. the currently-installed route table's per-provider dispatch `remote::Pool`s
    ///    ([`FrontDoor::stop_pools`]) — each pool runs a probe task per instance plus a live
    ///    QUIC connection, and NOTHING releases them during teardown: the `FrontDoor` (and
    ///    through it the table and its pools) is retained by [`Gateway::front_door`], the
    ///    mounted axum router, and the player-edge handler, all of which outlive `stop`. The
    ///    Arcs do of course die when the process later returns from `main` — so what this
    ///    step buys is not leak-avoidance but a graceful per-instance CONNECTION_CLOSE to
    ///    each peer while there is still a runtime to send it on (see
    ///    [`RouteTable::stop_pools`], and [`POOL_STOP_BUDGET`] for why it is bounded).
    ///
    /// The order matters: the refresh task must be down FIRST, or a pass in flight could
    /// install a table whose adopted pools were just stopped. Both steps are bounded and
    /// their sum is checked against `MODULE_STOP_GRACE_MS` — see [`DESCRIBE_STOP_GRACE`].
    ///
    /// Safe on every path where a resource was never created (monolith/standalone routing has
    /// no task; a front door that never served has no pools; a start-unwind before `start`
    /// ran has neither): the `Option::take`/`drain` guards leave nothing behind, so a second
    /// `stop` is a no-op.
    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        if let Some(front_door) = self.front_door.get() {
            front_door.push_hub().shutdown().await;
        }
        let eviction = self.limiter_eviction.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(eviction) = eviction {
            eviction.abort();
            let _ = eviction.await;
        }
        let token_pull = self.token_pull.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(token_pull) = token_pull {
            token_pull.stop().await;
        }
        if let Some(tx) = self.stop_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(true);
        }
        // Take the handle out into a local so the std guard is dropped BEFORE the await
        // below (a `MutexGuard` is not `Send` and must never cross `.await`).
        let task = self.task.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut task) = task {
            match tokio::time::timeout(DESCRIBE_STOP_GRACE, &mut task).await {
                Ok(_) => {}
                Err(_) => {
                    // A stop fired mid-`refresh_once` cannot be observed until the pass ends
                    // (see [`DESCRIBE_STOP_GRACE`]); force the task down rather than hold the
                    // app's whole module-stop budget.
                    task.abort();
                    let _ = task.await; // await the abort so we don't leak the task
                }
            }
        }
        // Then the dispatch pools — only after the refresh task is provably down.
        if let Some(front_door) = self.front_door.get() {
            front_door.stop_pools().await;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// DescribeRouter — the D2 periodic describe re-fetch driving the dynamic table
// ---------------------------------------------------------------------------

/// Fetches one peer's `__describe` manifest given its provider name and address SET. Injected
/// so the refresh loop is testable with an in-process fake (production dials the real edge via
/// [`production_describe_fetcher`]).
type DescribeFuture = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<opsapi::DescribeManifest, opsapi::Error>> + Send>,
>;
type DescribeFetcher = Arc<dyn Fn(String, Vec<String>) -> DescribeFuture + Send + Sync>;

/// The production [`DescribeFetcher`]: builds (and reuses) one self-healing `remote::Pool`
/// per provider over its address set and calls `remote::describe` on it. A persistent per-
/// provider caller is what makes the "peer DOWN at boot, UP later" property work — the Pool
/// reconnects internally, so a later refresh's describe succeeds without rebuilding anything.
///
/// SCOPE — "DOWN at boot, UP later" is about REACHABILITY of an address already known at
/// boot, never about discovering a new one. The address set reaching this fetcher is the
/// `opsapi::PEER_SLOT` boot snapshot (see [`DESCRIBE_REFRESH_INTERVAL`]), and the pool is
/// keyed by provider and REUSED across passes — so a changed address set for an existing
/// provider is not picked up either. Deliberate for D2; a live re-resolve is out of scope.
fn production_describe_fetcher() -> DescribeFetcher {
    let callers: Arc<Mutex<HashMap<String, Arc<dyn Caller>>>> = Arc::new(Mutex::new(HashMap::new()));
    Arc::new(move |provider: String, addrs: Vec<String>| {
        let callers = callers.clone();
        Box::pin(async move {
            // Reuse this provider's caller across refreshes; build it once on first sight.
            let caller = {
                // Poison-TOLERANT (the convention elsewhere in this file), and load-bearing now
                // that a pass fetches peers in PARALLEL TASKS: this closure is what runs in those
                // tasks, so one panic under this guard would poison the mutex permanently, and a
                // bare `unwrap()` would then panic EVERY later fetch task for EVERY provider —
                // turning one bad peer into "all peers absent forever" while the process keeps
                // serving and `/readyz` stays green. Keep-last would hide it indefinitely.
                let mut map = callers.lock().unwrap_or_else(|e| e.into_inner());
                map.entry(provider.clone())
                    .or_insert_with(|| {
                        let list: remote::PeerListResolver = {
                            let addrs = addrs.clone();
                            Arc::new(move || {
                                let addrs = addrs.clone();
                                Box::pin(async move { Ok(addrs.clone()) })
                            })
                        };
                        Arc::new(remote::Pool::new(list)) as Arc<dyn Caller>
                    })
                    .clone()
            };
            remote::describe(caller.as_ref()).await
        })
    })
}

/// Builds a route table PURELY from describe data (no compile-time `<name>rpc` import): each
/// `OpManifest` becomes an `Operation` + `OpBinding` via `opsapi::databind`, and each fetched
/// provider contributes its address SET as a `PeerAddr`. `locals` is empty — every route here
/// is Remote (dispatched to the owning peer). Returns the SAME collision `Err` as the
/// slot-built path (via `build_from_parts`), so a duplicated method is loud.
///
/// **Fail-closed on the provider prefix.** A manifest may only carry the fetched peer's OWN
/// ops (`"<provider>.<op>"`); an entry under a foreign (or malformed) prefix `bail!`s the
/// whole build rather than becoming a route dispatched to a peer that does not own it. Like
/// the two collision guards in [`RouteTable::build_from_parts`], this runs on EVERY pass —
/// including the first one awaited inside `Gateway::start` — so a misbehaving peer (or a
/// codegen bug) takes the gateway down LOUDLY at boot instead of serving a half-table. This
/// is the BUILD side: a per-peer describe FETCH failure is still keep-last (see
/// [`DescribeRouter::refresh_once`]) — only a manifest we DID receive can trip this.
///
/// **What a rejection costs on a LATER pass: a FROZEN table, not a skipped swap.**
/// `refresh_once` writes each successful fetch into `last_known` BEFORE building, so a
/// rejected build leaves the bad manifest recorded while `last_built` never advances — the
/// next pass therefore sees a change, rebuilds, and is rejected again, indefinitely. ONE peer
/// emitting ONE foreign-prefix (or colliding) op freezes the WHOLE table for EVERY provider:
/// a new `#[http]` op on a healthy peer never lights up and a peer that was down at boot
/// never appears, while `/readyz` stays green (this module contributes no readiness check).
/// It is at least loud — one `tracing::error!` per [`DESCRIBE_REFRESH_INTERVAL`] — and it
/// self-clears the moment the peer stops advertising the bad entry. The guard is NOT
/// downgraded for this: serving a route to a peer that does not own it is worse than a stale
/// table. The mitigation belongs to the readiness surface already deferred in
/// [`DescribeRouter::refresh_once`] (a repeated-failure liveness signal), not here.
///
/// **KNOWN GAP — this validates the METHOD-ID dimension only.** The rest of an `OpManifest`
/// (`verb`/`path`/`auth`/`success`/`args`) is still trusted verbatim, so a buggy peer can
/// advertise a correctly-prefixed `inventory.evil` bound `POST /accounts/login` with
/// `AuthReq::None`; if `accounts` happens to be absent from `last_known` at that instant (down
/// at boot — tolerated by design) no overlapping route trips `build_from_parts` and the front
/// door serves an unauthenticated route on another provider's path. Closing that needs a
/// path-ownership rule (which prefix may claim which URL space), which does not exist today.
fn build_describe_table(
    fetched: &HashMap<String, (Vec<String>, opsapi::DescribeManifest)>,
) -> anyhow::Result<RouteTable> {
    let mut operations: Vec<Operation> = Vec::new();
    let mut bindings: Vec<OpBinding> = Vec::new();
    let mut peer_addrs: Vec<opsapi::PeerAddr> = Vec::new();
    for (provider, (addrs, manifest)) in fetched {
        for m in &manifest.ops {
            // The advertised owner (`provider_of` — the SAME split-on-first-`.` the dispatch
            // path uses to pick the peer, so this validates exactly what routing will read)
            // must be the peer we fetched from. `provider_of` returns the WHOLE method when
            // there is no `.`, so an equal comparison alone would let a dotless method
            // (`"inventory"` from peer `inventory`) or an empty op name (`"inventory."`)
            // through with no routable suffix; requiring the method to be longer than
            // `"<provider>."` rejects both. An empty provider key is rejected outright — it
            // would otherwise compare equal to the empty prefix of a method like `".op"`.
            let advertised = provider_of(&m.method);
            if provider.is_empty()
                || advertised != provider.as_str()
                || m.method.len() <= provider.len() + 1
            {
                anyhow::bail!(
                    "gateway: peer {:?} advertised method {:?} in its describe manifest — \
                     a peer may only advertise its own ops (expected prefix {:?})",
                    provider,
                    m.method,
                    format!("{provider}.")
                );
            }
            operations.push(opsapi::databind::operation(m));
            bindings.push(opsapi::databind::binding(m));
        }
        peer_addrs.push(opsapi::PeerAddr {
            provider: provider.clone(),
            addrs: addrs.clone(),
        });
    }
    RouteTable::build_from_parts(operations, bindings, Vec::new(), peer_addrs)
}

/// Drives the D2 describe-driven route table: on each pass it re-fetches every peer's
/// `__describe` (error-keeps-last per peer — a transient describe failure keeps that peer's
/// last-known routes, exactly like `remote::Pool::refresh` keeps its last instance set on a
/// resolver error), rebuilds the table, and swaps it into the [`FrontDoor`]. Built once in
/// `Gateway::start`, its first pass run synchronously (so routes are ready + a collision fails
/// startup), then [`DescribeRouter::spawn`] runs the periodic loop.
struct DescribeRouter {
    front: Arc<FrontDoor>,
    peers: Vec<opsapi::PeerAddr>,
    fetch: DescribeFetcher,
    /// Last-known-good manifest per provider (provider → (addrs, manifest)). Only successful
    /// fetches update it; a failed fetch leaves the prior entry, so the rebuilt table keeps
    /// that peer's routes until the next success (error-keeps-last).
    last_known: HashMap<String, (Vec<String>, opsapi::DescribeManifest)>,
    /// The `last_known` snapshot the CURRENTLY-installed table was built from (`None` until the
    /// first build). A pass whose `last_known` is unchanged skips the rebuild+swap entirely —
    /// so in steady state (describe stable) the installed table (and its permanent per-provider
    /// dispatch `Pool`s + round-robin cursors, the C2 no-evict invariant) survives untouched;
    /// only an actual describe change (a peer appearing, an op added/removed) rebuilds.
    last_built: Option<HashMap<String, (Vec<String>, opsapi::DescribeManifest)>>,
}

impl DescribeRouter {
    fn new(front: Arc<FrontDoor>, peers: Vec<opsapi::PeerAddr>, fetch: DescribeFetcher) -> Self {
        DescribeRouter {
            front,
            peers,
            fetch,
            last_known: HashMap::new(),
            last_built: None,
        }
    }

    /// One re-fetch pass: fetch each peer's describe (keep-last on failure), rebuild the table
    /// from all last-known manifests, and swap it in. A describe FETCH failure is tolerated
    /// (logged, that peer keeps its prior routes / stays absent if never seen). A BUILD
    /// rejection (a method collision, or a peer advertising a foreign provider prefix) is
    /// returned as `Err` so the synchronous first pass can fail startup loudly; the periodic
    /// loop logs it and keeps the last good table (no swap) — and, since the offending
    /// manifest is already in `last_known` while `last_built` did not advance, keeps failing
    /// every pass until that peer stops advertising it (the frozen-table cost spelled out in
    /// [`build_describe_table`]). Unchanged providers keep their warm dispatch pool + cursor
    /// across the swap (see below) — a change to ONE peer never evicts the others (C2 no-evict
    /// at the refresh boundary).
    ///
    /// The pass is BOUNDED: every peer's fetch is spawned at once and each is capped at
    /// [`DESCRIBE_PEER_TIMEOUT`], so the whole pass — including the one awaited by
    /// `Gateway::start` — is ONE wave ending within 6s for any number of peers, never the 30s
    /// `EDGE_STREAM_GRACE` a stalled peer used to impose. The per-peer bound clears a cold QUIC dial rather than cutting into
    /// it — see [`DESCRIBE_PEER_TIMEOUT`] for that floor, and for why there is no separate
    /// whole-pass budget.
    async fn refresh_once(&mut self) -> anyhow::Result<()> {
        // Results land here indexed BY PEER POSITION, not by completion order, and are applied to
        // `last_known` afterwards in `self.peers` order. Concurrency must not become an ordering
        // input: if two `PeerAddr` contributions named the same provider, "who wins" would
        // otherwise depend on which fetch happened to finish first (and the pass would be
        // nondeterministic across runs). Applying in peer order keeps the serial semantics —
        // last contribution for a provider wins — exactly as before.
        let mut fetched: Vec<Option<opsapi::DescribeManifest>> =
            (0..self.peers.len()).map(|_| None).collect();
        // `JoinSet` (as in [`RouteTable::stop_pools`]) rather than a `futures` combinator: this
        // crate has no `futures` dependency, and the set aborts every still-running fetch when it
        // drops — so a `Gateway::stop` that force-aborts the loop mid-pass leaves nothing behind.
        let mut set: tokio::task::JoinSet<(usize, Option<opsapi::DescribeManifest>)> =
            tokio::task::JoinSet::new();
        // Task id → peer index, so a panicking fetcher can still be reported by provider name
        // (the panic payload takes the return value, index included, with it).
        let mut ids: HashMap<tokio::task::Id, usize> = HashMap::new();
        // Every peer is spawned before the first join: the window is the peer set itself, so a
        // pass is one wave by construction (see [`DESCRIBE_PEER_TIMEOUT`]).
        for (idx, p) in self.peers.iter().enumerate() {
            let provider = p.provider.clone();
            let addrs = p.addrs.clone();
            let fetch = self.fetch.clone();
            let handle = set.spawn(async move {
                // The bound lives HERE, in the pass owner: `remote::describe` has no timeout
                // of its own and the server side only gives up at `EDGE_STREAM_GRACE` (30s).
                let call = fetch(provider.clone(), addrs);
                match tokio::time::timeout(DESCRIBE_PEER_TIMEOUT, call).await {
                    Ok(Ok(manifest)) => (idx, Some(manifest)),
                    // ONE keep-last branch for both per-peer failure modes: an errored fetch
                    // and a timed-out fetch are the same thing to the table — this peer is
                    // ABSENT for this pass, so it keeps its prior manifest (or stays unseen).
                    Ok(Err(e)) => {
                        tracing::warn!(
                            provider = %provider,
                            error = %e,
                            "gateway: describe fetch failed; keeping this peer's \
                             last-known routes"
                        );
                        (idx, None)
                    }
                    Err(_elapsed) => {
                        tracing::warn!(
                            provider = %provider,
                            timeout_ms = DESCRIBE_PEER_TIMEOUT.as_millis(),
                            "gateway: describe fetch timed out; keeping this peer's \
                             last-known routes"
                        );
                        (idx, None)
                    }
                }
            });
            ids.insert(handle.id(), idx);
        }
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((idx, manifest)) => fetched[idx] = manifest,
                Err(e) => {
                    // A panicking fetcher is a per-peer failure like any other (keep-last), not a
                    // reason to fail the pass — the injected fetcher is the only code that can
                    // panic here, and one bad peer must not take the route table down.
                    //
                    // KNOWN GAP (readiness surface, deliberately NOT decided here): a REPEATED
                    // task-level failure is a different animal from a repeated fetch error — it
                    // means the pass machinery itself is broken, and keep-last hides it behind a
                    // stale-but-plausible table with `/readyz` still green. Whether that deserves
                    // a liveness signal (a readiness check, a counter) is a readiness-surface
                    // decision beyond this bound; only the log records it today.
                    let provider = ids
                        .get(&e.id())
                        .map(|i| self.peers[*i].provider.as_str())
                        .unwrap_or("<unknown>");
                    tracing::error!(
                        provider = %provider,
                        error = %e,
                        "gateway: describe fetch task failed; keeping this peer's last-known routes"
                    );
                }
            }
        }
        for (idx, p) in self.peers.iter().enumerate() {
            if let Some(manifest) = fetched[idx].take() {
                self.last_known
                    .insert(p.provider.clone(), (p.addrs.clone(), manifest));
            }
        }
        // Nothing changed since the installed table was built → keep it (and its permanent
        // pools/cursors). `last_built` is `None` on the first pass, so the initial build (and
        // its collision check) always runs.
        if self.last_built.as_ref() == Some(&self.last_known) {
            return Ok(());
        }
        let table = build_describe_table(&self.last_known)?;
        // C2 no-evict at the refresh boundary: `install_table` swaps the WHOLE table `Arc`, so a
        // naive rebuild would drop EVERY provider's warm `remote::Pool` (and reset its round-
        // robin cursor to 0) whenever ANY one provider's describe changes — the exact eviction
        // the pool caching forbids, triggered by the feature's own primary path (peer B appears
        // → its change must not cool peer A's pool). So harvest the currently-installed table's
        // per-provider caller for every provider whose (addrs, manifest) is UNCHANGED and seed
        // the new table's `remotes` with it — that Arc IS the live `Pool`, so its instances +
        // cursor survive. Only a provider whose describe/addrs actually changed (re)dials, and
        // then lazily on its next request. `flights` stay empty (transient dial coordination,
        // self-GC); a provider never seen (`adopt_remote` `false`) simply builds lazily as before.
        // The adoption carries the pool's TEARDOWN handle across too, so a pool that survives
        // rebuilds stays reachable for `Gateway::stop` (see [`RouteTable::adopt_remote`]).
        if let Some(prev) = &self.last_built {
            let installed = self.front.table();
            for (provider, entry) in &self.last_known {
                if prev.get(provider) == Some(entry) {
                    table.adopt_remote(provider, &installed);
                }
            }
        }
        self.front.install_table(Arc::new(table));
        self.last_built = Some(self.last_known.clone());
        Ok(())
    }

    /// Spawns the periodic re-fetch loop on the [`DESCRIBE_REFRESH_INTERVAL`] cadence. A build
    /// collision on a later pass is logged and skips the swap (keep-last) — it cannot retro-
    /// actively fail an already-serving process, but it never installs a corrupt table either.
    ///
    /// Returns the [`tokio::task::JoinHandle`] so the OWNING module (`Gateway`) can join or
    /// abort it in `stop` — a detached task would keep re-fetching every peer's describe (and
    /// keep its describe-FETCHER pools' connections + probe tasks alive, since those DO drop
    /// with the task) past module teardown. The DISPATCH pools are a separate ownership
    /// problem: they live in the installed `RouteTable`, which the `FrontDoor` — retained by
    /// `Gateway::front_door`, the axum router and the player handler — keeps alive well past
    /// this task, so `Gateway::stop` stops them explicitly via [`FrontDoor::stop_pools`].
    /// `stop_rx` is observed only between passes; see [`DESCRIBE_STOP_GRACE`].
    fn spawn(
        mut self,
        mut stop_rx: tokio::sync::watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(DESCRIBE_REFRESH_INTERVAL);
            // The first tick fires immediately; skip it — the synchronous `refresh_once` in
            // `Gateway::start` already ran one pass before serving began.
            ticker.tick().await;
            loop {
                tokio::select! {
                    // `biased`: stop ALWAYS wins a tie. `tokio::time::interval` defaults to
                    // `MissedTickBehavior::Burst`, so after a pass longer than
                    // `DESCRIBE_REFRESH_INTERVAL` the ticker is backlogged and `tick()` is
                    // immediately ready on every loop entry; an unbiased `select!` picks
                    // uniformly at random among ready branches, which would start ANOTHER
                    // pass instead of stopping with probability ~0.5 — a nondeterministic
                    // graceful stop that then force-aborts at `DESCRIBE_STOP_GRACE`.
                    biased;
                    // `changed()` also resolves (as `Err`) when the sender is dropped —
                    // i.e. the owning `Gateway` is gone. Either way the loop must end,
                    // so both outcomes break rather than spin on a closed channel.
                    _ = stop_rx.changed() => break,
                    _ = ticker.tick() => {}
                }
                if let Err(e) = self.refresh_once().await {
                    tracing::error!(
                        error = %e,
                        "gateway: describe route rebuild rejected (collision or foreign \
                         provider prefix); the last table stays installed and every later \
                         pass will fail the same way until the offending peer stops \
                         advertising it — see build_describe_table"
                    );
                }
            }
        })
    }
}

// ---------------------------------------------------------------------------
// The per-request HTTP front handler
// ---------------------------------------------------------------------------

async fn handle(front: Arc<FrontDoor>, peer: Option<SocketAddr>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let method = parts.method.as_str();
    let path = parts.uri.path();

    // Capture ONE table snapshot for the whole request — match AND dispatch run against the
    // same `Arc`, so a describe re-fetch swapping the table mid-request can never dispatch an
    // op matched in t1 against t2's pools/peers (no TOCTOU). `table()` returns an owned `Arc`,
    // so no `.clone()` is needed.
    let table = front.table();

    // (1) Match. A non-operation route is offered to the HTTP passthrough (Go's
    // reverse proxy: `/admin`, `/accounts/epic`, `/accounts/oidc` are HTML/browser flows
    // served by another process) — the body is still unconsumed, so the proxy streams it. When
    // no prefix is configured the passthrough returns 404, exactly as before. A proxied
    // request is labelled with its prefix pattern (e.g. `/admin/*`) so `metrics` records
    // it under one bounded series rather than the fixed `"unmatched"`.
    let (op, binding, path_args) = match table.find(method, path) {
        Some((route, args)) => (route.op.clone(), route.binding.clone(), args),
        None => {
            let proxy_pattern = front.proxy.pattern_for(path);
            let mut resp = front.proxy.forward(parts, body, peer).await;
            stamp_route_pattern(&mut resp, proxy_pattern);
            return resp;
        }
    };

    // Every response past a successful match — success, auth failure, decode/dispatch
    // error alike — is stamped with the op's route PATTERN (`op.path`, e.g. `/characters`
    // or `/characters/{id}`), which `metrics::record` reads in place of the absent
    // `MatchedPath` (the front door dispatches from an axum fallback).
    let pattern = op.path.clone();
    let mut resp =
        dispatch_matched_op(&front, &table, op, binding, path_args, parts.headers, body).await;
    stamp_route_pattern(&mut resp, Some(pattern));
    resp
}

/// Steps (2)–(6) for a matched operation: key check → auth-once → decode → dispatch →
/// encode. Split out of [`handle`] so the caller can stamp the route-pattern label on
/// EVERY outcome (including an early key/auth/decode failure) at one place.
async fn dispatch_matched_op(
    front: &FrontDoor,
    table: &RouteTable,
    op: Operation,
    binding: OpBinding,
    path_args: PathArgs,
    headers: HeaderMap,
    body: Body,
) -> Response {
    // (2)+(3) Credential admission: the api-key check (post-match, pre-auth —
    // Decision 5's exact three-way, `AuthReq::None` included) THEN, for an AuthPlayer
    // op, the auth-once bearer verify — the WHOLE thing bounded by the process's
    // admission budget via [`FrontDoor::admit`], so a hung apikeys/accounts backend
    // surfaces as the existing 503 class instead of pinning the handler. The denial →
    // HTTP mapping is byte-identical to the pre-admit split paths.
    let identity = match front
        .admit(
            api_key_header(&headers).as_deref(),
            bearer(&headers).as_deref(),
            op.auth,
            KeyCheck::Policy(&op.method),
        )
        .await
    {
        Ok(id) => id,
        Err(denial) => return admission_denial_response(&denial),
    };

    // (4) Decode: bounded body + matched wildcards → the wire request both backends consume.
    let body_bytes = match axum::body::to_bytes(body, MAX_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => return error_response(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"),
    };
    let body_opt: Option<&[u8]> = if body_bytes.is_empty() {
        None
    } else {
        Some(body_bytes.as_ref())
    };
    let wire_req = match (binding.decode)(body_opt, &path_args) {
        Ok(r) => r,
        Err(e) => return op_error_response(&e),
    };

    // (5) Dispatch on the topology-correct backend (Local in-process, else the Remote
    // peer over its self-healing round-robin pool — the pool recovers a dead instance
    // internally, so it is never evicted on a call error).
    let wire_resp = match table.dispatch(&op, identity, wire_req).await {
        Ok(r) => r,
        Err(e) => return op_error_response(&e),
    };

    // (6) Reduce the wire response to the external HTTP body + status.
    match (binding.encode)(&wire_resp) {
        // A non-OK domain outcome surfaces as an encode-Err carrying its Status.
        Err(e) => op_error_response(&e),
        // Ok → the op's declared success code with the domain-only body (may be empty).
        Ok((body, _status)) => success_response(op.success, body),
    }
}

// ===========================================================================
// Tests
// ===========================================================================
#[cfg(test)]
mod tests;
