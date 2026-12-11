//! The describe-driven dynamic route table: the `__describe` re-fetch loop, the build from
//! the manifests peers advertise, and the refresh cadence plus the two budgets bounding it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opsapi::{Caller, OpBinding, Operation};

use crate::{FrontDoor, RouteTable, provider_of};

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
pub(crate) const DESCRIBE_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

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
pub(crate) const DESCRIBE_PEER_TIMEOUT: Duration = Duration::from_secs(6);

/// Grace given to the describe-refresh task to observe the stop signal before
/// [`Gateway::stop`](crate::Module::stop) aborts it. Reuses the 2s shape of `remote`'s `PROBE_STOP_GRACE`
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
pub(crate) const DESCRIBE_STOP_GRACE: Duration = Duration::from_secs(2);

/// Fetches one peer's `__describe` manifest given its provider name and address SET. Injected
/// so the refresh loop is testable with an in-process fake (production dials the real edge via
/// [`production_describe_fetcher`]).
type DescribeFuture = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<opsapi::DescribeManifest, opsapi::Error>> + Send>,
>;
pub(crate) type DescribeFetcher = Arc<dyn Fn(String, Vec<String>) -> DescribeFuture + Send + Sync>;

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
pub(crate) fn production_describe_fetcher() -> DescribeFetcher {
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
pub(crate) fn build_describe_table(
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
pub(crate) struct DescribeRouter {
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
    pub(crate) fn new(
        front: Arc<FrontDoor>,
        peers: Vec<opsapi::PeerAddr>,
        fetch: DescribeFetcher,
    ) -> Self {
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
    pub(crate) async fn refresh_once(&mut self) -> anyhow::Result<()> {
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
    /// `Gateway::front_door`, the axum router and the client-plane handler — keeps alive well past
    /// this task, so `Gateway::stop` stops them explicitly via [`FrontDoor::stop_pools`].
    /// `stop_rx` is observed only between passes; see [`DESCRIBE_STOP_GRACE`].
    pub(crate) fn spawn(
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
