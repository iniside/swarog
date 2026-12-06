//! `remote` — the registry SWAP that makes the split topology-blind (port of Go's
//! `modules/remote`). When a process hosts a consumer whose provider lives in ANOTHER
//! process, `main` adds a [`Stub`] for that provider. In phase-1 `register` the stub
//! `provide`s a generated edge CLIENT under the SAME capability key(s) the local impl
//! would, so the consumer's `require::<dyn Trait>(key)` resolves to a real QUIC caller
//! across the process boundary — the consumer code is unchanged, unaware which it got.
//!
//! As of Step 4 `remote` is **generic** process infrastructure in `core/`: it imports
//! only the foundations + `edge`, and NEVER any `api/` crate. The provider-swap
//! actions arrive as a `Vec<`[`RemoteFactory`]`>` — boxed closures produced by each
//! domain's `<name>rpc::remote_factories()` and passed into [`Stub::new`] by the
//! composition root (`cmd/*`). Each closure `provide`s a generated edge `Client` under
//! the SAME capability key the local impl would, and/or contributes front-door route
//! bindings. The generated `Client` implements the capability trait over an
//! [`opsapi::Caller`], and the wire shape + method names are OWNED by that generated
//! glue, so wire drift between the two sides is impossible — and `remote` never needs
//! to name the provider (it used to `match` on the provider string; that is gone).
//!
//! ## Front-door route bindings (the unified front-door end-state)
//! Beyond the capability swap, each provider arm ALSO contributes that provider's
//! `route_bindings()` — its `#[http]` [`opsapi::Operation`]+[`opsapi::OpBinding`]
//! pairs — into [`opsapi::SLOT`]/[`opsapi::BINDING_SLOT`] but NEVER [`opsapi::LOCAL_SLOT`]
//! (no local invoker exists here), so the gateway route table `select_kind`s the op
//! as `Remote` and dispatches it over the edge. The side effect is deliberate: ANY
//! process holding a `Stub` becomes front-capable for that provider. inventory-svc
//! already holds a `characters` stub, so after this it also routes `/characters` ops
//! remotely from its own front — the unified front-door end-state (a dedicated
//! `gateway-svc` is just a process whose ONLY modules are stubs).
//!
//! **Invariant — a `Stub` and its provider module are mutually exclusive in one
//! process.** A process holding BOTH `Stub("X")` and the real `X` module would
//! contribute X's routes twice (the module's own `operations()` + the stub's
//! `route_bindings()`). Stubs stand in ONLY for absent providers, so no binary does
//! this today; keep it that way (gateway-svc stays stub-only).
//!
//! ## The reconnecting caller
//! [`Reconnecting`] is a self-healing [`opsapi::Caller`]: it dials the peer LAZILY on
//! first use, holds the connection for reuse (persistent conn, stream-per-call), and
//! on a proven connection-fatal error drops the connection, but replays only methods
//! explicitly marked retry-safe; mutations return the first error and the next
//! request redials. Stream-local failures and peer answers preserve the shared
//! connection and are never replayed.
//! A dial failure — the peer is down — propagates to
//! the consumer, which maps it to a 503. The retry logic is generic over a private
//! [`Dialer`]/[`Conn`] seam so it is unit-testable with a fake transport (no QUIC).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use anyhow::Context as _;
use async_trait::async_trait;
use lifecycle::{Context, Module};
use opsapi::Caller;
// `Error`/`RetryMode` are named only by the cfg(test) test modules.
#[allow(unused_imports)]
use opsapi::{Error, RetryMode};
use tokio::sync::watch;
use tokio::task::JoinHandle;

// ---------------------------------------------------------------------------
// The orchestrator agent's `resolve` client. It lives here (rather than in a
// `cmd/*` root) because it is `Stub`'s re-resolve source: `cmd/gateway-svc`'s main
// binds it into a [`PeerResolver`] (A5, single) or [`PeerListResolver`] (C2, the
// instance list) and threads it through [`PeerSource`], so a `Stub`'s
// [`Reconnecting`] conn or [`Pool`] re-resolves live without a consumer restart.
// ---------------------------------------------------------------------------
pub mod resolve;

/// The push backplane sender: a bounded queue, its drain task and the `Module` that owns
/// both. Separate file — it is a sender built ON the pool, not part of the swap.
mod push_backplane;
pub use push_backplane::PushSender;
pub use resolve::{resolve_peer, AddrKind, ErrorCode, ResolveError};

mod dialer;
#[doc(hidden)]
pub use dialer::test_only_reconnecting_edge_caller;
pub(crate) use dialer::{EdgeDialer, Reconnecting};
// `Conn`/`Dialer` are named only by public docs and the cfg(test) test modules.
#[allow(unused_imports)]
pub(crate) use dialer::{Conn, Dialer};
#[cfg(test)]
pub(crate) use dialer::{map_edge_call_failure, CallFailure, FailureProvenance};

mod peer;
pub use peer::{PeerResolver, PeerSource};
pub(crate) use peer::constant_resolver;

mod describe;
pub use describe::describe;

mod boot;
pub use boot::{RemoteBoot, BOOT_SLOT};
pub(crate) use boot::BOOT_TIMEOUT;

mod instance;
pub(crate) use instance::{
    coarse_now_secs, probe_loop, PROBE_INTERVAL_READY, PROBE_INTERVAL_UNREADY, PROBE_STOP_GRACE,
    readiness_verdict,
};
// `Instance`, `InstanceFactory`, `edge_instance_factory`, `InstanceCloser`, `InstanceHealth`,
// `PROBE_STALL_MAX` and `probe_peer` are named only by the cfg(test) test modules and by doc
// links.
#[allow(unused_imports)]
pub(crate) use instance::{
    edge_instance_factory, Instance, InstanceCloser, InstanceFactory, InstanceHealth, probe_peer,
    PROBE_STALL_MAX,
};

mod pool;
pub use pool::{PeerListResolver, Pool};
pub(crate) use pool::{FanoutState, POOL_REFRESH_INTERVAL};
// `FANOUT_CALL_TIMEOUT` and `FANOUT_UNHEALTHY_TIMEOUT` are named only by doc links, in
// `push_backplane.rs` and in the cfg(test) modules.
#[allow(unused_imports)]
pub(crate) use pool::{FANOUT_CALL_TIMEOUT, FANOUT_UNHEALTHY_TIMEOUT};

// ---------------------------------------------------------------------------
// The injected provider-swap action (the Step-4 generic-`remote` seam).
// ---------------------------------------------------------------------------

/// One provider-swap action handed to a [`Stub`] by the composition root. Applied in
/// [`Stub::register`] to the process [`Context`] and the stub's edge-backed
/// [`Caller`], it `provide`s a generated capability `Client` under the provider's
/// canonical registry key and/or contributes the provider's front-door route bindings.
///
/// The canonical type lives HERE (not in any `api/` crate) because `remote` is the
/// crate that CONSUMES the factories and already depends on both `lifecycle` and
/// `opsapi`; each domain's `<name>rpc` crate names it as `remote::RemoteFactory` and
/// its `remote_factories()` returns `Vec<remote::RemoteFactory>`. `remote` imports no
/// `api/` crate, so there is no cycle: the glue depends on `remote`, never the reverse.
pub type RemoteFactory = Box<dyn Fn(&Context, Arc<dyn Caller>) + Send + Sync>;

// ---------------------------------------------------------------------------
// The Stub module — the swap.
// ---------------------------------------------------------------------------

/// Stands in for a provider hosted in a PEER process. Its [`Module::name`] reports the
/// PROVIDER name (`"characters"`) so `app::validate_requires` sees a co-hosted
/// consumer's requirement satisfied; its phase-1 `register` `provide`s edge-backed
/// clients under the SAME capability keys the local impl would. It migrates no schema
/// and mounts no routes; its `stop` closes the underlying edge connection on
/// shutdown.
pub struct Stub {
    /// The provider name — also the [`Module::name`], so `validate_requires` matches.
    provider: String,
    /// The peer's edge address SET as UNPARSED strings — the BOOT SNAPSHOT (one element
    /// for a [`Backing::Single`] stub, ALL live instances for a [`Backing::Pooled`] one).
    /// Contributed to [`opsapi::PEER_SLOT`] in `init` so a co-hosted gateway front door
    /// dials this provider Remote without reading env — the topology this composition root
    /// injected via [`Stub::new`]. This slot is filled in `init` (before any I/O), so it
    /// cannot itself re-resolve; the LIVE re-resolution is the resolver the [`EdgeDialer`]
    /// (single) or [`Pool`] (pooled) holds.
    peer_addrs: Vec<String>,
    /// The capability caller + its liveness machinery — a single self-healing
    /// [`Reconnecting`] conn ([`Backing::Single`]) or a round-robin [`Pool`] over N
    /// instances ([`Backing::Pooled`]). The variant is decided by the [`PeerSource`] at
    /// [`Stub::new`].
    backing: Backing,
    /// The provider-swap closures this stub applies in `register`. Injected by the
    /// composition root from the provider's `<name>rpc::remote_factories()` — `remote`
    /// never names the provider itself.
    factories: Vec<RemoteFactory>,
    /// True for a [`Stub::describe_peer`] stub (D2 routing-as-data): it INTENTIONALLY holds
    /// zero factories — it provides no capability client and contributes no route bindings,
    /// existing only to land its `PeerAddr` in [`opsapi::PEER_SLOT`] so a co-hosted
    /// describe-driven gateway fetches this peer's `__describe`. This flag is the sole thing
    /// that distinguishes that intentional peer-only case from an ACCIDENTAL
    /// `Stub::new(p, a, vec![])` (a composition root that forgot `remote_factories()`), which
    /// stays a loud `register` wiring bug. Default `false`.
    peer_only: bool,
    /// True for a [`Stub::optional`] stub: `init` contributes no `stub:<provider>`
    /// readiness check and `start` arms no single-conn probe, so a down peer never makes
    /// this process unready. Default `false`.
    optional: bool,
}

/// The stub's capability caller + liveness machinery. Single vs pooled is the whole
/// topology difference between the standalone/monolith path and a managed multi-instance
/// front door — every other Stub method (`name`, `requires`, boot hooks, the PEER_SLOT
/// contribution) is backing-agnostic.
enum Backing {
    /// One self-healing connection (STANDALONE / managed single instance).
    Single(SingleBacking),
    /// A round-robin [`Pool`] across the provider's live instances (MANAGED, C2).
    Pooled(PooledBacking),
}

/// The single-connection backing: a [`Reconnecting`] conn plus the background reachability
/// probe that feeds a cached `/readyz` verdict (unchanged from the pre-pool Stub).
struct SingleBacking {
    /// The dial-time peer resolver — the SAME one the [`EdgeDialer`] inside `conn` and the
    /// background probe loop use, so a moved peer is picked up on the next reconnect.
    resolver: PeerResolver,
    /// The lazily-dialed, self-healing caller shared by every generated client.
    conn: Arc<Reconnecting<EdgeDialer>>,
    /// The cached peer-reachability verdict, stamped by [`probe_loop`] and READ (zero I/O)
    /// by the `/readyz` [`httpmw::ReadyCheck`]. Seeded fail-closed (`Err("probe pending")`).
    verdict: Arc<StdMutex<Result<(), String>>>,
    /// Coarse seconds of the last COMPLETED probe (`0` = never) — the readyz staleness guard.
    last_probe_at: Arc<AtomicU64>,
    /// Stop signal for the background probe task (`None` until `start`).
    probe_stop: StdMutex<Option<watch::Sender<bool>>>,
    /// The background probe task handle, torn down in `stop` (`None` until `start`).
    probe_task: StdMutex<Option<JoinHandle<()>>>,
}

/// The pooled backing (C2): a [`Pool`] whose per-instance probes + `/readyz` it owns, plus
/// a background loop that drives [`Pool::refresh`] on the same cadence the single probe
/// runs — so the pool populates its instance set + probes even with no capability calls yet
/// (the readyz cold-start otherwise stays down until the first request).
struct PooledBacking {
    pool: Arc<Pool>,
    /// Stop signal for the background refresh loop (`None` until `start`).
    refresh_stop: StdMutex<Option<watch::Sender<bool>>>,
    /// The background refresh task handle, torn down in `stop` (`None` until `start`).
    refresh_task: StdMutex<Option<JoinHandle<()>>>,
}

/// Drives [`Pool::refresh`] on the [`POOL_REFRESH_INTERVAL`] cadence so a pooled stub's
/// instance set + per-instance probes come up (and stay reconciled) independently of
/// request traffic — the pooled mirror of [`probe_loop`]. `refresh` is internally
/// throttled, so the first pass populates immediately and later passes pick up scale
/// events; teardown is the same grace-then-abort `stop` uses.
async fn pool_refresh_loop(pool: Arc<Pool>, mut stop: watch::Receiver<bool>) {
    loop {
        pool.refresh().await;
        tokio::select! {
            _ = stop.changed() => return,
            _ = tokio::time::sleep(POOL_REFRESH_INTERVAL) => {}
        }
    }
}

impl Stub {
    /// Builds a stub for `provider` from a [`PeerSource`]: a fixed `host:port` string
    /// (`"127.0.0.1:9000"`, via `impl Into<PeerSource>`) or [`PeerSource::resolving`] →
    /// a [`Backing::Single`] self-healing [`Reconnecting`] conn (standalone / managed
    /// single instance); [`PeerSource::pooled`] → a [`Backing::Pooled`] round-robin
    /// [`Pool`] over the provider's live instance SET (managed multi-instance, C2). The
    /// address(es) are RESOLVED lazily (re-resolving on reconnect / refresh for free), and
    /// `factories` (the provider's `<name>rpc::remote_factories()`) are applied at
    /// `register`. An EMPTY `factories` vec is a wiring bug — the stub would provide
    /// nothing — and fails loudly at `register`.
    pub fn new(
        provider: &str,
        peer: impl Into<PeerSource>,
        factories: Vec<RemoteFactory>,
    ) -> Stub {
        Stub::assemble(provider, peer, factories, false)
    }

    /// A PEER-ONLY stub for the D2 routing-as-data front door: it provides NO capability
    /// client and contributes NO route bindings — it exists solely to contribute this peer's
    /// edge address to [`opsapi::PEER_SLOT`] (in `init`, exactly as [`Stub::new`] does), so a
    /// co-hosted describe-driven gateway iterates it, calls the peer's `__describe`, and lights
    /// up that domain's `#[http]` routes Remote from the fetched manifest — no compile-time
    /// `<name>rpc` route import needed.
    ///
    /// LEGAL with zero factories, UNLIKE [`Stub::new`]: an empty factory list is the WHOLE
    /// point here, not a wiring bug. [`Stub::new`]'s zero-factory `register` bail stays intact
    /// for the accidental case (a root that forgot `remote_factories()`). The stub is otherwise
    /// a full stub — it still runs the background reachability probe, so a describe front door's
    /// `/readyz` reflects this peer, and its `register` is a no-op (nothing to provide).
    pub fn describe_peer(provider: &str, peer: impl Into<PeerSource>) -> Stub {
        Stub::assemble(provider, peer, Vec::new(), true)
    }

    /// A stub for a SOFT dependency: exactly [`Stub::new`] (same `PEER_SLOT` contribution,
    /// same lazy self-healing caller, same zero-factory `register` bail) except that `init`
    /// contributes NO `stub:<provider>` check to [`httpmw::READINESS_SLOT`]. The process
    /// stays ready while the peer is down; a call through the stub then answers
    /// `Unavailable` and the consumer decides what that means for its op.
    ///
    /// A single-conn optional stub also runs no background probe loop: its cached verdict
    /// is read only by the readiness check this stub does not contribute, so the loop would
    /// dial a down peer every second for no reader. A pooled optional stub keeps its refresh
    /// loop, because pool selection reads the per-instance health it feeds; that health
    /// never reaches `/readyz` either, since `Pool::readyz` is reached only through the
    /// skipped check.
    pub fn optional(
        provider: &str,
        peer: impl Into<PeerSource>,
        factories: Vec<RemoteFactory>,
    ) -> Stub {
        Stub {
            optional: true,
            ..Stub::assemble(provider, peer, factories, false)
        }
    }

    /// Shared constructor body for [`Stub::new`] and [`Stub::describe_peer`]: builds the
    /// backing from the [`PeerSource`] and stamps `peer_only` (the only difference between the
    /// two — it exempts an intentionally factory-less describe stub from the `register` bail).
    fn assemble(
        provider: &str,
        peer: impl Into<PeerSource>,
        factories: Vec<RemoteFactory>,
        peer_only: bool,
    ) -> Stub {
        let (peer_addrs, backing) = match peer.into() {
            PeerSource::Single { boot_addr, resolver } => {
                let backing = Backing::Single(SingleBacking {
                    resolver: resolver.clone(),
                    conn: Arc::new(Reconnecting::new(EdgeDialer { resolve: resolver })),
                    // Fail-closed seed: unknown reachability = not ready until the first
                    // probe completes.
                    verdict: Arc::new(StdMutex::new(Err("probe pending".to_string()))),
                    last_probe_at: Arc::new(AtomicU64::new(0)),
                    probe_stop: StdMutex::new(None),
                    probe_task: StdMutex::new(None),
                });
                (vec![boot_addr], backing)
            }
            PeerSource::Pooled { boot_addrs, list } => {
                let backing = Backing::Pooled(PooledBacking {
                    pool: Arc::new(Pool::new(list)),
                    refresh_stop: StdMutex::new(None),
                    refresh_task: StdMutex::new(None),
                });
                (boot_addrs, backing)
            }
        };
        Stub {
            provider: provider.to_string(),
            peer_addrs,
            backing,
            factories,
            peer_only,
            optional: false,
        }
    }

    /// Spawns the background reachability probe loop for a [`Backing::Single`] stub
    /// (idempotent-callee contract: call exactly once, from `start`). Splits the spawn
    /// out of `start` so tests can drive it with short intervals without threading them
    /// through [`Stub::new`]. Production calls it with the const cadence; the loop is the
    /// sole runtime caller of [`probe_peer`]. A no-op on a pooled stub (whose per-instance
    /// probes the [`Pool`] owns) — `start` routes a pooled stub to [`Stub::spawn_pool_refresh`].
    pub(crate) fn spawn_probe(&self, ready: Duration, unready: Duration) {
        let Backing::Single(s) = &self.backing else {
            return;
        };
        let (stop_tx, stop_rx) = watch::channel(false);
        let handle = tokio::spawn(probe_loop(
            s.resolver.clone(),
            s.verdict.clone(),
            s.last_probe_at.clone(),
            ready,
            unready,
            stop_rx,
        ));
        *s.probe_stop.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop_tx);
        *s.probe_task.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }

    /// Spawns the background [`Pool::refresh`] loop for a [`Backing::Pooled`] stub — the
    /// pooled mirror of [`Stub::spawn_probe`]. A no-op on a single stub.
    fn spawn_pool_refresh(&self) {
        let Backing::Pooled(p) = &self.backing else {
            return;
        };
        let (stop_tx, stop_rx) = watch::channel(false);
        let handle = tokio::spawn(pool_refresh_loop(p.pool.clone(), stop_rx));
        *p.refresh_stop.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop_tx);
        *p.refresh_task.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }

    /// TEST-ONLY: the cached single-conn probe verdict (a [`Backing::Single`] stub).
    /// Lets the readyz-wiring and background-probe tests seed/read the verdict without
    /// exposing the backing enum's shape. Panics on a pooled stub (those tests use
    /// [`Pool::readyz`]).
    #[cfg(test)]
    pub(crate) fn single_verdict(&self) -> &Arc<StdMutex<Result<(), String>>> {
        match &self.backing {
            Backing::Single(s) => &s.verdict,
            Backing::Pooled(_) => panic!("single_verdict on a pooled stub"),
        }
    }

    /// TEST-ONLY: the single-conn probe timestamp (see [`Stub::single_verdict`]).
    #[cfg(test)]
    pub(crate) fn single_last_probe_at(&self) -> &Arc<AtomicU64> {
        match &self.backing {
            Backing::Single(s) => &s.last_probe_at,
            Backing::Pooled(_) => panic!("single_last_probe_at on a pooled stub"),
        }
    }

    /// Runs every [`RemoteBoot`] tagged with THIS stub's provider, each bounded by
    /// `boot_timeout`. Production always calls this via [`Module::start`] with
    /// [`BOOT_TIMEOUT`]; tests inject a short bound to prove the timeout branch
    /// without sleeping 10s. The bound is PER HOOK: a provider contributing N boot
    /// hooks bounds this stub's start at N x [`BOOT_TIMEOUT`] total (today the only
    /// registrant, configrpc, contributes exactly one).
    async fn start_with_boot_timeout(
        &self,
        ctx: &Context,
        boot_timeout: Duration,
    ) -> anyhow::Result<()> {
        for b in ctx.contributions::<RemoteBoot>(BOOT_SLOT) {
            if b.provider == self.provider {
                tokio::time::timeout(boot_timeout, (b.boot)())
                    .await
                    .map_err(|_| {
                        anyhow::anyhow!(
                            "remote boot for provider {:?} did not complete within {:?} — \
                             peer accepted the connection but is not answering; startup \
                             fails rather than hangs",
                            self.provider,
                            boot_timeout,
                        )
                    })?
                    .with_context(|| format!("remote boot for provider {:?}", self.provider))?;
                tracing::info!(provider = %self.provider, "remote stub boot hook ran");
            }
        }
        Ok(())
    }
}

#[async_trait]
impl Module for Stub {
    /// The PROVIDER name, so `validate_requires` treats the stub as the provider a
    /// co-hosted consumer requires.
    fn name(&self) -> &str {
        &self.provider
    }

    /// None — a peer's foundations live in the peer; the stub only bridges the sync
    /// capability over the edge.
    fn requires(&self) -> Vec<String> {
        Vec::new()
    }

    /// Phase 1, BEFORE any consumer's `init`: `provide` the edge-backed clients under
    /// the provider's capability keys, so a co-hosted dependent's `require` resolves to
    /// a real QUIC caller, AND contribute the provider's front-door `route_bindings()`
    /// so any stub-holding process can front the provider's `#[http]` ops remotely.
    ///
    /// For `"characters"` the capability clients are `characters.ownership` (inventory
    /// resolves it for `list_character`'s authz) and `characters.player` from the
    /// generated player client — both over the SAME reconnecting caller — plus the
    /// player route bindings. `"inventory"` is a LEAF (no peer `require`s an inventory
    /// capability), so it contributes route bindings ONLY: a dead capability provide
    /// would be noise, add one only when a consumer appears.
    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        // A stub with no factories provides nothing. For an ACCIDENTAL empty (the composition
        // root forgot to pass the provider's `remote_factories()`) this is a wiring bug — fail
        // loudly rather than silently registering an inert module (preserving the fail-loud
        // guarantee the old per-provider `match`'s unknown-provider arm gave). A
        // `Stub::describe_peer` stub (`peer_only`) INTENTIONALLY has zero factories — it lives
        // to contribute its `PEER_SLOT` entry in `init` so a describe gateway fetches it — so it
        // is exempt: register provides nothing and returns Ok, and `init` still runs.
        if self.factories.is_empty() && !self.peer_only {
            anyhow::bail!(
                "remote: Stub for provider {:?} was constructed with zero factories — \
                 pass `<name>rpc::remote_factories()` into `Stub::new` (or use \
                 `Stub::describe_peer` for an intentional peer-only D2 stub)",
                self.provider
            );
        }
        // Hand each injected factory the capability caller AS an `opsapi::Caller`, so
        // the glue depends on the transport seam, never remote's concrete type. A single
        // stub hands its self-healing [`Reconnecting`] conn; a pooled stub hands its
        // round-robin [`Pool`] — the factory (and the consumer that `require`s the
        // capability) is unchanged and unaware which it got. Each factory `provide`s a
        // generated capability `Client` under the provider's capability key and/or
        // contributes the provider's front-door route bindings (Operation+OpBinding, no
        // LocalOp — `select_kind` resolves them Remote).
        let caller: Arc<dyn Caller> = match &self.backing {
            Backing::Single(s) => s.conn.clone(),
            Backing::Pooled(p) => p.pool.clone(),
        };
        for f in &self.factories {
            f(ctx, caller.clone());
        }
        tracing::info!(
            provider = %self.provider,
            factories = self.factories.len(),
            "remote stub registered — capability clients + front-door routes via injected factories"
        );
        Ok(())
    }

    /// The capability swap is entirely in `register`; the one wiring `init` does is
    /// contribute this provider's peer edge address to [`opsapi::PEER_SLOT`], so a
    /// co-hosted gateway front door can dial the provider Remote WITHOUT reading env
    /// itself — the module stays topology-blind, the composition root owns the address
    /// (via [`Stub::new`]). In a process with no gateway the contribution sits inert
    /// (unread) — harmless. The address stays an UNPARSED string: the gateway parses it
    /// lazily, preserving the Unavailable-not-panic taxonomy [`EdgeDialer`] relies on.
    ///
    /// `init` ALSO contributes a per-stub `httpmw::ReadyCheck` (`stub:<provider>`) to
    /// [`httpmw::READINESS_SLOT`], so a stub-holding process's `/readyz` reflects its
    /// peers' reachability instead of answering 200 with the whole fleet dead. A stub is
    /// a HARD synchronous dependency — a process cannot serve the provider's ops with the
    /// peer down — so an unreachable peer flipping this process unready is the intended
    /// semantics, and it fans out fleet-wide (every stub-holder reports its own peers).
    ///
    /// The reachability I/O is NOT done here: a background probe loop owned by the stub
    /// (spawned in `start`, torn down in `stop` — see [`Stub::spawn_probe`]/[`probe_loop`])
    /// dials the peer on a two-rate cadence ([`PROBE_INTERVAL_UNREADY`] 1s while unready,
    /// [`PROBE_INTERVAL_READY`] 5s while ready) and stamps a CACHED verdict plus a
    /// `last_probe_at` coarse timestamp. The `/readyz` check here reads ONLY that cache
    /// (zero I/O), so probe cost is fully decoupled from request rate — a flood of unauth,
    /// rate-limit-exempt `/readyz` requests can no longer amplify into per-request QUIC/mTLS
    /// handshakes (a 6-stub front like gateway-svc used to pay up to 6 fresh dials PER
    /// request; it now pays none). The seed is fail-closed (`Err("probe pending")` until
    /// the first probe completes), and a stalled/dead probe loop (no completed probe within
    /// [`PROBE_STALL_MAX`]) flips the check unready rather than freezing a stale-green
    /// verdict. The monolith hosts no stubs and is unaffected.
    ///
    /// A [`Stub::optional`] stub contributes the `PEER_SLOT` entry and nothing to
    /// [`httpmw::READINESS_SLOT`]: its peer is a soft dependency.
    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        ctx.contribute(
            opsapi::PEER_SLOT,
            opsapi::PeerAddr {
                provider: self.provider.clone(),
                addrs: self.peer_addrs.clone(),
            },
        );
        if self.optional {
            return Ok(());
        }
        // Zero-I/O readyz. A single stub reads the cached probe verdict (staleness-guarded
        // so a dead probe task can't freeze a stale-green verdict); a pooled stub delegates
        // to `Pool::readyz` (some-down-vs-all-down over the per-instance verdicts, also zero
        // I/O). Same slot, same `stub:<provider>` name in both — a stub-holding process's
        // `/readyz` reflects its peers either way.
        let name = format!("stub:{}", self.provider);
        match &self.backing {
            Backing::Single(s) => {
                let verdict = s.verdict.clone();
                let last_probe_at = s.last_probe_at.clone();
                ctx.contribute(
                    httpmw::READINESS_SLOT,
                    httpmw::ReadyCheck::new(name, move || {
                        let verdict = verdict.clone();
                        let last_probe_at = last_probe_at.clone();
                        async move {
                            let now = coarse_now_secs();
                            let stamp = last_probe_at.load(Ordering::SeqCst);
                            // Clone the cached verdict OUT and drop the std guard before
                            // computing the decision — the guard must never cross an
                            // `.await` (and this closure has none). The verdict is then a
                            // PURE function of the cached result + staleness clock.
                            let cached = verdict.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            readiness_verdict(&cached, stamp, now)
                        }
                    }),
                );
            }
            Backing::Pooled(p) => {
                let pool = p.pool.clone();
                ctx.contribute(
                    httpmw::READINESS_SLOT,
                    httpmw::ReadyCheck::new(name, move || {
                        let pool = pool.clone();
                        // `Pool::readyz` is a pure read of the cached per-instance verdicts
                        // (no dial), so this closure has no `.await` of its own.
                        async move { pool.readyz() }
                    }),
                );
            }
        }
        Ok(())
    }

    /// Runs every [`RemoteBoot`] tagged with THIS stub's provider (Step 5). A factory
    /// registers a boot hook in `register` for a start-time async action its pure swap
    /// cannot do — e.g. `configrpc`'s `CachedConfig` boot-fill (one `snapshot()`, fail
    /// loud if config-svc is down). Filtering by provider keeps a hook to its own
    /// provider's stub, so it runs exactly once even when a process holds several
    /// stubs. A boot error fails process startup loudly (config is a hard dependency).
    /// Each hook is bounded by [`BOOT_TIMEOUT`] — see its doc for why a live-but-slow
    /// peer now fails startup instead of hanging it (and every module start after it,
    /// since `App::start` awaits module starts sequentially and unbounded).
    async fn start(&self, ctx: &Context) -> anyhow::Result<()> {
        // Boot hooks first (ordered, and they fail-loud on a dead hard dependency)…
        self.start_with_boot_timeout(ctx, BOOT_TIMEOUT).await?;
        // …then arm the liveness machinery: a single stub's background reachability probe,
        // or a pooled stub's background refresh loop (which brings the pool's instance set +
        // per-instance probes up independently of request traffic). An optional single stub
        // arms no probe: nothing reads its verdict (see `Stub::optional`).
        match &self.backing {
            Backing::Single(_) if self.optional => {}
            Backing::Single(_) => self.spawn_probe(PROBE_INTERVAL_READY, PROBE_INTERVAL_UNREADY),
            Backing::Pooled(_) => self.spawn_pool_refresh(),
        }
        Ok(())
    }

    /// Tears down the background probe task (grace-then-abort, mirroring the scheduler)
    /// and closes the persistent edge connection (if one was ever dialed). Safe when the
    /// probe was never spawned (start-unwind before this stub started): the `Option::take`
    /// guards leave `None`.
    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        match &self.backing {
            Backing::Single(s) => {
                if let Some(tx) = s.probe_stop.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(true);
                }
                // Take the handle out into a local so the std guard is dropped BEFORE the
                // await below (a `MutexGuard` is not `Send` and must never cross `.await`).
                let task = s.probe_task.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(mut task) = task {
                    match tokio::time::timeout(PROBE_STOP_GRACE, &mut task).await {
                        Ok(_) => {}
                        Err(_) => {
                            task.abort();
                            let _ = task.await; // await the abort so we don't leak the task
                        }
                    }
                }
                s.conn.close().await;
            }
            Backing::Pooled(p) => {
                if let Some(tx) = p.refresh_stop.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(true);
                }
                let task = p.refresh_task.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(mut task) = task {
                    match tokio::time::timeout(PROBE_STOP_GRACE, &mut task).await {
                        Ok(_) => {}
                        Err(_) => {
                            task.abort();
                            let _ = task.await;
                        }
                    }
                }
                // Grace-then-abort the per-instance probes + close every instance conn.
                p.pool.stop().await;
            }
        }
        Ok(())
    }
}

// ===========================================================================
// Tests. The reconnecting caller's redial-once logic is exercised with a fake
// dial/conn seam (no QUIC); the injected-factory swap is proven with LOCAL fake
// factories (no `api/` crate — the core-leaf rule), asserting `register` runs every
// factory and that a zero-factory stub fails loudly. The REAL glue factories
// (`<name>rpc::remote_factories()`) are covered by their own crates + split-proof.
// ===========================================================================
#[cfg(test)]
mod tests;

// Step 1 (B1 repro): a real-edge redial test that boots an `edge::Server`, primes the
// crate-private `Reconnecting<EdgeDialer>` cache with a live call, tears the peer down,
// and re-boots it on the SAME port — then loops until the reconnecting caller recovers
// (or a bounded hang-guard fires with the full observed error sequence). Separate file
// per the tests-in-separate-files rule; same crate so it reaches the private seam.
#[cfg(test)]
#[path = "redial_tests.rs"]
mod redial_tests;
