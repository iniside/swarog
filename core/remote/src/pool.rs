//! The dispatch pool: [`PeerListResolver`], the round-robin [`Pool`] over per-instance
//! connections, its reconciliation and its health-driven selection and fan-out state.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::future::BoxFuture;
use opsapi::{Caller, Error, RetryMode};

use crate::{
    coarse_now_secs, edge_instance_factory, Instance, InstanceFactory, PROBE_INTERVAL_READY,
    PROBE_INTERVAL_UNREADY,
};

// ===========================================================================
// The client-side connection POOL (C1) — round-robin across a provider's live
// instances. It sits BESIDE `Reconnecting`: where `Reconnecting` holds ONE
// self-healing connection to ONE peer, a `Pool` holds ONE `Reconnecting` PER
// instance and spreads calls across the healthy ones. `Pool` is itself an
// `opsapi::Caller`, so it is a drop-in for a capability EXACTLY the way
// `Reconnecting` is — the gateway/consumer code that `require`s the capability is
// unchanged and unaware it got a pool.
//
// The seam that makes it work: each instance's edge address is FIXED (an instance
// does not move — it is the LIST of instances that changes as the orchestrator scales
// up/down), so each per-instance `Reconnecting<EdgeDialer>` dials a CONSTANT address
// (a `constant_resolver`, re-resolving nothing). It is the POOL that re-resolves the
// LIST — via a [`PeerListResolver`], the multi-address generalization of the single
// [`PeerResolver`] — and reconciles its instance set: a new address gets a fresh
// per-instance connection + probe, a removed address is dropped and its probe torn
// down. Per-instance health comes from a probe fan-out (one [`probe_loop`] per
// instance, one verdict each) so selection skips a known-dead instance.
// ===========================================================================

/// Resolves ALL live instance addresses of a provider — the load-balancing
/// generalization of [`crate::PeerResolver`]. In managed mode this wraps `resolve_peer`
/// WITHOUT the gateway's old `exactly_one` collapse (C2), so it answers the whole
/// `Vec<String>`; standalone it is a constant one-element list. Invoked by
/// [`Pool::refresh`] to reconcile the instance set; an `Err` (agent unreachable) leaves
/// the existing set in place for a later retry rather than tearing every instance down.
pub type PeerListResolver =
    Arc<dyn Fn() -> BoxFuture<'static, Result<Vec<String>, String>> + Send + Sync>;

/// How often [`Pool::call`] will RE-RESOLVE the instance list. The per-instance dialers
/// re-dial on their own reconnect and the per-instance probes flip health on their own
/// (1–5s) cadence; the LIST (which instances exist) changes only when the orchestrator
/// scales, so re-resolving it every request would hammer the agent for no benefit. The
/// throttle keeps `call` cheap in the common case (a claimed-slot compare-exchange, no
/// network) while still picking up a scale event within this bound. C2 may additionally
/// drive a background refresh; the throttle makes the two idempotent.
pub(crate) const POOL_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

/// Upper bound on ONE instance's [`Pool::deliver_all`] call, covering BOTH halves of that
/// future: the lazy dial a cold [`crate::Reconnecting`] performs inside it and the call that
/// follows. It must stay ABOVE `edge`'s own 5s dial deadline. Below it, a front whose QUIC
/// handshake is merely slow (cross-host RTT, loaded box, cold rustls) is cancelled
/// mid-dial, caches no connection, and is re-cancelled on every later batch — permanently
/// undeliverable over a link an ordinary capability call succeeds on. Above it, the dial
/// keeps its own deadline and this bound catches only the case it is for: a front that
/// connected and then stalled must cost one batch a bounded delay, never the drain's
/// liveness.
pub(crate) const FANOUT_CALL_TIMEOUT: Duration = Duration::from_secs(8);

/// [`Pool::deliver_all`]'s bound for an instance whose probe has COMPLETED and failed (or
/// gone stale) — the one place a probe verdict is allowed to influence a fan-out. It must
/// stay ABOVE [`crate::probe_peer`]'s own 1s dial: a front condemned for handshaking in 1.2s is
/// exactly the case the unconditional attempt exists for, and matching the probe's bound
/// would condemn it a second time. It must stay far BELOW [`FANOUT_CALL_TIMEOUT`]: a peer
/// that is listed but gone answers a UDP dial with silence, and the sender awaits its
/// batches sequentially, so this is what a corpse costs every batch to every live front.
pub(crate) const FANOUT_UNHEALTHY_TIMEOUT: Duration = Duration::from_secs(2);

/// A round-robin [`Caller`] over N per-instance connections. Holds a [`PeerListResolver`]
/// (the LIST source), the current instance set, an atomic round-robin cursor, and (via
/// each instance) probe-fed per-instance health. `call` refreshes the set (throttled),
/// picks the next SELECTABLE instance round-robin, and delegates to that instance's own
/// self-healing caller.
pub struct Pool {
    list: PeerListResolver,
    factory: InstanceFactory,
    /// The current instance set, reconciled by [`refresh`](Pool::refresh). A `std` mutex
    /// (never held across an `.await`): the delegated call happens AFTER the guard drops.
    pub(crate) instances: StdMutex<Vec<Instance>>,
    /// The round-robin cursor — advanced once per `call`, `% len` selects the start slot.
    cursor: AtomicU64,
    /// Coarse seconds of the last list re-resolution (`0` = never), backing the
    /// [`POOL_REFRESH_INTERVAL`] throttle so `call` does not re-resolve every request.
    last_refresh: AtomicU64,
    /// Monotonic per-resolve generation, assigned at the START of each resolve so a SLOW
    /// resolve (window N) cannot clobber a NEWER one (window N+1) that finished first: a
    /// resolve applies its reconcile ONLY if its generation is newer than the last APPLIED
    /// generation. Without this, a resolve taking longer than [`POOL_REFRESH_INTERVAL`]
    /// could land its stale list over a fresher set (transient staleness up to one interval).
    resolve_seq: AtomicU64,
    /// The generation of the resolve whose reconcile last WON (latest-resolve-wins). Read +
    /// written under the `instances` lock, so the generation check and the reconcile are
    /// atomic against a concurrent resolve.
    applied_gen: AtomicU64,
}

impl Pool {
    /// Builds a pool over the REAL edge transport (production). The instance set starts
    /// EMPTY and is populated on the first [`call`](Pool::call) refresh; until a probe
    /// completes the pool reports `/readyz` down (fail-closed cold start).
    pub fn new(list: PeerListResolver) -> Pool {
        Pool::with_factory(
            list,
            edge_instance_factory(PROBE_INTERVAL_READY, PROBE_INTERVAL_UNREADY),
        )
    }

    /// The factory-injectable constructor — production passes [`edge_instance_factory`];
    /// tests pass a fake-transport factory.
    pub(crate) fn with_factory(list: PeerListResolver, factory: InstanceFactory) -> Pool {
        Pool {
            list,
            factory,
            instances: StdMutex::new(Vec::new()),
            cursor: AtomicU64::new(0),
            last_refresh: AtomicU64::new(0),
            resolve_seq: AtomicU64::new(0),
            applied_gen: AtomicU64::new(0),
        }
    }

    /// Re-resolves the instance LIST (throttled by [`POOL_REFRESH_INTERVAL`]) and
    /// reconciles the set: add addresses that appeared, drop (and tear down) addresses
    /// that vanished, keep the rest untouched (so an existing instance's connection +
    /// cursor position + probe survive a refresh). A single concurrent caller wins the
    /// refresh (compare-exchange on `last_refresh`); the resolve runs OUTSIDE the set
    /// lock. A resolver error leaves the existing set in place.
    pub(crate) async fn refresh(&self) {
        let now = coarse_now_secs();
        let last = self.last_refresh.load(Ordering::SeqCst);
        if last != 0 && now.saturating_sub(last) < POOL_REFRESH_INTERVAL.as_secs() {
            return;
        }
        // Claim the refresh slot so two concurrent calls do not both resolve + rebuild.
        if self
            .last_refresh
            .compare_exchange(last, now.max(1), Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        self.refresh_once().await;
    }

    /// One resolve + reconcile, unthrottled (the [`refresh`](Pool::refresh) throttle gates
    /// how OFTEN this runs; the generation guard here handles ORDER when two do overlap).
    /// Assigns a generation at the start, resolves OUTSIDE the set lock, then applies the
    /// reconcile only if this is still the newest resolve — a slower older resolve is
    /// DROPPED (latest-resolve-wins). Vanished-instance teardown is DETACHED so it never
    /// sits on the request path (a scale-down removing K instances must not add
    /// K × [`crate::PROBE_STOP_GRACE`] to the one request that won the refresh).
    pub(crate) async fn refresh_once(&self) {
        // Generation assigned BEFORE the resolve await, so claim order = generation order.
        let my_gen = self.resolve_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let addrs = match (self.list)().await {
            Ok(a) => a,
            // Keep the existing set; the next refresh (>= one interval later) retries.
            Err(_e) => return,
        };
        let removed = {
            let mut g = self.instances.lock().unwrap_or_else(|e| e.into_inner());
            // Latest-resolve-wins: if a NEWER resolve already applied, drop this stale
            // result rather than clobbering the fresher set. The check + store + reconcile
            // are atomic under the set lock. (finding-5: a `call` may already hold a clone
            // of an instance's caller that reconcile drops here; a concurrent close then
            // yields a fail-closed 503 in a tiny window — self-limited, no corruption.)
            if my_gen <= self.applied_gen.load(Ordering::SeqCst) {
                Vec::new()
            } else {
                self.applied_gen.store(my_gen, Ordering::SeqCst);
                self.reconcile(&mut g, addrs)
            }
        };
        // Tear down vanished instances OFF the request path: detach so a slow
        // stop_probe/close (up to PROBE_STOP_GRACE each) never delays the caller. Each
        // task is bounded per instance and self-completes.
        if !removed.is_empty() {
            tokio::spawn(async move {
                for mut inst in removed {
                    inst.stop_probe().await;
                    (inst.close)().await;
                }
            });
        }
    }

    /// Reconciles `current` toward `addrs` (deduped, order-preserving): keep an existing
    /// instance whose addr is still wanted, build a fresh one for a new addr, and RETURN
    /// the instances whose addr vanished (the caller tears them down). Pure set algebra —
    /// spawning happens inside the factory, no `.await` here, so it runs under the lock.
    fn reconcile(&self, current: &mut Vec<Instance>, addrs: Vec<String>) -> Vec<Instance> {
        let mut seen = std::collections::HashSet::new();
        let wanted: Vec<String> = addrs.into_iter().filter(|a| seen.insert(a.clone())).collect();
        let mut removed = Vec::new();
        let mut kept: Vec<Instance> = Vec::new();
        for inst in current.drain(..) {
            if wanted.contains(&inst.addr) {
                kept.push(inst);
            } else {
                removed.push(inst);
            }
        }
        let mut result: Vec<Instance> = Vec::with_capacity(wanted.len());
        for addr in &wanted {
            if let Some(pos) = kept.iter().position(|i| &i.addr == addr) {
                result.push(kept.remove(pos));
            } else {
                result.push((self.factory)(addr));
            }
        }
        *current = result;
        removed
    }

    /// Picks the next SELECTABLE instance round-robin. Advances the cursor ONCE (so calls
    /// spread even across a stable set), then scans from that slot, skipping non-selectable
    /// (known-dead / stale) instances. `None` = empty set OR every instance known-down,
    /// which [`call`](Pool::call) maps to `Unavailable`.
    fn select(&self, instances: &[Instance], now: u64) -> Option<usize> {
        self.select_excluding(instances, now, None)
    }

    /// [`select`](Pool::select) with an OPTIONAL excluded address — the cursor half of the
    /// C3 cross-instance failover. On a permitted retry the pool must land on a DIFFERENT
    /// instance than the one that just died, so `exclude` names the dead instance's addr
    /// (matched by addr, not index, so a concurrent refresh reconciling the set cannot make
    /// the exclusion target the wrong slot). Advances the cursor exactly as `select` does —
    /// the cursor is the WHERE-a-retry-lands input, orthogonal to `RetryMode`'s WHETHER.
    /// `None` = no selectable instance OTHER than `exclude` exists.
    fn select_excluding(
        &self,
        instances: &[Instance],
        now: u64,
        exclude: Option<&str>,
    ) -> Option<usize> {
        let n = instances.len();
        if n == 0 {
            return None;
        }
        let start = (self.cursor.fetch_add(1, Ordering::SeqCst) % n as u64) as usize;
        for off in 0..n {
            let i = (start + off) % n;
            if exclude == Some(instances[i].addr.as_str()) {
                continue;
            }
            if instances[i].health.is_selectable(now) {
                return Some(i);
            }
        }
        None
    }

    /// The pool's `/readyz` verdict — some-down vs all-down. Zero I/O: reads the current
    /// instance set + each instance's cached probe verdict, resolving nothing. Ready iff
    /// at least one instance is [`healthy`](crate::InstanceHealth::healthy); Down only when EVERY resolved
    /// instance is down (or none resolved yet — the fail-closed cold start). This is the
    /// rethink C1 requires: a pool with one dead instance out of three is still Ready.
    fn readiness_at(&self, now: u64) -> Result<(), String> {
        let g = self.instances.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_empty() {
            return Err("remote pool: no resolved instances yet".to_string());
        }
        let total = g.len();
        let healthy = g.iter().filter(|i| i.health.healthy(now)).count();
        if healthy == 0 {
            return Err(format!("remote pool: all {total} instance(s) down"));
        }
        Ok(())
    }

    /// [`readiness_at`](Pool::readiness_at) at the current coarse time — the entry point a
    /// C2 `httpmw::ReadyCheck` will call (zero I/O, reads the cached verdicts only).
    pub fn readyz(&self) -> Result<(), String> {
        self.readiness_at(coarse_now_secs())
    }

    /// Tears down every instance (probe task + connection) — the pool's `stop`, wired by
    /// the owning [`crate::Stub`] / [`crate::PushSender`] in C2.
    ///
    /// Instances are torn down CONCURRENTLY, so the whole call costs about one
    /// [`crate::PROBE_STOP_GRACE`] rather than N of them. Sequentially it did not fit inside a
    /// module's `MODULE_STOP_GRACE_MS` past two instances, and a truncated `stop` is the
    /// worst outcome available: the instances taken out of the set here would drop without
    /// their teardown running.
    pub async fn stop(&self) {
        let taken: Vec<Instance> = {
            let mut g = self.instances.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *g)
        };
        futures::future::join_all(taken.into_iter().map(|mut inst| async move {
            inst.stop_probe().await;
            (inst.close)().await;
        }))
        .await;
    }

    /// The zero-I/O state a best-effort FAN-OUT sender needs before deciding whether to
    /// hold a message or drop it. It answers a SET question — has the list been resolved,
    /// and did it resolve to anything — deliberately NOT the health question
    /// [`readyz`](Pool::readyz) answers: an instance's probe verdict must not decide
    /// whether a best-effort message is attempted (see [`deliver_all`](Pool::deliver_all)).
    pub(crate) fn fanout_state(&self) -> FanoutState {
        let g = self.instances.lock().unwrap_or_else(|e| e.into_inner());
        // Read under the set lock: `applied_gen` is written there by `refresh_once`, so the
        // generation and the set it produced can never be observed apart.
        if self.applied_gen.load(Ordering::SeqCst) == 0 {
            return FanoutState::Unresolved;
        }
        match g.len() {
            0 => FanoutState::Empty,
            n => FanoutState::Ready(n),
        }
    }

    /// Calls EVERY resolved instance concurrently and answers how many accepted — the
    /// fan-out counterpart of [`call`](Caller::call)'s round-robin select-one. A backplane
    /// broadcast must reach every front that might own the addressed sockets, so "pick one
    /// instance" is the wrong shape for it.
    ///
    /// **Health does NOT gate a target here, unlike `call` — it sets that target's
    /// DEADLINE.** `call` must choose ONE instance and would otherwise route part of the
    /// traffic to a corpse; a fan-out chooses none, so skipping an instance can only
    /// SUBTRACT a delivery. A probe verdict is a 1s dial away from flapping (see
    /// [`crate::probe_peer`]), and a front answering `push.deliver` perfectly well while
    /// handshaking slower than that must still be attempted — an unattempted send is more
    /// fail-closed than the request path, which is the wrong direction for a best-effort
    /// channel.
    ///
    /// Attempting unconditionally is not free either, and the cost lands on the WRONG
    /// instances: this future completes on the slowest target, the sender awaits its
    /// batches sequentially, and a crashed-but-still-listed peer answers a UDP dial with
    /// nothing at all — so one corpse on the full bound would tax every batch to every
    /// LIVE front, until the sender's queue overflows and starts dropping messages
    /// addressed to fronts that are up. So the probe verdict picks the bound instead of
    /// the target: [`FANOUT_CALL_TIMEOUT`] for a never-probed or healthy instance,
    /// [`FANOUT_UNHEALTHY_TIMEOUT`] for one whose probe has completed and failed (or gone
    /// stale). A condemned instance still gets its attempt, and a condemned CORPSE costs
    /// the batch a fraction of what a gate would have cost the healthy fronts.
    ///
    /// Best-effort by construction: it NEVER returns `Err`. An instance that is dead,
    /// rejects the call, or does not answer within its bound is one undelivered message
    /// logged at `debug!` and excluded from the count — a server→client message has no
    /// durable copy to redeliver and no checkpoint to pause, so a dead front must never
    /// turn into a caller-visible error.
    ///
    /// Every call goes out with [`RetryMode::Never`], which here suppresses
    /// [`crate::Reconnecting`]'s own redial-and-replay to the SAME instance: a replayed
    /// best-effort frame is worse than a dropped one, because the client would see it
    /// twice with no id to dedup on. (The pool's cross-instance failover is not in play —
    /// it lives in [`Caller::call`], which this path never enters.)
    pub(crate) async fn deliver_all(&self, method: &str, payload: &[u8]) -> usize {
        self.refresh().await;
        let now = coarse_now_secs();
        // Clone the callers out and drop the std guard before awaiting — the same
        // clone-then-await shape `call` uses (a std guard must never cross an `.await`).
        // The health read happens HERE, under the same lock, so the bound belongs to the
        // instance it was read from even if a reconcile lands mid-fan-out.
        let targets: Vec<(Arc<dyn Caller>, String, Duration)> = {
            let g = self.instances.lock().unwrap_or_else(|e| e.into_inner());
            g.iter()
                .map(|i| {
                    let budget = if i.health.is_selectable(now) {
                        FANOUT_CALL_TIMEOUT
                    } else {
                        FANOUT_UNHEALTHY_TIMEOUT
                    };
                    (i.caller.clone(), i.addr.clone(), budget)
                })
                .collect()
        };
        if targets.is_empty() {
            return 0;
        }
        let calls = targets.into_iter().map(|(caller, addr, budget)| {
            let method = method.to_string();
            async move {
                let call = caller.call(&method, None, payload, RetryMode::Never);
                match tokio::time::timeout(budget, call).await {
                    Ok(Ok(_)) => true,
                    Ok(Err(e)) => {
                        tracing::debug!(
                            instance = %addr,
                            method = %method,
                            error = %e,
                            "remote fan-out: instance did not accept the message"
                        );
                        false
                    }
                    Err(_) => {
                        tracing::debug!(
                            instance = %addr,
                            method = %method,
                            timeout = ?budget,
                            "remote fan-out: instance timed out"
                        );
                        false
                    }
                }
            }
        });
        futures::future::join_all(calls)
            .await
            .into_iter()
            .filter(|accepted| *accepted)
            .count()
    }
}

/// What [`Pool::fanout_state`] answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FanoutState {
    /// No resolve has APPLIED yet, so the empty instance set means "not looked up",
    /// not "nothing there". A sender must WAIT here: dropping now discards every
    /// message produced between `start` spawning the refresh loop and its first
    /// resolve landing.
    Unresolved,
    /// A resolve applied and returned no addresses. This is the ONLY state a
    /// best-effort sender may short-circuit on: there is demonstrably nowhere to
    /// deliver. An instance that merely looks unhealthy is NOT this — it is still
    /// attempted (see [`Pool::deliver_all`]).
    Empty,
    /// `n` instances are resolved.
    Ready(usize),
}

#[async_trait]
impl Caller for Pool {
    /// Refresh (throttled) ⇒ select a healthy instance round-robin ⇒ delegate to that
    /// instance's own self-healing [`crate::Reconnecting::call`] ⇒ on a non-peer-answered failure of
    /// a `#[retry_safe]` read, fail over ONCE to a DIFFERENT instance.
    ///
    /// **Two orthogonal inputs — `retry_mode` is the WHETHER authority; the cursor is WHERE:**
    /// * `retry_mode` decides WHETHER a failure may be retried at all. It stays the sole
    ///   WHETHER authority — `opsapi::RetryMode`, never a new pool knob. `RetryMode::Never`
    ///   (a mutation) is NEVER retried onto another instance: a mid-call instance death may
    ///   have executed the mutation, so re-sending it to a peer risks a double-execute. The
    ///   error is returned verbatim (the side effect ran AT MOST once). This gate is checked
    ///   FIRST, so a mutation can never reach the failover regardless of the failure class.
    /// * the round-robin `cursor` decides WHERE a PERMITTED (`OnceAfterReconnect`) retry
    ///   lands. It is the legitimate SECOND input the cross-instance retry needs — it must
    ///   advance OFF the dead instance (`select_excluding`) or the replay hits the same
    ///   corpse. It is NOT a smuggled "retry" knob; it only chooses the target of a retry
    ///   `retry_mode` already permitted.
    ///
    /// The cross-instance retry fires ONLY when ALL of:
    /// 1. `retry_mode == RetryMode::OnceAfterReconnect` (a read / `#[retry_safe]` op); AND
    /// 2. the failure is a NON-PEER-ANSWERED error — `!status.is_definitive_answer()`, i.e.
    ///    any status OTHER than `NotFound` or `Invalid`. A definitive answer (`NotFound` =
    ///    `UnknownMethod`, `Invalid` = `InvalidRequest` — the peer demonstrably received and
    ///    answered) means the op RAN on a reachable instance and its verdict is deterministic
    ///    in the request bytes; re-running it elsewhere would double-execute (or, for
    ///    `Invalid`, re-earn the identical rejection), so it is returned verbatim.
    ///    (A domain error rides INSIDE the response envelope as `Ok(bytes)` at this boundary —
    ///    it never reaches this gate; the only `Err` statuses here are `NotFound` from
    ///    `UnknownMethod`, `Invalid` from `InvalidRequest`, and `Unavailable` from every other
    ///    edge fault — see `From<edge::Error> for opsapi::Error`.) AND
    /// 3. a DIFFERENT selectable instance exists (`select_excluding` off the dead addr).
    ///
    /// **This gate is BROADER than [`crate::Reconnecting`]'s `ConnectionFatal` reset class — NOT the
    /// same authority.** `Reconnecting` resets only on `FailureProvenance::ConnectionFatal`,
    /// computed from the concrete `edge::Error::Connection` while the provenance is still
    /// visible. That provenance is ERASED by `From<edge::Error>`: `edge::Error::Remote` (the
    /// peer ANSWERED `ok:false` — a reached handler/dispatch error on an ALIVE instance) and
    /// every StreamLocal fault (Io/Codec/Stream) BOTH collapse to `Unavailable`, exactly like
    /// a true connection death. At the Pool boundary the type system cannot tell a
    /// peer-answered `Unavailable` from a connection-death `Unavailable`, so this gate fails
    /// over on the broader `!= NotFound` set — including cases where `Reconnecting` would NOT
    /// have reset. That is SAFE, not a bug: the `retry_mode` check runs FIRST, so ONLY
    /// idempotent `#[retry_safe]`/`OnceAfterReconnect` ops ever reach here; a wasted failover
    /// on a deterministic peer-answered `Unavailable` is one extra call (a minor
    /// inefficiency), never a correctness issue. Tightening to `Reconnecting`'s provenance
    /// would require surfacing provenance across the `opsapi::Error` boundary — a larger
    /// change with no correctness payoff, deliberately not done.
    ///
    /// **Version-skew nit:** a `#[retry_safe]` read to an OLD instance that lacks the method
    /// returns `UnknownMethod → NotFound` (definitive) → NO failover, even if a
    /// rolling-deployed instance J DOES serve it. The same holds for an OLD instance that
    /// cannot decode a NEW request shape (`InvalidRequest → Invalid`). Consistent with edge's
    /// documented "unknown-method is not retryable" stance, and the deliberate trade: masking
    /// a skew by shopping the request around the pool is worse than surfacing it, and the
    /// alternative costs up to 4 wire executions per attacker-supplied bad body.
    /// Mutation-safety is unaffected either way.
    ///
    /// The retry is BOUNDED to exactly one cross-instance attempt — J's result (success or
    /// error) is returned as-is; there is no third instance, no loop. [`crate::Reconnecting`]'s own
    /// single-conn `RetryMode` semantics are UNCHANGED — this only adds the pool's outer,
    /// cross-instance failover on top of it.
    ///
    /// **Composed worst case — a tested promise, not an intention.** Each instance's caller
    /// is itself a [`crate::Reconnecting`] that may redial and replay ONCE on a proven
    /// `ConnectionFatal`, so the two layers compose multiplicatively:
    /// * `RetryMode::OnceAfterReconnect` (an idempotent `#[retry_safe]` read): **<= 4 wire
    ///   executions** — instance I's initial call + I's replay, then instance J's initial
    ///   call + J's replay. This is SAFE by composition, because the `retry_mode` gate above
    ///   runs FIRST: only idempotent ops reach here, and N executions of an idempotent read
    ///   are equivalent to one. J deliberately KEEPS its own reconnect self-heal — capping
    ///   the failover call to `Never` would disable a real recovery path.
    /// * `RetryMode::Never` (a mutation): **<= 1 wire execution** — the gate returns before
    ///   any failover and [`crate::Reconnecting`] does not replay, so the side effect ran at most
    ///   once.
    ///
    /// Both bounds are pinned by exact per-instance sequence assertions in `tests.rs`
    /// (`composed_retry_safe_op_runs_a_initial_plus_replay_then_b_initial_plus_replay`,
    /// `composed_mutation_executes_exactly_once_and_never_reaches_failover`).
    async fn call(
        &self,
        method: &str,
        identity: Option<&str>,
        payload: &[u8],
        retry_mode: RetryMode,
    ) -> Result<Vec<u8>, Error> {
        self.refresh().await;
        let now = coarse_now_secs();
        // Clone the selected instance's caller + addr OUT and drop the set lock before
        // delegating (a std guard must never cross an `.await`). The addr is the exclusion
        // target for a permitted cross-instance retry (matched by addr, not slot, so a
        // concurrent reconcile cannot make the exclusion target the wrong instance).
        // finding-5: a concurrent refresh may reconcile this instance away and close it
        // between this clone and the delegated call, yielding a fail-closed
        // `ConnectionFatal`/503 in that tiny window — self-limited (the next request
        // re-selects a live instance), no state corruption.
        let first = {
            let g = self.instances.lock().unwrap_or_else(|e| e.into_inner());
            self.select(&g, now).map(|i| (g[i].caller.clone(), g[i].addr.clone()))
        };
        let Some((first_caller, first_addr)) = first else {
            return Err(Error::unavailable(
                "remote pool: no reachable instance (all resolved instances down, or none resolved yet)",
            ));
        };
        let first_err = match first_caller.call(method, identity, payload, retry_mode).await {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };

        // C3 cross-instance failover gate. WHETHER (retry_mode), checked FIRST — a mutation
        // (`Never`) is returned verbatim, never re-sent (double-execute hazard), so no
        // failure class can carry it past here. Then fail over on any NON-peer-answered error
        // (`!is_definitive_answer`, i.e. any status other than `NotFound`/`Invalid`); a peer
        // that answered (`UnknownMethod → NotFound`, `InvalidRequest → Invalid`) ran the op
        // and its verdict is deterministic in the bytes, so return it verbatim rather than
        // re-run it. NOTE: the remaining failover set is still BROADER than `Reconnecting`'s
        // `ConnectionFatal` reset class — `Remote`/StreamLocal faults also map to
        // `Unavailable` and are indistinguishable at this boundary — but it is SAFE because
        // the `retry_mode` check above already excluded mutations; the extra failover on a
        // peer-answered `Unavailable` is a minor inefficiency, not a correctness issue.
        if retry_mode != RetryMode::OnceAfterReconnect || first_err.status.is_definitive_answer()
        {
            return Err(first_err);
        }

        // WHERE (cursor): advance OFF the dead instance to a DIFFERENT one. If none exists,
        // return the first instance's error verbatim — the failover had nowhere to land.
        let second_caller = {
            let g = self.instances.lock().unwrap_or_else(|e| e.into_inner());
            self.select_excluding(&g, now, Some(&first_addr))
                .map(|i| g[i].caller.clone())
        };
        let Some(second_caller) = second_caller else {
            return Err(first_err);
        };
        // Bounded to ONE cross-instance attempt: J's result (success or error) is final.
        second_caller.call(method, identity, payload, retry_mode).await
    }
}

#[cfg(test)]
impl Pool {
    /// Directly reconcile the set (bypassing the throttle/resolver) so a unit test can
    /// prove the add/keep/drop structure without driving `call`.
    pub(crate) fn reconcile_for_test(&self, addrs: Vec<String>) -> Vec<Instance> {
        let mut g = self.instances.lock().unwrap_or_else(|e| e.into_inner());
        self.reconcile(&mut g, addrs)
    }
}
