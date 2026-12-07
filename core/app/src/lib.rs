//! `app` — the reusable boot sequence shared by every `*-svc` entrypoint (port of
//! Go's `internal/app/app.go`). Each binary builds its OWN static list of modules
//! (importing only that service's crates — Cargo/the linker then drops every module
//! a binary never names) and hands it to [`run`]. `run` owns the machinery: open the
//! DB, wire the lifecycle [`Context`], two-phase Build, Migrate, Start, an axum HTTP
//! server, an optional QUIC edge listener, and graceful shutdown. It knows NOTHING
//! about which modules exist — the entrypoint decides the topology by choosing what
//! to pass in.
//!
//! This is the top wiring layer: it may depend on `edge`/`bus` (they never depend on
//! it), and it lives ABOVE `lifecycle` so [`validate_requires`] — a topology concern
//! — stays here rather than in the foundation.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use anyhow::Context as _;
use axum::http::StatusCode;
use axum::routing::get;
use lifecycle::{App, Context, Module};
use sqlx::PgPool;

mod config;
mod tls;

pub use config::{Config, DEFAULT_PIPE_CLIENTS, DEFAULT_PIPE_TX_CONNECTIONS};
pub(crate) use config::{
    env_rate_pair, normalize_mailto, pool_options, to_bind_addr, validate_pool_max,
    RateZeroPolicy,
};
// `DEFAULT_DB_POOL_MAX`, `DEFAULT_DSN`, `DEFAULT_LISTEN_ADDR`, `MIN_DB_POOL_MAX`,
// `RateParseError`, `ResolvedRate`, `parse_rate`, `resolve_rate`, `resolve_pool_max`,
// `resolve_pipe` and `normalize_addr` are named only by the cfg(test) test modules.
#[cfg(test)]
pub(crate) use config::{
    normalize_addr, parse_rate, resolve_pipe, resolve_pool_max, resolve_rate, RateParseError,
    ResolvedRate, DEFAULT_DB_POOL_MAX, DEFAULT_DSN, DEFAULT_LISTEN_ADDR, MIN_DB_POOL_MAX,
};

pub use tls::{PemFiles, TlsFront, TlsFronts};
pub(crate) use tls::{HttpsTls, resolve_https_tls, resolve_player_tls};

/// Per-check budget for `/readyz` (the baseline DB ping AND each contributed
/// `httpmw::ReadyCheck`, individually) — no env knob, a readiness-probe budget is not a
/// tuning surface (config-as-code/anti-magic). LB probe timeouts are typically 5-10s, so
/// 2s per check keeps even DB-ping + a couple of checks comfortably under budget.
/// Deliberate trade-off: the bound on the DB ping INCLUDES pool-acquire wait, so a
/// pool-saturation spike now yields a fast 503 (instance pulled from rotation while busy)
/// instead of waiting out the contention — for a readiness probe, "busy to the point of a
/// 2s acquire wait" IS not-ready. Chosen, not accidental.
const READY_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// `/readyz` flags the durable plane when no worker completed a healthy pass for
/// this long — ~30 ticks of the workers' 1s poll floor plus slack for a slow
/// pass, so a transient error never flaps readiness.
const DELIVERY_STALL_MAX: std::time::Duration = std::time::Duration::from_secs(30);

fn retention_stall_message(stall_after: std::time::Duration) -> String {
    format!("asyncevents retention sweep has not succeeded in >{stall_after:?}")
}

/// Freezes readiness membership after every wiring-time contributor has run. The
/// cloned checks still execute their live closures on every request.
fn snapshot_readiness_checks(ctx: &Context) -> Vec<httpmw::ReadyCheck> {
    ctx.contributions(httpmw::READINESS_SLOT)
}

/// Picks the one sink a process installs on its [`push::Push`] handle, or `None`.
///
/// Split out from `run` so the decision has a zero-I/O authority the tests execute
/// directly (same reason as [`validate_pool_max`]): the two-sink arm is otherwise
/// reachable only by booting a real fleet. Zero is legal and common — most split
/// processes host neither the front door's local sink nor a backplane sender, and their
/// `send` answers `NoSink`. Two is a wiring bug with no right answer, so it fails
/// startup instead of silently picking one.
fn select_push_sink(
    sinks: Vec<Arc<dyn push::Sink>>,
) -> anyhow::Result<Option<Arc<dyn push::Sink>>> {
    if sinks.len() > 1 {
        anyhow::bail!(
            "{} push sinks contributed to push::SINK_SLOT; a process resolves a target one \
             way — host the front door's local sink or a backplane sender, never both",
            sinks.len()
        );
    }
    Ok(sinks.into_iter().next())
}

/// Asserts every module's declared [`Module::requires`] is satisfied by a provider
/// present in this process's module set — a real module OR a remote stub (both
/// report the dependency name from [`Module::name`]). A gap is a wiring bug in the
/// entrypoint's static list, better loud at startup than a `require` panic deep in
/// Build. Kept HERE, not in `lifecycle`, because "is the process's module set
/// complete?" is a topology concern the boot layer owns.
pub fn validate_requires(modules: &[Box<dyn Module>]) -> anyhow::Result<()> {
    let present: std::collections::HashSet<&str> = modules.iter().map(|m| m.name()).collect();
    for m in modules {
        for dep in m.requires() {
            if !present.contains(dep.as_str()) {
                anyhow::bail!(
                    "module {:?} requires {:?}, but no provider is present in this process",
                    m.name(),
                    dep,
                );
            }
        }
    }
    Ok(())
}

/// Applies every [`edge::EdgeReg`] contributed to [`edge::EDGE_SLOT`] onto `server`,
/// returning how many were applied. Called by [`run`] after Build (so every module's
/// `init` has contributed) and before `listen` — and ONLY when this process actually
/// has an internal edge server; the monolith never calls it, so the contributions
/// are silently dropped there. Each registration is one-shot ([`edge::EdgeReg::apply`]
/// consumes the closure), so a re-drain cannot double-register.
fn apply_edge_registrations(ctx: &Context, server: &mut edge::Server) -> usize {
    let regs = ctx.contributions::<edge::EdgeReg>(edge::EDGE_SLOT);
    for reg in &regs {
        reg.apply(server);
    }
    regs.len()
}

/// Registers the ONE reserved [`opsapi::DESCRIBE_METHOD`] op on this process's internal
/// edge, serving the union of every module's [`opsapi::DESCRIBE_SLOT`] contribution
/// ([`opsapi::DescribeManifest::concat`]) — the SERVE side of routing-as-data (D1.5b),
/// so a managed gateway (D2) can fetch each peer's `#[http]` manifest at runtime instead
/// of importing its `<name>rpc` glue at compile time. Returns the concatenated manifest
/// it registered.
///
/// Called by [`run`] ONLY when this process serves an internal edge (the same gate as
/// [`apply_edge_registrations`]), and EXACTLY ONCE per process — regardless of how many
/// `#[http]` modules co-host here. That is the whole point of aggregating DATA in a slot
/// and registering in `app` rather than letting each module call
/// [`edge::Server::register_describe`] itself: the reserved `__describe` is a single wire
/// name, and `register_describe` reuses [`edge::Server::handle`], which PANICS on a
/// duplicate — so a per-module registration would be a loud boot failure on any process
/// with ≥2 `#[http]` modules (today's monolith serves no edge, but a future multi-domain
/// edge process must not become a landmine). One registration per process is
/// collision-free by construction and still exposes the process's whole HTTP surface.
///
/// Registered UNCONDITIONALLY on an edge-serving process even when the manifest is empty
/// (a wire-only svc): every edge peer then answers `__describe` uniformly, so a managed
/// gateway can dial it on any peer and get an authoritative (possibly empty) route set
/// rather than an `UnknownMethod → NotFound` it must special-case.
fn register_process_describe(ctx: &Context, server: &mut edge::Server) -> opsapi::DescribeManifest {
    let manifest = opsapi::DescribeManifest::concat(
        ctx.contributions::<opsapi::DescribeManifest>(opsapi::DESCRIBE_SLOT),
    );
    server.register_describe(manifest.clone());
    manifest
}

/// gRPC status UNAVAILABLE (14), the code a gRPC client retries on.
const GRPC_UNAVAILABLE: &str = "14";

/// The whole-request timeout [`run`] wraps the served router in (`HTTP_REQUEST_TIMEOUT_MS`):
/// it bounds request-received to response-started. A request whose `content-type` starts
/// with `application/grpc` gets a trailers-only HTTP 200 with `grpc-status: 14`
/// (UNAVAILABLE) on elapse, because a gRPC client maps a bare HTTP error status to UNKNOWN.
/// Every other request gets an empty **408**: the request never produced an answer, it
/// did not reach a failed upstream, so it is not a 504.
async fn request_timeout(
    axum::extract::State(timeout): axum::extract::State<std::time::Duration>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    let grpc = req
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/grpc"));
    match tokio::time::timeout(timeout, next.run(req)).await {
        Ok(resp) => resp,
        Err(_) if grpc => {
            let mut resp = axum::response::Response::new(axum::body::Body::empty());
            let headers = resp.headers_mut();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/grpc"),
            );
            headers.insert("grpc-status", axum::http::HeaderValue::from_static(GRPC_UNAVAILABLE));
            headers.insert(
                "grpc-message",
                axum::http::HeaderValue::from_static("request timed out"),
            );
            resp
        }
        Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
    }
}

/// Applies every [`httpmw::HttpLayer`] contributed to [`httpmw::LAYER_SLOT`] onto `router`,
/// in CONTRIBUTION ORDER (first contributed = innermost, last = outermost), returning the
/// wrapped router. Called by [`run`] AFTER the merged router is rate-limited, so a
/// contributed layer (the `metrics` recorder) wraps the limiter and records the `429`s it
/// issues. Each contribution is one-shot ([`httpmw::HttpLayer::apply`] consumes the
/// closure), so a re-drain cannot double-wrap. A process with no contributor (none list the
/// `metrics` module) gets the router back unchanged.
fn apply_http_layers(ctx: &Context, mut router: axum::Router) -> axum::Router {
    let layers = ctx.contributions::<httpmw::HttpLayer>(httpmw::LAYER_SLOT);
    for layer in &layers {
        router = layer.apply(router);
    }
    if !layers.is_empty() {
        tracing::info!(applied = layers.len(), "applied contributed HTTP layers");
    }
    router
}

/// Boots a service from a static list of modules. Opens the DB (when configured),
/// wires the lifecycle [`Context`], then, in EXACTLY this order:
///
/// 1. open a [`PgPool`] from `cfg.database_url` — SKIPPED when it is `None` (a
///    pure-transport process like `gateway-svc` owns no schema),
/// 2. construct the durable-events plane ([`asyncevents::Plane`]) AND the broadcast
///    cache-invalidation plane ([`invalidation::InvalidationPlane`]) iff a pool was
///    opened — both process infrastructure owned HERE, like the HTTP/edge planes,
///    never a module — then build the [`Context`]: DB-backed with the durable plane's
///    transport injected at construction ([`Context::with_db_and_transport`]) and the
///    invalidation handle swapped in ([`Context::with_invalidation`]), or DB-less (no
///    planes; any `on_tx`/`register` there is inert),
/// 3. [`validate_requires`] — fail loud on an incomplete module set,
/// 4. [`App::build`] (two-phase register → init), with the plane's worker-health
///    probe contributed to `/readyz`,
/// 5. the plane's own-schema migration, then [`App::migrate`] — the event log
///    exists before any module's first `emit_tx`,
/// 6. [`App::start`], then the invalidation plane's start (each refresh callback's
///    first run synchronously — fail loud — then its NOTIFY listener + poll), THEN
///    the durable plane's start (subscription reconcile — the snapshot is taken
///    AFTER all module inits and stub registers — pull workers, NOTIFY wake-up,
///    metrics): invalidation must win this race so a durable handler can never read
///    a cold replica-local cache. This is the OPPOSITE order from teardown (step 10
///    below halts the durable plane before the invalidation plane) — do not "fix"
///    one order to match the other; they are deliberately asymmetric.
/// 7. if `edge_server` is `Some`, bind the internal mutual-TLS QUIC listener on the
///    shared dev CA, and if `player_server` is `Some`, bind the player-facing
///    server-cert-only QUIC listener with the certificate resolved at boot (its own
///    PEM files, else the HTTPS front's files or ACME resolver, else a dev CA leaf) —
///    both AFTER build (so every handler a module registered during init exists),
/// 8. serve HTTP (the router the modules merged into the [`Context`], plus
///    `/healthz`/`/readyz`) on `cfg.listen_addr` — `/readyz` pings the DB only when a
///    pool exists, else answers a plain 200; when [`Config::with_tls`] set an HTTPS
///    [`TlsFront`], the same router is served over rustls instead ([`serve_https`]),
///
/// 9. block until SIGINT (Ctrl-C — cross-platform),
/// 10. graceful shutdown: stop accepting HTTP → drain-then-close the player listener
///     ([`edge::RunningServer::shutdown`]: stop admitting new connections/streams,
///     wait up to `EDGE_DRAIN_GRACE_MS` — default 5000ms — for in-flight handlers to
///     finish, then abort stragglers) → the same drain for the internal edge listener
///     → stop the durable plane (delivery halts before anything tears down) → stop
///     the invalidation plane → drain the bus → [`App::stop`] (reverse registration
///     order). The bus drains BEFORE any module `stop`, so a stopping module never
///     emits.
///
/// `modules` is the WHOLE topology of this process — real modules plus any remote
/// stubs standing in for peers. `edge_server` is `None` for an all-local process and
/// `Some` only when this process exposes edge-backed services; `player_server` is
/// `Some` only when this process fronts external players over QUIC (the gateway).
///
/// The INTERNAL edge server is wired topology-blind: domain modules contribute
/// [`edge::EdgeReg`] registrations to [`edge::EDGE_SLOT`] unconditionally during
/// `init`, and `run` applies them here — after Build, before `listen` — iff the
/// entrypoint passed an edge server. In the monolith the contributions are simply
/// never applied; no module holds an `Option<edge::Server>` or knows the topology.
///
/// The PLAYER server is still passed as an `Arc<Mutex<…>>` — the SAME handle the
/// hosting module (`gateway::with_player_edge`) was constructed with, so its `init`
/// can install the dispatch handler onto it during Build. After Build completes,
/// `run` takes the fully-wired server out of the shared handle (via
/// `std::mem::take`, the module never touches it again) and `listen`s it.
pub async fn run(
    cfg: Config,
    modules: Vec<Box<dyn Module>>,
    edge_server: Option<Arc<Mutex<edge::Server>>>,
    player_server: Option<Arc<Mutex<edge::PlayerServer>>>,
) -> anyhow::Result<()> {
    // 1. Open the pool when a DSN is configured; a pure-transport process (no DSN)
    //    skips it. `PgPool::connect` establishes an initial connection, so an
    //    unreachable DB fails here (Go's explicit ping equivalent).
    let pool = match &cfg.database_url {
        Some(dsn) => {
            // Fail closed BEFORE opening the pool: a sub-floor max_connections would
            // otherwise hang the two-phase migrate rather than error (see
            // [`validate_pool_max`]). The cap itself is topology-driven — the split
            // fleet lowers it so 12 DB processes fit one local Postgres.
            validate_pool_max(cfg.db_pool_max)?;
            Some(
                pool_options(&cfg)
                    .connect(dsn)
                    .await
                    .with_context(|| format!("open db {dsn}"))?,
            )
        }
        None => None,
    };
    let pipe = match &cfg.database_url {
        Some(dsn) => Some(
            pgpipe::Pipe::new(dsn, cfg.pipe.clone()).context("pgpipe construction failed")?,
        ),
        None => None,
    };

    // 2. Construct the durable-events plane iff the process has a DB (DB ⇔ plane —
    //    the transport must share the caller's transaction, so it is constitutively
    //    co-hosted; a DB-less process hosts none). The plane's LISTEN connection gets
    //    the SAME authoritative DSN the pool opened — never a second env read.
    let mut plane = match (&pool, &cfg.database_url) {
        (Some(p), Some(dsn)) => Some(asyncevents::Plane::new(p.clone(), dsn.clone())?),
        _ => None,
    };

    //    The broadcast cache-invalidation plane, same DB ⇒ plane rule (a DB-less process
    //    hosts no cache consumers). It carries no durable checkpoint: it promises
    //    FRESHNESS (a committed change re-runs every registered refresh), not delivery.
    //    Its handle is injected at `Context` construction so a module's wiring-time
    //    `ctx.invalidation().register` records onto the plane; it starts after module
    //    start (the snapshot must see every registration) and stops before module stop.
    let mut invalidation = match (&pool, &cfg.database_url) {
        (Some(_), Some(dsn)) => Some(
            invalidation::InvalidationPlane::new(dsn.clone())
                .context("invalidation plane construction failed")?,
        ),
        _ => None,
    };

    //    Wire the shared context; the same Arc is handed to App (which drives the
    //    modules) and kept here for the router + bus drain. DB-backed with the
    //    plane's transport injected AT CONSTRUCTION (so every module's wiring-time
    //    on_tx finds a live durable plane) and the invalidation handle swapped in,
    //    DB-less and plane-less otherwise.
    let ctx = Arc::new(match (pool.clone(), &plane, &invalidation, &pipe) {
        (Some(p), Some(pl), Some(inv), Some(pp)) => {
            Context::with_db_and_transport(p, pl.transport())
                .with_invalidation(inv.handle())
                .with_pipe(pp.clone())
        }
        _ => Context::new(),
    });

    // 3. Fail loud if this process's module set is internally incoherent.
    validate_requires(&modules)?;

    // 4. Two-phase Build (all registers before any init). The per-module stop
    //    deadline (`MODULE_STOP_GRACE_MS`, read HERE not by any module) bounds each
    //    module's `stop` so one hung module can't stall teardown.
    let mut app = App::new(ctx.clone()).with_stop_grace(cfg.module_stop_grace);
    for m in modules {
        app.add(m);
    }
    app.build().context("startup failed")?;

    // 4b. Install the process's push sink. It can only happen HERE: a sink reaches
    //     `push::SINK_SLOT` from a module's `init`, so the slot is empty before Build,
    //     and a module's `start` may already push, so it must be live before step 6.
    if let Some(sink) = select_push_sink(ctx.contributions(push::SINK_SLOT))? {
        ctx.push().install(sink);
    }

    // The plane's worker-health probe joins `/readyz`: a process whose pull
    // workers died (panic) OR whose workers are alive but persistently failing
    // (reconnect/error loop — `dead` never flips there) must stop taking traffic
    // that expects their effects. 30s ≈ 30 ticks of the 1s poll floor plus slack
    // for a slow pass, so a transient error never flaps readiness.
    if let Some(p) = &plane {
        let liveness = p.liveness();
        ctx.contribute(
            httpmw::READINESS_SLOT,
            httpmw::ReadyCheck::new("asyncevents-worker", move || {
                let liveness = liveness.clone();
                async move {
                    if liveness.dead() {
                        Err("asyncevents worker task died".to_string())
                    } else if liveness.delivery_stalled(DELIVERY_STALL_MAX) {
                        Err(format!(
                            "asyncevents workers have not completed a healthy pass in >{}s",
                            DELIVERY_STALL_MAX.as_secs()
                        ))
                    } else {
                        Ok(())
                    }
                }
            }),
        );
        // The retention GC task gets its OWN named check, never the delivery
        // `dead` flag: a GC outage is storage growth, not a serving outage, and
        // per-task isolation keeps the failing surface visible by name.
        let liveness = p.liveness();
        let retention_stall_after = p.retention_stall_after();
        ctx.contribute(
            httpmw::READINESS_SLOT,
            httpmw::ReadyCheck::new("asyncevents-retention", move || {
                let liveness = liveness.clone();
                async move {
                    if liveness.retention_dead() {
                        Err("asyncevents retention task died".to_string())
                    } else if liveness.retention_stalled(retention_stall_after) {
                        Err(retention_stall_message(retention_stall_after))
                    } else {
                        Ok(())
                    }
                }
            }),
        );
    }

    // The QUIC transport's buffer, loss and congestion series (and, on Linux, the
    // namespace's UDP receive-buffer drops) ride the same scrape as every other series.
    for collector in edge::quic_collectors() {
        let _ = metrics::register(collector);
    }

    // The invalidation plane's freshness probe joins `/readyz`: a cache whose refresh
    // callback has not succeeded for 60s is stale, so the process stops taking traffic
    // that expects fresh reads. (Before `start` seeds the clock the set is empty ⇒ ready,
    // but HTTP serves only after `start`, so that window is never observable.)
    if let Some(p) = &pipe {
        for collector in p.collectors() {
            if let Err(err) = metrics::register(collector) {
                tracing::warn!(%err, "pgpipe metrics collector not registered");
            }
        }
    }
    if let Some(p) = &invalidation {
        // Register the plane's series into the process's private registry (it can't
        // depend on core/metrics itself — see the plane's Cargo.toml).
        for collector in p.collectors() {
            let _ = metrics::register(collector);
        }
        let health = p.readiness();
        ctx.contribute(
            httpmw::READINESS_SLOT,
            httpmw::ReadyCheck::new("invalidation", move || {
                let health = health.clone();
                async move {
                    let stale = health.stale(invalidation::STALE_AFTER);
                    if stale.is_empty() {
                        Ok(())
                    } else {
                        Err(format!("invalidation callbacks stale >60s: {}", stale.join(", ")))
                    }
                }
            }),
        );
    }

    // Module register/init is complete and the app-owned plane checks above are the
    // final readiness contributors. Snapshot the typed slot now so a forged-key type
    // conflict fails during boot wiring, never on a `/readyz` request. ReadyCheck is a
    // cloneable Arc-backed handle; its closure remains live when invoked per request.
    let readiness_checks = snapshot_readiness_checks(&ctx);

    // 5. Own-schema migrations — the plane's first (a module's first emit_tx must
    //    find `asyncevents.append_event`), then 6. background work: modules first,
    //    then the plane (its subscription snapshot must see every wiring-time on_tx).
    //
    //    Everything from here through the end of HTTP serve is fallible and runs
    //    inside ONE block: its `Err` falls through to the SAME ordered teardown the
    //    happy path uses (see [`ordered_teardown`]), truncated to what was actually
    //    created/started, so a partial startup never strands started modules, plane
    //    workers, the scheduler's advisory lock, or an open listener. Listener
    //    handles land in these outer slots the moment they exist so a LATER failure
    //    still closes them.
    let mut running_edge: Option<edge::RunningServer> = None;
    let mut running_player: Option<edge::RunningServer> = None;
    let mut modules_started = false;

    // ── Panic-capable, non-I/O finalization — done BEFORE migrate/start ─────────
    // INVARIANT: `edge::Server::handle`/`handle_identity` PANIC on a duplicate wire
    // method (core/edge) and axum `Router::route` PANICs on a duplicate path — the
    // documented "loud boot failure" convention for a deterministic WIRING error (a
    // collision is caught in dev/split-proof, never a runtime condition). A PANIC
    // unwinds the stack and NEVER reaches `ordered_teardown` (that runs only on the
    // `outcome` `Err` path below), so a collision applied AFTER modules/planes were
    // started would SKIP graceful teardown. We therefore APPLY every contributed
    // edge/player registration and BUILD the `/healthz`+`/readyz` router HERE — right
    // after `App::build` (module `init`, inside Build, has contributed every edge
    // face, route, and readyz check; none are contributed during migrate/start) and
    // BEFORE any migrate/start — so a collision fires with `modules_started == false`
    // and nothing started: there is nothing to tear down. The actual socket binds
    // (`Server::listen`, `serve_http`) stay post-start (first I/O per the lifecycle
    // law); only the registration-application and router construction move earlier.
    let mut edge_built: Option<edge::Server> = match &edge_server {
        Some(shared) => {
            // Take the server out of the shared handle (`mem::take` leaves an empty
            // one behind), then install every contributed registration on it —
            // `edge::Server::handle` PANICS here on a duplicate wire method.
            let mut server = std::mem::take(&mut *shared.lock().unwrap());
            let applied = apply_edge_registrations(&ctx, &mut server);
            // The ONE reserved `__describe` op for this whole process (routing-as-data
            // SERVE side, D1.5b) — registered here, once, AFTER every module's `init`
            // has contributed to `opsapi::DESCRIBE_SLOT` and alongside the other edge
            // registrations, so a duplicate-method collision (if `__describe` were ever
            // registered twice) fires HERE with nothing started, same as every other
            // edge registration. `register_describe` reuses `Server::handle`, so this is
            // covered by the same panic-before-start reasoning documented above.
            let described = register_process_describe(&ctx, &mut server);
            // Unconditional like `__describe`: every edge peer answers `cp.manifests`, an
            // empty Vec when this process hosts no provider.
            controlplanerpc::register_face(
                &mut server,
                ctx.contributions(controlplane::PROVIDER_SLOT),
            );
            tracing::info!(
                applied,
                describe_ops = described.ops.len(),
                "installed contributed edge registrations + reserved describe() op + cp face"
            );
            Some(server)
        }
        None => None,
    };
    // Certificate sources are decided here, once, before anything starts: a bad PEM file
    // fails boot with nothing to tear down, and the one ACME state serves both fronts.
    let (mut https_tls, https_certs) = resolve_https_tls(cfg.tls.https.as_ref())?;
    let mut player_built: Option<(edge::PlayerServer, edge::PlayerTlsConfig)> = match &player_server {
        Some(shared) => {
            // The gateway registered its dispatch handler onto this shared handle
            // during Build; `mem::take` hands us the fully-wired server. The limit
            // chain is pure configuration (binds nothing).
            let player = std::mem::take(&mut *shared.lock().unwrap())
                .with_conn_limits(cfg.player_max_conns, cfg.player_max_conns_per_ip)
                .with_request_limits(
                    cfg.player_rate_limit_rps,
                    cfg.player_rate_limit_burst,
                    cfg.player_conn_rate_limit_rps,
                    cfg.player_conn_rate_limit_burst,
                );
            let tls = resolve_player_tls(cfg.tls.player_files.as_ref(), https_certs)?;
            Some((player, tls))
        }
        None => None,
    };
    // Build the served router now: `take_router` drains the modules' merged routes and
    // `.route("/healthz"|"/readyz")` PANICS on a collision with a module that mounted
    // either path. The `/readyz` closure captures `pool.clone()` + `readiness_checks`,
    // both already live here. Held in an `Option` and `.take()`n post-start, where the
    // rate-limit / timeout / metrics layers wrap it before serve.
    let mut base_router: Option<axum::Router> = {
        let ready_pool = pool.clone();
        let ready_checks = readiness_checks.clone();
        Some(
            ctx.take_router()
                .route("/healthz", get(|| async { "ok" }))
                .route(
                    "/readyz",
                    get(move || {
                        let pool = ready_pool.clone();
                        let checks = ready_checks.clone();
                        async move {
                            readyz_response(pool.as_ref(), checks, READY_CHECK_TIMEOUT).await
                        }
                    }),
                ),
        )
    };

    let outcome: anyhow::Result<()> = async {
        if let Some(p) = &plane {
            p.migrate().await.context("asyncevents migrate failed")?;
        }
        app.migrate().await.context("migrate failed")?;
        // Double-stop rule: on Err, `App::start` has ALREADY stopped its started
        // prefix internally, so the unwind must skip `app.stop()` (which would run
        // `stop` on never-started modules) — `modules_started` stays false. A
        // migrate failure above skips it too (nothing started); only a failure
        // AFTER this line unwinds with `app.stop()`.
        app.start().await.context("start failed")?;
        modules_started = true;
        // After module start (so the snapshot sees every wiring-time `register`): run
        // each callback's FIRST refresh synchronously — a failure fails startup loudly —
        // then launch the NOTIFY listener + poll fallback. This runs BEFORE durable
        // delivery starts: a durable handler reading a replica-local cache must never
        // run against a cold cache. (Teardown deliberately does NOT mirror this order —
        // `ordered_teardown` halts the durable plane FIRST, before modules stop.)
        if let Some(p) = &mut invalidation {
            p.start().await.context("invalidation start failed")?;
        }
        if let Some(p) = &mut plane {
            p.start().await.context("asyncevents start failed")?;
        }

        // 7. Bind the shared edge server (first I/O). The fully-registered `Server`
        //    was built pre-start above (registrations already applied — a duplicate
        //    wire method already panicked with nothing started); only the socket bind
        //    happens here. One listener, all edge methods, mutual TLS via the shared
        //    dev CA. `None` (the monolith / a process without an edge) is a no-op.
        running_edge = match edge_built.take() {
            Some(server) => {
                let ca = edge::shared_dev_ca().context("edge ca")?;
                let edge_bind: SocketAddr = to_bind_addr(&cfg.edge_addr)
                    .parse()
                    .with_context(|| format!("parse edge addr {:?}", cfg.edge_addr))?;
                let running = server.listen(edge_bind, &ca).context("edge listen")?;
                tracing::info!(addr = %running.local_addr(), "edge listening (mutual TLS)");
                Some(running)
            }
            None => None,
        };

        // 7b. Bind the player-facing QUIC front (first I/O), same lifecycle as the
        //     internal edge: the fully-wired `PlayerServer` (dispatch handler + conn/
        //     request limits) and its certificate were resolved pre-start above; only
        //     the socket bind happens here. Server-cert-only TLS (no client cert), so
        //     external players can handshake; per-call auth is the front's job.
        running_player = match player_built.take() {
            Some((player, tls)) => {
                let player_bind: SocketAddr = to_bind_addr(&cfg.player_edge_addr)
                    .parse()
                    .with_context(|| format!("parse player edge addr {:?}", cfg.player_edge_addr))?;
                let running = player.listen(player_bind, tls).context("player edge listen")?;
                tracing::info!(addr = %running.local_addr(), "player edge listening (server-cert-only TLS)");
                Some(running)
            }
            None => None,
        };

        // 8. Serve HTTP: the router built pre-start above (the modules' merged routes
        //    plus liveness `/healthz` — always 200, a restart can't fix a down DB — and
        //    readiness `/readyz`; a collision with a module-mounted route already
        //    panicked pre-start with nothing started). Readiness pings the DB when a
        //    pool exists (controls whether a load balancer sends traffic); a DB-less
        //    process has nothing to ping, so it answers a plain 200. `/readyz` folds in
        //    the baseline DB ping PLUS the startup snapshot of every
        //    `httpmw::ReadyCheck` — membership fixed before migrate/start, each
        //    Arc-backed closure still runs live per request.
        let router = base_router.take().expect("router built before start");

        // Rate limiting (Step 13): OPT-IN for module hosts (`RATE_LIMIT_RPS` default 0 = off —
        // a split peer runs BEHIND the gateway, so limiting here would double-count and
        // collapse every client into the gateway's single bucket), ALWAYS on for the gateway
        // front door (`Config::with_rate_limit_default(20, 40)`). Layered UNDER the metrics
        // layer below so a 429 the limiter issues is still counted (Go's
        // `metrics(ratelimit(mux))` — the last `.layer` added is the outermost). Skips
        // `/healthz|/readyz|/metrics` (`httpmw::skip_infra`); keys per resolved client IP
        // (trust-aware XFF walk over `TRUSTED_PROXY_CIDRS`). The QUIC planes are NOT wrapped —
        // rate limiting is an HTTP-plane concern (Go parity).
        let gateway_always_on = cfg.rate_limit_default.is_some();
        let (default_rps, default_burst) = cfg.rate_limit_default.unwrap_or((0.0, 40));
        let zero_policy = if gateway_always_on {
            RateZeroPolicy::Reject
        } else {
            RateZeroPolicy::Allow
        };
        let (rps, burst) = env_rate_pair(
            "RATE_LIMIT_RPS",
            "RATE_LIMIT_BURST",
            default_rps,
            default_burst,
            zero_policy,
        )?;
        let router = if rps > 0.0 {
            let trusted =
                httpmw::parse_cidrs(&std::env::var("TRUSTED_PROXY_CIDRS").unwrap_or_default())
                    .map_err(|e| anyhow::anyhow!("parse TRUSTED_PROXY_CIDRS: {e}"))?;
            let limiter = httpmw::IpLimiter::new("http", rps, burst);
            limiter.spawn_eviction();
            tracing::info!(rps, burst, trusted_cidrs = trusted.len(), "http rate limiting enabled");
            httpmw::mount(router, limiter, Arc::new(trusted))
        } else {
            tracing::info!("http rate limiting disabled (RATE_LIMIT_RPS<=0; expected behind the gateway)");
            router
        };

        // Whole-request inbound timeout (round 4, finding 3): bound request-received →
        // response-STARTED across the whole surface, layered here — the same point as the
        // rate limiter, i.e. UNDER the metrics layer applied below — so a timeout is
        // COUNTED (Go's `metrics(...)` is the outermost wrap; the last `.layer` added is
        // outermost). This bounds BOTH the typed-op body-decode await AND the proxy
        // passthrough's inbound-upload leg, because both resolve inside the handler future.
        //
        // The emitted status is **408 Request Timeout** and that is DELIBERATE — do NOT
        // "fix" it to 504; a gRPC request gets a trailers-only UNAVAILABLE instead (see
        // [`request_timeout`]). The proxy passthrough's origin→client RESPONSE streaming resolves
        // the handler future FIRST (`forward()` returns a streaming body), so that leg is
        // NOT bounded by this layer — the proxy's own per-chunk `read_timeout` covers it.
        // Default 30s (`HTTP_REQUEST_TIMEOUT_MS`, read in core/app); explicit `0` disables.
        let router = match cfg.http_request_timeout {
            Some(d) => {
                tracing::info!(
                    timeout_ms = %d.as_millis(),
                    "http request timeout enabled (408, or gRPC UNAVAILABLE, on elapse)"
                );
                router.layer(axum::middleware::from_fn_with_state(d, request_timeout))
            }
            None => {
                tracing::info!("http request timeout disabled (HTTP_REQUEST_TIMEOUT_MS=0)");
                router
            }
        };

        // Apply every contributed HTTP layer (`httpmw::LAYER_SLOT`) LAST, over the whole
        // rate-limited surface, in contribution order. This is where the `metrics` module's
        // recording layer lands (it also mounted `GET /metrics` during init): applied AFTER the
        // rate limiter, it wraps it, so a `429` the limiter issues is still recorded — Go's
        // `metrics(ratelimit(mux))`. A process serves `/metrics` iff it listed the `metrics`
        // module (was `Config::without_metrics`, now module presence). The layer labels each
        // request by its MATCHED route pattern and exempts the infra endpoints (see
        // `core/metrics`). The QUIC planes are NOT wrapped (HTTP-plane concern).
        let router = apply_http_layers(&ctx, router);

        let bind = to_bind_addr(&cfg.listen_addr);

        // TLS branch (admin hardening Step 4): when the composition root configured a
        // [`TlsFront`], the SAME router is served over rustls by [`serve_https`] —
        // wired to the same watch-signal + drain-grace shutdown contract as the plain
        // branch below, so the teardown choreography after this block is identical.
        // `None` (every process except the public front door) falls through to the
        // plain-HTTP path, served by [`serve_http`] with the same contract.
        if let Some(front) = https_tls.take() {
            let (sig_tx, sig_rx) = tokio::sync::watch::channel(false);
            tokio::spawn(async move {
                shutdown_signal().await;
                let _ = sig_tx.send(true);
            });
            return serve_https(front, &bind, router, cfg.http_drain_grace, sig_rx).await;
        }

        // 9. Serve the plain-HTTP plane through [`serve_http`] — the exact TLS-branch shape
        //    above, with the SAME watch-signal graceful-shutdown contract (see the comment
        //    at that dispatch on why a level-triggered `watch`, not a `Notify`). The plain
        //    path serves through axum-server's `Handle` for the SAME reason `serve_https`
        //    does: each connection task owns its hyper future and a grace-expiry abort DROPS
        //    it in place (true cancellation) rather than the detached-task leak `axum::serve`
        //    would produce (see `serve_http`).
        let (sig_tx, sig_rx) = tokio::sync::watch::channel(false);
        tokio::spawn(async move {
            shutdown_signal().await;
            let _ = sig_tx.send(true);
        });
        serve_http(&bind, router, cfg.http_drain_grace, sig_rx).await
    }
    .await;

    // 10. Ordered teardown — one sequence for BOTH graceful shutdown and startup
    //     failure (see [`ordered_teardown`] for the order and its rationale).
    match &outcome {
        Ok(()) => tracing::info!("shutting down"),
        Err(err) => tracing::error!(err = %format!("{err:#}"), "startup failed; unwinding"),
    }
    ordered_teardown(
        running_player.take(),
        running_edge.take(),
        cfg.edge_drain_grace,
        &mut plane,
        &mut invalidation,
        &ctx,
        modules_started.then_some(&app),
    )
    .await;
    if let Some(p) = &pipe {
        p.close();
    }
    outcome?;
    tracing::info!("bye");
    Ok(())
}

/// Ordered teardown shared by graceful shutdown and every startup-failure unwind:
/// drain-then-close the player front (external players drain first — REAL drain:
/// [`edge::RunningServer::shutdown`] stops admitting new connections/streams, waits
/// up to `grace` for in-flight handlers to finish, then aborts stragglers) → the
/// same drain for the internal edge → stop the durable plane (delivery halts before
/// ANY module tears down — structurally what the old "messaging registers last,
/// stops first" convention hand-ordered) → stop the invalidation plane → drain the
/// in-process bus → stop modules (reverse registration order, inside `App::stop`).
///
/// The same order serves ANY prefix of startup because every step degrades to a no-op
/// for what was never created/started: listeners drain only when `Some` (an idle
/// listener short-circuits, so the unwind path pays ~0 and needs no special-casing),
/// both planes' `stop` are `Option::take`-guarded (idempotent), `Bus::close` is
/// idempotent, and `app` is `None` when no module `start` succeeded — after an
/// `App::start` failure the started prefix was already stopped INSIDE `App::start`,
/// and running `App::stop` here would call `stop` on never-started modules (outside
/// the `Module` contract).
async fn ordered_teardown(
    running_player: Option<edge::RunningServer>,
    running_edge: Option<edge::RunningServer>,
    grace: std::time::Duration,
    plane: &mut Option<asyncevents::Plane>,
    invalidation: &mut Option<invalidation::InvalidationPlane>,
    ctx: &Context,
    app: Option<&App>,
) {
    if let Some(running) = running_player {
        running.shutdown(grace).await;
    }
    if let Some(running) = running_edge {
        running.shutdown(grace).await;
    }
    if let Some(p) = plane {
        p.stop().await;
    }
    if let Some(p) = invalidation {
        p.stop().await;
    }
    ctx.bus().close().await;
    if let Some(app) = app {
        app.stop().await;
    }
}

/// Serves `router` over plain HTTP on `bind` until `sig_rx` flips — the twin of
/// [`serve_https`], served through axum-server's [`Handle`](axum_server::Handle)
/// rather than [`fn@axum::serve`].
///
/// Why not `axum::serve`: axum 0.7 `tokio::spawn`s one DETACHED task per connection
/// and never stores the `JoinHandle`s, so dropping its serve future when the drain
/// grace expires ABANDONS the in-flight handlers — a hung handler keeps running (and
/// keeps touching modules/DB) while [`ordered_teardown`] stops the durable plane and
/// the modules underneath it. axum-server instead gives each connection task
/// ownership of its hyper future and `select!`s it against the `Handle`'s shutdown, so
/// a grace-expiry abort DROPS that future in place — the async connection future (and
/// every async handler inside it) is guaranteed cancelled. Work a handler already
/// off-loaded via `spawn_blocking` (e.g. admin's Argon2 hashing) survives future
/// cancellation BY DESIGN — blocking-pool closures are not cancellable; those must
/// bound themselves (admin's do, via closure-owned permits). This is the exact
/// mechanism [`serve_https`] already relied on; the plain path now shares it.
///
/// Shutdown contract: once `sig_rx` flips, the drain task calls
/// `graceful_shutdown(None)` (stop accepting, let in-flight connections finish on
/// their own with NO internal deadline), waits `drain_grace`, samples the still-open
/// `connection_count` at that single instant (open connections at grace expiry —
/// idle keep-alives count too, so it is an open-count, not strictly a busy-handler
/// count), warns if any remain, then `shutdown()` force-drops them. Using `None` +
/// an explicit deadline here — rather than
/// `graceful_shutdown(Some(drain_grace))` as [`serve_https`] does — deliberately
/// trades the exact mirror for a race-free count: with `Some(grace)` axum-server's own
/// timer fires `shutdown()` at the same instant this task wakes and can zero the count
/// before we read it, turning the operator warn into a silent false-negative. The
/// drain OUTCOME (graceful for `drain_grace`, then hard abort) is identical, and the
/// serve future returns within `drain_grace` of the signal either way, so the ordered
/// teardown that follows in [`run`] starts on time.
///
/// Listener handoff: axum-server's `from_tcp` wraps the std listener via tokio's
/// `TcpListener::from_std`, which REQUIRES non-blocking mode already set; tokio's
/// `into_std` returns a listener with non-blocking mode left ON (verified against
/// tokio 1.52 `into_std` docs + axum-server 0.8 `from_tcp` source), so the handoff
/// needs no `set_nonblocking` call.
async fn serve_http(
    bind: &str,
    router: axum::Router,
    drain_grace: std::time::Duration,
    sig_rx: tokio::sync::watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("bind http {bind}"))?;
    tracing::info!(addr = %bind, "listening");

    let handle = axum_server::Handle::new();
    let drain_handle = handle.clone();
    let mut rx = sig_rx;
    let drain_task = tokio::spawn(async move {
        // Level-triggered watch (see the `run` comment): a flip is observed even if it
        // raced ahead of this `wait_for`.
        let _ = rx.wait_for(|v| *v).await;
        drain_handle.graceful_shutdown(None);
        tokio::time::sleep(drain_grace).await;
        // Connections still OPEN at grace expiry — idle keep-alives count too, and
        // the sample precedes `shutdown()`, so it is not guaranteed to equal the
        // number force-dropped an instant later.
        let open_at_grace_expiry = drain_handle.connection_count();
        if open_at_grace_expiry > 0 {
            // Preserves the operator-visible signal the old select-timer emitted.
            tracing::warn!(
                open_at_grace_expiry,
                "http drain grace expired; forcing shutdown of open connections"
            );
        }
        drain_handle.shutdown();
    });

    // Serve WITH connection info so the gateway's passthrough can set `X-Forwarded-For`
    // (and the rate limiter can key per client IP) — identical `MakeService` to
    // `serve_https`. The await returns once the accept loop has stopped (graceful
    // signal) AND every connection task has ended (drained or aborted by the task
    // above).
    let served = axum_server::from_tcp(
        listener
            .into_std()
            .context("convert http listener to std")?,
    )
    .context("bind http listener")?
    .handle(handle)
    .serve(router.into_make_service_with_connect_info::<SocketAddr>())
    .await
    .context("http serve");
    // `serve` has fully returned (drained or aborted); reap the drain task so it can't
    // outlive this function parked in `wait_for`/`sleep` (e.g. a serve error before
    // the signal ever fires).
    drain_task.abort();
    served
}

/// Serves `router` over HTTPS on `bind` until `sig_rx` flips — the TLS twin of the
/// plain [`serve_http`] branch in [`run`] (admin hardening Step 4). Same shutdown
/// contract: once the watch signal fires, `axum_server::Handle::graceful_shutdown`
/// gets `drain_grace` to finish in-flight connections, then abandons stragglers — so
/// the drain is time-bounded exactly like [`serve_http`]'s drain task, and the
/// ordered teardown that follows in [`run`] starts on time either way.
///
/// Crypto-provider note: the HTTPS rustls configs are built through the process default
/// provider. The workspace compiles rustls with ONLY the `ring` provider feature
/// (single-provider auto-detection covers us), and every public front main
/// (`cmd/server`, `cmd/gateway-svc`) additionally pins it via
/// `rustls::crypto::ring::default_provider().install_default()` — never aws-lc-rs.
async fn serve_https(
    front: HttpsTls,
    bind: &str,
    router: axum::Router,
    drain_grace: std::time::Duration,
    sig_rx: tokio::sync::watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let addr: SocketAddr = bind
        .parse()
        .with_context(|| format!("parse https bind addr {bind:?}"))?;

    // The graceful-shutdown bridge: the same level-triggered watch signal the plain
    // branch uses (see the `run` comment on why a watch, not a Notify) triggers
    // axum-server's handle-based drain, bounded by `drain_grace`.
    let handle = axum_server::Handle::new();
    let drain_handle = handle.clone();
    let mut rx = sig_rx;
    tokio::spawn(async move {
        let _ = rx.wait_for(|v| *v).await;
        drain_handle.graceful_shutdown(Some(drain_grace));
    });

    let make = router.into_make_service_with_connect_info::<SocketAddr>();
    match front {
        HttpsTls::Files { config, cert } => {
            tracing::info!(addr = %bind, cert = ?cert, "listening (https, cert/key files)");
            axum_server::bind_rustls(addr, config)
                .handle(handle)
                .serve(make)
                .await
                .context("https serve")?;
        }
        HttpsTls::Acme {
            acceptor,
            mut state,
            domains,
            cache_dir,
        } => {
            // Spawned with the listener and aborted with it: TLS-ALPN-01 is answered by
            // this listener's acceptor (rustls-acme 0.15.3 src/acceptor.rs:72), so an
            // order placed before it serves would fail validation.
            let driver = tokio::spawn(async move {
                use futures::StreamExt as _;
                loop {
                    match state.next().await {
                        Some(Ok(event)) => tracing::info!(?event, "acme"),
                        Some(Err(err)) => tracing::warn!(%err, "acme"),
                        None => break,
                    }
                }
            });
            tracing::info!(
                addr = %bind, domains = ?domains, cache = ?cache_dir,
                "listening (https, ACME/Let's Encrypt via TLS-ALPN-01)"
            );
            let served = axum_server::bind(addr)
                .acceptor(acceptor)
                .handle(handle)
                .serve(make)
                .await
                .context("https serve");
            driver.abort();
            served?;
        }
    }
    Ok(())
}

/// Builds the `/readyz` response: the baseline DB ping (when a pool exists) plus every
/// contributed [`httpmw::ReadyCheck`]. All green → `200 ok`; any failure → `503` with a
/// JSON body mapping each FAILED check's name to its error string (Go's `readyzHandler`
/// shape, refined to named checks instead of `readiness[i]` indices). Kept as a free
/// function so it is unit-testable without a live DB (pass `None` + failing checks). Each
/// check (the DB ping AND every contributed check) is individually bounded by `bound` —
/// the route closure passes [`READY_CHECK_TIMEOUT`]; tests pass a short bound so a hung
/// check fails fast instead of stalling the test suite for real wall-clock seconds.
async fn readyz_response(
    pool: Option<&PgPool>,
    checks: Vec<httpmw::ReadyCheck>,
    bound: std::time::Duration,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let mut failures: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    if let Some(pool) = pool {
        match tokio::time::timeout(bound, sqlx::query("SELECT 1").execute(pool)).await {
            Ok(Ok(_)) => {}
            Ok(Err(err)) => {
                tracing::warn!(%err, "readyz db check failed");
                failures.insert("db".to_string(), err.to_string());
            }
            Err(_elapsed) => {
                tracing::warn!(?bound, "readyz db check timed out");
                failures.insert("db".to_string(), format!("timed out after {bound:?}"));
            }
        }
    }
    for check in checks {
        let name = check.name().to_string();
        match tokio::time::timeout(bound, check.run()).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                failures.insert(name, err);
            }
            Err(_elapsed) => {
                failures.insert(name, format!("timed out after {bound:?}"));
            }
        }
    }
    if failures.is_empty() {
        (StatusCode::OK, "ok").into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, axum::Json(failures)).into_response()
    }
}

/// Resolves once a shutdown signal is received, so the same graceful path (HTTP
/// drain, QUIC drain, plane halt, ordered module stop) runs for `kill`/systemd/
/// container stops as for an interactive Ctrl-C.
///
/// - unix: SIGINT (Ctrl-C) *or* SIGTERM (the default `kill`, `docker stop`,
///   `systemctl stop`).
/// - windows: Ctrl-C, Ctrl-Break, `CTRL_CLOSE_EVENT` (console window closed), or
///   `CTRL_SHUTDOWN_EVENT` (system shutdown).
///
/// A failure to install a handler is logged and treated as "shut down".
///
/// **Windows limitation:** `Stop-Process -Force` / `taskkill /F` map to
/// `TerminateProcess` — no console control event ever reaches the process, so no
/// graceful path can run for a forced kill. A graceful stop on Windows needs a
/// *non-forced* console event. The `splitproof` harness ([W2]) spawns the process in
/// its own group and sends `CTRL_BREAK_EVENT`; forced kill is only its cleanup fallback.
#[cfg(unix)]
async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};

    let mut term = match signal(SignalKind::terminate()) {
        Ok(term) => term,
        Err(err) => {
            tracing::error!(%err, "failed to listen for SIGTERM; shutting down");
            return;
        }
    };

    tokio::select! {
        r = tokio::signal::ctrl_c() => {
            if let Err(err) = r {
                tracing::error!(%err, "failed to listen for ctrl-c; shutting down");
            }
        }
        _ = term.recv() => {}
    }
}

/// See the unix variant for the shared contract and the `taskkill /F` limitation.
#[cfg(windows)]
async fn shutdown_signal() {
    use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};

    let mut break_signal = match ctrl_break() {
        Ok(break_signal) => break_signal,
        Err(err) => {
            tracing::error!(%err, "failed to listen for CTRL_BREAK_EVENT; shutting down");
            return;
        }
    };

    let mut close = match ctrl_close() {
        Ok(close) => close,
        Err(err) => {
            tracing::error!(%err, "failed to listen for CTRL_CLOSE_EVENT; shutting down");
            return;
        }
    };
    let mut shutdown = match ctrl_shutdown() {
        Ok(shutdown) => shutdown,
        Err(err) => {
            tracing::error!(%err, "failed to listen for CTRL_SHUTDOWN_EVENT; shutting down");
            return;
        }
    };

    tokio::select! {
        r = tokio::signal::ctrl_c() => {
            if let Err(err) = r {
                tracing::error!(%err, "failed to listen for ctrl-c; shutting down");
            }
        }
        _ = break_signal.recv() => {}
        _ = close.recv() => {}
        _ = shutdown.recv() => {}
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod tls_front_tests;

#[cfg(test)]
mod pool_release_tests;
