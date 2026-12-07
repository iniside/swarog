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
mod describe;
mod front;
mod keys;
mod proxy;
mod push_ws;
mod reply;
mod route;
mod route_table;
mod verifier;

#[cfg(test)]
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
use opsapi::{OpBinding, Operation, PathArgs};
#[cfg(test)]
use opsapi::Caller;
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
pub(crate) use describe::*;
pub use backend::{LocalBackend, OperationBackend, RemoteBackend};
pub use front::FrontDoor;
pub use push_ws::PushLimits;
pub use keys::{AllowAllKeyVerifier, KeyVerifier, LookupUnavailable, RealKeyVerifier};
pub use verifier::{DevSessionVerifier, JwtVerifier, SessionVerifier, VerifyUnavailable};

use keys::KeyCheck;
#[cfg(test)]
use keys::{KeyDenial, check_api_key};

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
