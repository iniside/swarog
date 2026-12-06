//! The per-instance lifecycle and the readiness probe: one [`Instance`] per edge address
//! with its own probe-fed [`InstanceHealth`], and the [`probe_loop`] family that stamps it.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use futures::future::BoxFuture;
use opsapi::Caller;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::{constant_resolver, EdgeDialer, PeerResolver, Reconnecting};

// ---------------------------------------------------------------------------
// The per-stub readiness probe (the `/readyz` contribution).
// ---------------------------------------------------------------------------

/// Probe cadence while the peer is reachable — gentle re-check so a healthy fleet
/// pays almost nothing.
pub(crate) const PROBE_INTERVAL_READY: Duration = Duration::from_secs(5);
/// Probe cadence while the peer is unreachable — fast so a recovery (or an initial
/// come-up) is detected quickly.
pub(crate) const PROBE_INTERVAL_UNREADY: Duration = Duration::from_secs(1);
/// Staleness bound (3x [`PROBE_INTERVAL_READY`]): if no probe has COMPLETED in this
/// long the readyz check reports unready even if the last cached verdict was `Ok`,
/// so a dead/stuck probe task cannot freeze a stale-green verdict.
pub(crate) const PROBE_STALL_MAX: Duration = Duration::from_secs(15);
/// Grace given to the probe task to observe the stop signal before it is aborted —
/// larger than `probe_peer`'s 1s inner dial timeout so a probe mid-dial finishes
/// cleanly rather than being force-aborted in the common case.
pub(crate) const PROBE_STOP_GRACE: Duration = Duration::from_secs(2);

/// Coarse monotonic seconds since first call, for the probe staleness stamp (mirrors
/// `asyncevents::coarse_now_secs`). Cheap, wall-clock-independent, never negative.
pub(crate) fn coarse_now_secs() -> u64 {
    static BASE: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    BASE.get_or_init(std::time::Instant::now).elapsed().as_secs()
}

/// The stub's `/readyz` verdict as a PURE function of the cached probe result and the
/// staleness clock — NO I/O, no dialer, no async, so zero-I/O is guaranteed by
/// construction (not inferred from timing). `last_probe_at`/`now_secs` are coarse
/// seconds (`0` = never probed). A nonzero stamp older than [`PROBE_STALL_MAX`] flips
/// unready even if `cached` is `Ok`, so a dead probe task can't freeze a stale-green
/// verdict; a `0` stamp falls through to `cached` (the fail-closed `Err("probe pending")`
/// seed until the first probe completes).
pub(crate) fn readiness_verdict(
    cached: &Result<(), String>,
    last_probe_at: u64,
    now_secs: u64,
) -> Result<(), String> {
    if last_probe_at != 0 && now_secs.saturating_sub(last_probe_at) > PROBE_STALL_MAX.as_secs() {
        return Err(format!(
            "stub probe stalled: no completed peer probe in >{}s (probe task may have died)",
            PROBE_STALL_MAX.as_secs()
        ));
    }
    cached.clone()
}

/// The background reachability probe loop owned by each [`crate::Stub`]. It is the ONLY
/// runtime caller of [`probe_peer`]: it dials the peer on a two-rate cadence (fast
/// while unready, gentle while ready), stamps the shared cached verdict + the
/// `last_probe_at` coarse timestamp, and never holds the std guard across the dial
/// (`probe_peer` is awaited BEFORE the lock). The `/readyz` [`httpmw::ReadyCheck`]
/// only READS that cache, so probe cost is decoupled from request rate.
pub(crate) async fn probe_loop(
    resolve: PeerResolver,
    verdict: Arc<StdMutex<Result<(), String>>>,
    last_probe_at: Arc<AtomicU64>,
    ready: Duration,
    unready: Duration,
    mut stop: watch::Receiver<bool>,
) {
    loop {
        // Dial OUTSIDE any lock — the std guard must never cross an `.await`. Re-resolve
        // each pass through the SAME resolver the dialer uses, so a moved peer flips the
        // readyz verdict too; an unresolvable peer is itself an unready verdict.
        let v = probe_via_resolver(&resolve).await;
        let is_err = v.is_err();
        *verdict.lock().unwrap_or_else(|e| e.into_inner()) = v;
        // `.max(1)` so a completed probe at t=0 is distinguishable from "never probed".
        last_probe_at.store(coarse_now_secs().max(1), Ordering::SeqCst);
        let wait = if is_err { unready } else { ready };
        tokio::select! {
            _ = stop.changed() => return,
            _ = tokio::time::sleep(wait) => {}
        }
    }
}

/// Resolves the peer address through the SAME [`crate::PeerResolver`] the dialer uses, then
/// runs the bounded connectivity [`probe_peer`] against it. A resolver failure is itself
/// an unready verdict — a peer whose address cannot be resolved is not reachable.
async fn probe_via_resolver(resolve: &PeerResolver) -> Result<(), String> {
    let addr = resolve()
        .await
        .map_err(|e| format!("cannot resolve peer edge addr: {e}"))?;
    probe_peer(addr).await
}

/// The bounded connectivity probe backing each stub's `/readyz` [`httpmw::ReadyCheck`].
/// Parses `peer_addr`, resolves the shared dev CA, and dials the peer's QUIC edge —
/// returning `Ok(())` iff a fresh mTLS connection completes, or an `Err(String)`
/// naming the failure (bad addr / unavailable CA / timeout / dial error). The dial is
/// wrapped in a HARD 1s inner timeout, deliberately embedded here rather than relying
/// solely on `core/app`'s outer `READY_CHECK_TIMEOUT`: a hung QUIC handshake must not
/// outlive the probe and leak a pending dial even if the outer bound were ever removed.
/// The dial mirrors [EdgeDialer::dial](crate::dialer::Dialer::dial) (same shared-anchor mutual-TLS path).
pub(crate) async fn probe_peer(peer_addr: String) -> Result<(), String> {
    let addr: SocketAddr = peer_addr
        .parse()
        .map_err(|e| format!("bad peer edge addr {peer_addr:?}: {e}"))?;
    let ca = edge::shared_dev_ca().map_err(|e| format!("shared dev CA unavailable: {e}"))?;
    match tokio::time::timeout(Duration::from_secs(1), edge::Client::dial(addr, &ca)).await {
        Err(_elapsed) => Err(format!("dial to {addr} timed out after 1s")),
        Ok(Err(e)) => Err(format!("dial to {addr} failed: {e}")),
        Ok(Ok(client)) => {
            // A completed handshake is the readiness signal; drop the probe connection
            // immediately (the real capability calls hold their own reconnecting conn).
            client.close();
            Ok(())
        }
    }
}

/// Per-instance health, stamped by that instance's own [`probe_loop`] and READ (zero
/// I/O) by pool selection + the pool's `/readyz`. One of these PER instance — the
/// fan-out of the single-`Stub` verdict cache. Reuses [`readiness_verdict`] so the
/// dead-probe-task staleness guard applies per instance too.
pub(crate) struct InstanceHealth {
    pub(crate) verdict: Arc<StdMutex<Result<(), String>>>,
    pub(crate) last_probe_at: Arc<AtomicU64>,
}

impl InstanceHealth {
    /// The fail-closed seed: unknown reachability = not healthy until the first probe
    /// completes (mirrors the single `Stub`'s verdict seed).
    pub(crate) fn seed() -> InstanceHealth {
        InstanceHealth {
            verdict: Arc::new(StdMutex::new(Err("probe pending".to_string()))),
            last_probe_at: Arc::new(AtomicU64::new(0)),
        }
    }

    /// A COMPLETED probe verdict of `Ok`, fresh (not stale-flipped). Drives the pool's
    /// `/readyz` some-down-vs-all-down decision.
    pub(crate) fn healthy(&self, now: u64) -> bool {
        let cached = self.verdict.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let stamp = self.last_probe_at.load(Ordering::SeqCst);
        readiness_verdict(&cached, stamp, now).is_ok()
    }

    /// Whether pool SELECTION may route to this instance. Selectable = never-probed
    /// (`stamp == 0`, the optimistic cold-start — the single-conn caller likewise always
    /// ATTEMPTS a dial rather than gating on the probe) OR currently [`InstanceHealth::healthy`]. A
    /// completed-and-failed (or stale) probe makes an instance non-selectable, so
    /// selection skips a known corpse instead of routing part of the traffic nowhere.
    pub(crate) fn is_selectable(&self, now: u64) -> bool {
        let stamp = self.last_probe_at.load(Ordering::SeqCst);
        stamp == 0 || self.healthy(now)
    }
}

/// The teardown handle for one instance's background probe task (present only for a
/// real edge instance; a test/fake instance has `None`).
pub(crate) struct ProbeHandle {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

/// The leak net for the probe task, on the handle that OWNS it rather than on any of its
/// holders: `JoinHandle`'s own `Drop` DETACHES the task, so every path that drops a handle
/// without joining it would otherwise leave a probe dialing forever. Holders are several
/// and each has its own way of skipping teardown — an `Instance` dropped from a `Pool` that
/// was never stopped, the `removed` vec of a reconcile whose detached teardown task is cut
/// short, and the frame of a `stop_probe` cancelled by a truncated module `stop` (where the
/// handle is a local, out of reach of any holder's `Drop`). Aborting here covers all of
/// them. Abort is sync-safe and `Drop` must never block/await, so only the task is stopped
/// (the connection closes as its `Arc`s drop), and aborting an already-joined task is a
/// no-op — so the graceful [`Instance::stop_probe`] path stays authoritative.
impl Drop for ProbeHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Closes an instance's underlying edge connection on teardown. Boxed because [`crate::Pool`]
/// holds each instance's caller as `Arc<dyn Caller>` (for fake-injectability) and
/// `Caller` has no `close` — the edge factory captures the concrete `Reconnecting` in
/// this closure so the pool can still drain a dropped instance's connection.
pub(crate) type InstanceCloser = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

/// One pooled instance: a FIXED edge address, its own self-healing caller (a
/// `Reconnecting<EdgeDialer>` on a constant resolver in production), its own probe-fed
/// [`InstanceHealth`], and the teardown handles for the probe + connection.
pub(crate) struct Instance {
    pub(crate) addr: String,
    pub(crate) caller: Arc<dyn Caller>,
    pub(crate) health: Arc<InstanceHealth>,
    pub(crate) probe: Option<ProbeHandle>,
    pub(crate) close: InstanceCloser,
}

impl Instance {
    /// Grace-then-abort the probe task (mirrors [Stub::stop](lifecycle::Module::stop)) — called when this
    /// instance is dropped from the set (scaled away) or the whole pool stops.
    pub(crate) async fn stop_probe(&mut self) {
        if let Some(mut p) = self.probe.take() {
            let _ = p.stop.send(true);
            // The handle stays INSIDE `ProbeHandle` (its `Drop` cannot be partially moved
            // out of), which is also what makes a cancellation here safe: the local `p`
            // drops and aborts.
            if tokio::time::timeout(PROBE_STOP_GRACE, &mut p.task).await.is_err() {
                p.task.abort();
                let _ = (&mut p.task).await;
            }
        }
    }
}

/// Builds a per-instance [`Instance`] factory over the REAL edge transport: a fixed
/// address ⇒ a `constant_resolver` ⇒ a `Reconnecting<EdgeDialer>` caller + a spawned
/// [`probe_loop`] stamping that instance's health. Injected into [`crate::Pool::with_factory`]
/// so tests can swap a fake transport for it.
pub(crate) type InstanceFactory = Arc<dyn Fn(&str) -> Instance + Send + Sync>;

pub(crate) fn edge_instance_factory(ready: Duration, unready: Duration) -> InstanceFactory {
    Arc::new(move |addr: &str| {
        let addr = addr.to_string();
        let resolver = constant_resolver(addr.clone());
        let recon = Arc::new(Reconnecting::new(EdgeDialer {
            resolve: resolver.clone(),
        }));
        let caller: Arc<dyn Caller> = recon.clone();
        let health = Arc::new(InstanceHealth::seed());
        // One probe loop PER instance (the fan-out), dialing this instance's fixed addr.
        let (stop, stop_rx) = watch::channel(false);
        let task = tokio::spawn(probe_loop(
            resolver,
            health.verdict.clone(),
            health.last_probe_at.clone(),
            ready,
            unready,
            stop_rx,
        ));
        let close: InstanceCloser = Arc::new(move || {
            let recon = recon.clone();
            Box::pin(async move { recon.close().await })
        });
        Instance {
            addr,
            caller,
            health,
            probe: Some(ProbeHandle { stop, task }),
            close,
        }
    })
}
