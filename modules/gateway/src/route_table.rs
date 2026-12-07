//! The gateway's operation route table and its per-provider dispatch pools, plus
//! `TableCell`, the two storage modes a `FrontDoor` holds.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use contrib::Slots;
use opsapi::{
    Caller, Error, Identity, LocalInvoker, OpBinding, Operation, PathArgs, parse_pattern,
    pattern_overlaps,
};

use crate::{
    BackendKind, LocalBackend, OperationBackend, POOL_STOP_BUDGET, RemoteBackend, Route,
    match_pattern,
    path_segments, provider_of, select_kind,
};
/// The gateway's operation route table + backend material, built once from the slots.
pub(crate) struct RouteTable {
    pub(crate) routes: Vec<Route>,
    /// In-process invokers (method → invoker). Presence decides Local vs Remote.
    invokers: Arc<HashMap<String, LocalInvoker>>,
    /// Peer edge address SET per provider (provider → ALL its live instances as UNPARSED
    /// `host:port` strings), collected from `opsapi::PEER_SLOT` — one entry per
    /// `remote::Stub` the composition root wired. `remote_caller` looks a provider up here
    /// and builds a round-robin `remote::Pool` over the set (C2), instead of reading a
    /// per-provider edge-address env var: topology is injected by the composition root,
    /// never read inside this module. A single-instance provider is a one-element set — a
    /// pool-of-1.
    pub(crate) peers: HashMap<String, Vec<String>>,
    /// Lazily-built per-provider callers (a self-healing `remote::Pool` over the instance
    /// set), shared across requests to that provider and PERMANENT for the process life —
    /// an entry is NEVER evicted on a call error (the pool recovers a dead instance
    /// internally; see [`RouteTable::dispatch`]). Torn down only at module `stop`
    /// ([`RouteTable::stop_pools`], via the concrete handles in [`RouteTable::pools`]).
    /// A `std::sync::Mutex` locked only for synchronous get/insert/remove — never
    /// held across an await (the `keys.rs` cache rule), so a slow dial to one
    /// provider can never block cache hits for the others.
    pub(crate) remotes: Mutex<HashMap<String, Arc<dyn Caller>>>,
    /// The TEARDOWN handle for the subset of [`RouteTable::remotes`] this module actually
    /// minted (provider → the concrete `remote::Pool` behind the type-erased `Arc<dyn
    /// Caller>`). `remotes` is deliberately type-erased (unit tests inject fake callers), so
    /// the erased side cannot be stopped; a `Pool` is only cleaned up by its `Drop` safety
    /// net (probe ABORT, no connection close) and only once its LAST `Arc` goes — which, for
    /// the installed table, is long after module teardown (the `FrontDoor` is retained by
    /// `Gateway::front_door`, the mounted axum router, and the player handler). Keeping the
    /// concrete `Arc<remote::Pool>` here gives [`RouteTable::stop_pools`] the graceful
    /// `Pool::stop` (probe grace-then-abort + connection close) the owning module calls.
    /// Carried across a describe refresh together with its `remotes` entry
    /// ([`RouteTable::adopt_remote`]) so a pool that survives rebuilds stays stoppable.
    pub(crate) pools: Mutex<HashMap<String, Arc<remote::Pool>>>,
    /// Per-provider dial flights (the `keys.rs` singleflight shape): while one
    /// request dials a provider, concurrent requests to the SAME provider queue on
    /// that provider's flight mutex and re-check the cache after it; requests to
    /// OTHER providers never touch it — a dead peer stalls only its own routes.
    /// Entries are `Weak` so a finished flight self-GCs (dead entries are purged on
    /// each [`RouteTable::flight`] call — the map is bounded by the fleet's provider
    /// count, so no saturation shed is needed here, unlike the attacker-keyed
    /// api-key flight table).
    pub(crate) flights: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
}

impl RouteTable {
    /// Reads the four opsapi slots and assembles the table, FAILING on any collision:
    /// two `OpBinding`s / `LocalOp`s / `Operation`s for one method, two `PeerAddr`s for
    /// one provider, or two operations whose verb + path pattern match the same request
    /// set. The slots are append-only multi-value contributions, so a duplicate is a
    /// wiring bug (two modules claiming the same op) that would otherwise resolve to a
    /// silent last-write-wins hybrid — [`Gateway::start`](crate::Module::start) calls this eagerly so the bug
    /// is a loud startup failure. An `Operation` with no paired `OpBinding` is a
    /// different wiring bug and is skipped rather than bound to an undecodable route
    /// (mirrors Go's `buildOpsMux`).
    pub(crate) fn build(slots: &Slots) -> anyhow::Result<RouteTable> {
        RouteTable::build_from_parts(
            slots.contributions(opsapi::SLOT),
            slots.contributions(opsapi::BINDING_SLOT),
            slots.contributions(opsapi::LOCAL_SLOT),
            slots.contributions(opsapi::PEER_SLOT),
        )
    }

    /// Assembles the table from the explicit contribution vectors, FAILING on any collision
    /// (the shared authority both the slot-built path — [`RouteTable::build`] — and the D2
    /// describe-built path ([`crate::build_describe_table`]) run through, so the collision-`bail!`
    /// fires identically no matter where the `Operation`s came from). The describe path
    /// passes `locals` empty (every stub-fronted op is Remote) and rebuilds this on EVERY
    /// re-fetch, so a duplicated method across describe-contributed peers is caught on each
    /// pass, not only at boot.
    pub(crate) fn build_from_parts(
        operations: Vec<Operation>,
        bindings: Vec<OpBinding>,
        locals: Vec<opsapi::LocalOp>,
        peer_addrs: Vec<opsapi::PeerAddr>,
    ) -> anyhow::Result<RouteTable> {
        let mut binding_by_method: HashMap<String, OpBinding> = HashMap::new();
        for b in bindings {
            if binding_by_method.contains_key(&b.method) {
                anyhow::bail!(
                    "gateway: duplicate OpBinding for method {:?} — two modules \
                     contributed a binding for the same op",
                    b.method
                );
            }
            binding_by_method.insert(b.method.clone(), b);
        }

        let mut invokers: HashMap<String, LocalInvoker> = HashMap::new();
        for l in locals {
            if invokers.contains_key(&l.method) {
                anyhow::bail!(
                    "gateway: duplicate LocalOp for method {:?} — two modules claim \
                     to serve the same op locally",
                    l.method
                );
            }
            invokers.insert(l.method.clone(), l.invoke);
        }

        let mut peers: HashMap<String, Vec<String>> = HashMap::new();
        for p in peer_addrs {
            if let Some(existing) = peers.get(&p.provider) {
                anyhow::bail!(
                    "gateway: duplicate peer for provider {:?} — {:?} and {:?} both \
                     contributed (two remote::Stubs for one provider)",
                    p.provider,
                    existing,
                    p.addrs
                );
            }
            // Carry the WHOLE instance set (C2): `remote_caller` builds a round-robin
            // `remote::Pool` over it so HTTP-dispatched Remote ops spread across every live
            // instance. An empty set surfaces as a per-request 503 (the pool is un-routable),
            // mirroring the lazy-resolve contract.
            peers.insert(p.provider, p.addrs);
        }

        let mut routes: Vec<Route> = Vec::new();
        for op in operations {
            if routes.iter().any(|r| r.op.method == op.method) {
                anyhow::bail!(
                    "gateway: duplicate Operation for method {:?} — two modules \
                     contributed an operation with the same method id",
                    op.method
                );
            }
            let Some(binding) = binding_by_method.get(&op.method).cloned() else {
                tracing::warn!(method = %op.method, "gateway: operation has no binding; skipping");
                continue;
            };
            let pattern = parse_pattern(&op.path);
            if let Some(existing) = routes
                .iter()
                .find(|r| r.op.verb.eq_ignore_ascii_case(&op.verb) && pattern_overlaps(&r.pattern, &pattern))
            {
                anyhow::bail!(
                    "gateway: route {} {:?} and {} {:?} may overlap — the same request \
                     could match both (methods {:?} and {:?})",
                    existing.op.verb,
                    existing.op.path,
                    op.verb,
                    op.path,
                    existing.op.method,
                    op.method
                );
            }
            routes.push(Route { op, binding, pattern });
        }

        Ok(RouteTable {
            routes,
            invokers: Arc::new(invokers),
            peers,
            remotes: Mutex::new(HashMap::new()),
            pools: Mutex::new(HashMap::new()),
            flights: Mutex::new(HashMap::new()),
        })
    }

    /// Finds the first route whose verb and path pattern match, returning it with the
    /// extracted path-wildcard values.
    pub(crate) fn find(&self, method: &str, path: &str) -> Option<(&Route, PathArgs)> {
        let parts = path_segments(path);
        for r in &self.routes {
            if r.op.verb.eq_ignore_ascii_case(method) {
                if let Some(args) = match_pattern(&r.pattern, &parts) {
                    return Some((r, args));
                }
            }
        }
        None
    }

    /// Finds a route by its rpc METHOD name — the player plane's lookup (there is no
    /// verb/path on that plane). A miss means the method is not player-reachable:
    /// only `#[http]`-bound ops are ever contributed to the table, so a wire-only
    /// internal method is invisible here by construction.
    pub(crate) fn find_by_method(&self, method: &str) -> Option<&Route> {
        self.routes.iter().find(|r| r.op.method == method)
    }

    /// Dispatches `op` on the topology-correct backend: a [`LocalBackend`] when this
    /// process holds the invoker, else a [`RemoteBackend`] over the provider's cached
    /// `remote::Pool`. Serves BOTH planes — the HTTP handler and the player handler
    /// funnel through here.
    ///
    /// **No evict-on-error (C2).** The cached per-provider caller is a self-healing
    /// `remote::Pool` (per-instance `Reconnecting` reconnect + probe-fed skip-dead), so
    /// it is PERMANENT for the process life — built once by [`RouteTable::remote_caller`], torn down
    /// only at module `stop` ([`RouteTable::stop_pools`]; `remote::Pool`'s own `Drop` is
    /// merely the probe-abort safety net for a pool that is dropped instead). A per-instance
    /// or transient call error must NOT tear the whole pool down: doing so would defeat
    /// the pool's skip-dead (the aborted probe never completes to mark the dead instance
    /// non-selectable) and, worse, a fresh pool resets the round-robin cursor to 0 —
    /// re-picking a dead first instance every request, 100% failure to a provider one of
    /// whose N instances is down. The pool recovers a dead instance internally within a
    /// probe cycle, exactly like the capability-stub pool. This mirrors the pre-pool
    /// evict-and-redial logic being subsumed by the pool's OWN reconnect; there is no
    /// error class a rebuild fixes that the pool doesn't already handle (a definitive
    /// `NotFound`/unknown-method is a ROUTING fact, not peer health — rebuilding the pool
    /// changes nothing).
    pub(crate) async fn dispatch(
        &self,
        op: &Operation,
        identity: Identity,
        req: Vec<u8>,
    ) -> Result<Vec<u8>, Error> {
        match select_kind(&self.invokers, &op.method) {
            BackendKind::Local => {
                LocalBackend::new(self.invokers.clone()).invoke(op, identity, req).await
            }
            BackendKind::Remote => {
                let provider = provider_of(&op.method);
                let caller = self.remote_caller(provider).await?;
                RemoteBackend::new(caller).invoke(op, identity, req).await
            }
        }
    }

    /// Gets (or lazily builds + caches) the provider's round-robin `remote::Pool`. The
    /// peer's QUIC instance SET comes from the `opsapi::PEER_SLOT` contribution the
    /// composition root's `remote::Stub` wired (collected into [`RouteTable::peers`] at
    /// build); the pool is reused across requests and PERMANENT — never evicted on a call
    /// error (see [`RouteTable::dispatch`]). Each instance's address is parsed lazily by
    /// the pool at dial time, so a bad address is a per-request `Unavailable` (503), never
    /// a startup panic — the `remote::Stub` contributes the raw strings for exactly this
    /// reason. In M1's per-svc topology
    /// every op a process serves is local, so this is the seam that lets a unified
    /// front-door route cross-provider without any per-module HTTP shim — exercised
    /// directly in the `RemoteBackend` tests.
    ///
    /// **Per-provider singleflight (the `keys.rs` flight shape):** no lock is ever
    /// held across an await. A cache miss resolves this provider's flight mutex
    /// synchronously, awaits ONLY that flight, re-checks the cache (a concurrent
    /// winner's client is reused, not re-dialed), then dials — bounded by the edge
    /// client's `DIAL_DEADLINE` — and publishes the client. A provider whose dial
    /// hangs therefore stalls only its own requests, never first dials to healthy
    /// peers (previously one `tokio::sync::Mutex` was held across the dial await,
    /// serialising ALL providers behind the slowest).
    pub(crate) async fn remote_caller(&self, provider: &str) -> Result<Arc<dyn Caller>, Error> {
        if let Some(c) = self.cached_remote(provider) {
            return Ok(c);
        }
        let flight = self.flight(provider);
        let _flight_guard = flight.lock_owned().await;
        if let Some(c) = self.cached_remote(provider) {
            return Ok(c);
        }
        let addrs = self
            .peers
            .get(provider)
            .ok_or_else(|| {
                Error::unavailable(format!(
                    "gateway: no peer contributed for provider {provider:?} \
                     (wire a remote::Stub in this process's main)"
                ))
            })?
            .clone();
        // Build a client-side round-robin `remote::Pool` over this provider's resolved
        // instance SET (C2). Construction is synchronous (no dial): the pool dials +
        // probes each instance lazily on its first `call`, so a slow/dead instance is a
        // per-request 503 inside the pool, never a construction-time hang here. A
        // single-instance provider degenerates to a pool-of-1 — behaviourally the same
        // self-healing dial the bare `edge::Client` gave, plus retry-mode-honouring replay.
        //
        // [SHARED-VS-SEPARATE — flagged] This pool is DISTINCT from the capability stub's
        // pool (in `remote::Stub`): they cannot share a live object across the
        // module/`core` boundary (the stub contributes DATA to PEER_SLOT, not its Pool).
        // The stub's pool re-resolves the LIST live off the agent; this one round-robins
        // over the BOOT snapshot PEER_SLOT carries (contributed in `init` before any I/O,
        // so it cannot re-resolve). Both spread across every instance the boot resolve saw
        // — a scale event reaches HTTP dispatch on the next process boot, the capability
        // path live. Deliberate for C2; a live route-table re-resolve is out of scope.
        let list: remote::PeerListResolver = {
            let addrs = addrs.clone();
            Arc::new(move || {
                let addrs = addrs.clone();
                Box::pin(async move { Ok(addrs.clone()) })
            })
        };
        Ok(self.insert_caller(provider, Arc::new(remote::Pool::new(list))))
    }

    /// Publishes a freshly-minted pool as BOTH this table's dispatch caller and its teardown
    /// handle, returning the type-erased caller.
    ///
    /// ONE function on purpose: `remotes` (type-erased, dispatch) and `pools` (concrete,
    /// teardown) are two maps under two independent locks, and the invariant "a pool visible
    /// in `remotes` is stoppable via `pools`" is exactly what [`RouteTable::stop_pools`]
    /// rests on. Two inserts at the call site would make that invariant depend on their
    /// ORDER — publish `remotes` first and a concurrent [`RouteTable::adopt_remote`] (which
    /// reads `remotes` first) can carry a live pool into the next table WITHOUT its teardown
    /// handle, silently restoring the leak with no compile error and no test failure. Keeping
    /// both inserts here means the order cannot be split by a later edit.
    pub(crate) fn insert_caller(&self, provider: &str, pool: Arc<remote::Pool>) -> Arc<dyn Caller> {
        let caller: Arc<dyn Caller> = pool.clone();
        self.publish_caller(provider, Some(pool), caller.clone());
        caller
    }

    /// The SINGLE publisher for both maps (see [`RouteTable::insert_caller`] for why the two
    /// inserts must never be split across call sites). `pool` is `None` for a caller with no
    /// teardown handle — the unit tests' fake `Caller`s, carried for dispatch only.
    pub(crate) fn publish_caller(
        &self,
        provider: &str,
        pool: Option<Arc<remote::Pool>>,
        caller: Arc<dyn Caller>,
    ) {
        // Teardown handle FIRST, dispatch entry second: a reader that sees the caller in
        // `remotes` always sees its pool in `pools` too.
        if let Some(pool) = pool {
            self.pools
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(provider.to_string(), pool);
        }
        self.remotes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(provider.to_string(), caller);
    }

    /// Adopts `provider`'s live caller from a previously-installed table — the C2 no-evict
    /// carry-over at the describe-refresh boundary — together with its teardown handle when
    /// the caller is a table-minted [`remote::Pool`]. Without the second half a pool that
    /// survives rebuilds (the steady-state case) would be reachable for dispatch but
    /// invisible to [`RouteTable::stop_pools`]. Returns `false` when the previous table never
    /// built one (that provider simply dials lazily on its next request).
    pub(crate) fn adopt_remote(&self, provider: &str, from: &RouteTable) -> bool {
        let Some(caller) = from.cached_remote(provider) else {
            return false;
        };
        // Bind out of each lock before taking the next — no guard is ever held across
        // another table's lock (nor, here, across an await: this whole fn is synchronous).
        let carried = from
            .pools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(provider)
            .cloned();
        // Republish through the single publisher (pool + caller, in that order) so the new
        // table's two maps cannot disagree. `carried` is `None` for a non-pool `Caller` (the
        // unit tests' fakes): carried for dispatch, nothing to tear down. The ORIGINAL
        // `caller` object is moved across, not a re-erased clone, so identity is preserved.
        self.publish_caller(provider, carried, caller);
        true
    }

    /// Gracefully tears down every dispatch [`remote::Pool`] this table owns: per-instance
    /// probe grace-then-abort + connection close (`Pool::stop`, the same call
    /// `remote::Stub::stop` makes). Called by [`Gateway::stop`](crate::Module::stop). `drain`s, so a second call is
    /// a no-op. Only the CURRENTLY-installed table's pools are covered; a pool superseded by
    /// an earlier refresh (its provider's describe changed, so it was neither adopted nor
    /// reachable) already had its last `Arc` dropped at that swap, where `Pool`'s `Drop`
    /// aborted its probes.
    ///
    /// What this buys, precisely: NOT preventing an eternal leak — after `ordered_teardown`
    /// the process returns from `main` and every `Arc` dies anyway — but a graceful
    /// per-instance CONNECTION_CLOSE to each peer before exit, instead of peers discovering
    /// the front door's death by timeout. Cancellation destroys exactly that value, which is
    /// why the whole fan-out is bounded by [`POOL_STOP_BUDGET`] and runs CONCURRENTLY: serial
    /// `Pool::stop` is unbounded in practice (each instance is `stop_probe`, up to `remote`'s
    /// 2s probe grace, PLUS `Reconnecting::close` awaiting a tokio mutex that a dial holds for
    /// up to `edge`'s 5s `DIAL_DEADLINE`), so ONE half-open peer among 11 providers would burn
    /// the module's whole stop budget: `App::stop` would cancel this future, providers after
    /// the stuck one would never be stopped at all, and the stuck one would be worse off than
    /// unstopped — `Pool::stop` has already `mem::take`n its instances, so they sit in the
    /// cancelled future's frame, invisible even to `Drop`'s probe-abort net.
    pub(crate) async fn stop_pools(&self) {
        // Drain into a local so the std guard is dropped BEFORE the awaits below.
        let pools: Vec<Arc<remote::Pool>> = {
            let mut guard = self.pools.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, p)| p).collect()
        };
        if pools.is_empty() {
            return;
        }
        let total = pools.len();
        // `JoinSet` rather than a `futures` combinator: one slow pool no longer delays the
        // others, and the set ABORTS every still-running stop when it drops at the end of this
        // function — including the timeout path below — so nothing is left detached.
        let mut set = tokio::task::JoinSet::new();
        for pool in pools {
            set.spawn(async move { pool.stop().await });
        }
        let mut done = 0usize;
        let drain = async {
            while set.join_next().await.is_some() {
                done += 1;
            }
        };
        if tokio::time::timeout(POOL_STOP_BUDGET, drain).await.is_err() {
            tracing::warn!(
                stopped = done,
                total,
                budget_ms = POOL_STOP_BUDGET.as_millis(),
                "gateway: dispatch pool teardown exceeded its budget; aborting the rest \
                 (peers will see the connection drop instead of a graceful close)"
            );
        }
    }

    /// Serves `provider`'s client from the cache. The lock is never held across an
    /// await.
    pub(crate) fn cached_remote(&self, provider: &str) -> Option<Arc<dyn Caller>> {
        self.remotes.lock().unwrap().get(provider).cloned()
    }

    /// Resolves (or creates) `provider`'s dial-flight mutex — synchronous, the
    /// flights lock is never held across an await. Dead flights (every holder
    /// finished, `Weak` no longer upgrades) are purged on each call; the map is
    /// bounded by the provider count, so unlike `keys.rs` there is no saturation
    /// shed.
    pub(crate) fn flight(&self, provider: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut flights = self.flights.lock().unwrap();
        flights.retain(|_, weak| weak.strong_count() != 0);
        if let Some(lock) = flights.get(provider).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        flights.insert(provider.to_string(), Arc::downgrade(&lock));
        lock
    }
}

// ---------------------------------------------------------------------------
// TableCell — the two route-table storage modes
// ---------------------------------------------------------------------------

/// How a [`crate::FrontDoor`] stores its route table. Two disjoint modes so the monolith path is
/// untouched while the managed describe gateway (D2) gets a refreshable table:
///
/// * [`TableCell::Slots`] — built ONCE lazily from the process contribution slots
///   (`opsapi::SLOT`/…) on first access, then immutable. The monolith and every standalone
///   domain svc use this; `Gateway::start` validates it eagerly. UNCHANGED from before D2.
/// * [`TableCell::Dynamic`] — a swappable `Arc<RouteTable>` an external refresh loop (the
///   `start`-driven describe re-fetch) rebuilds on each successful pass. Read out (cloned)
///   per request; the `RwLock` is never held across an await.
pub(crate) enum TableCell {
    Slots(OnceLock<Arc<RouteTable>>),
    Dynamic(RwLock<Arc<RouteTable>>),
}
