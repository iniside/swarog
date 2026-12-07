//! Shared fakes, scripted transports and fixtures for the remote tests.

use super::super::*;

pub(super) use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy)]
pub(super) struct FakeFailure {
    pub(super) status: opsapi::Status,
    pub(super) provenance: FailureProvenance,
}

/// A fake connection: `ok` decides whether its call succeeds; a failing call carries
/// independently selected mapped status and provenance. Shared counters record calls
/// and closes so tests can prove retry/reset policy without inferring from status.
pub(super) struct FakeConn {
    ok: bool,
    failure: FakeFailure,
    closes: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl Conn for FakeConn {
    async fn call(
        &self,
        _method: &str,
        _identity: Option<&str>,
        _payload: &[u8],
    ) -> Result<Vec<u8>, CallFailure> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.ok {
            Ok(b"ok".to_vec())
        } else {
            Err(CallFailure {
                mapped: Error::new(self.failure.status, "fake: call failed"),
                provenance: self.failure.provenance,
            })
        }
    }
    fn close(&self) {
        self.closes.fetch_add(1, Ordering::SeqCst);
    }
}

/// A fake dialer: the Nth dial (0-based) yields a conn whose `call` succeeds iff
/// `N + 1 >= heal_after`; a failing conn returns `failure`. `dials` counts how many
/// times it was asked to dial.
pub(super) struct FakeDialer {
    dials: Arc<AtomicUsize>,
    closes: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
    heal_after: usize,
    failure: FakeFailure,
}

#[async_trait]
impl Dialer for FakeDialer {
    async fn dial(&self) -> Result<Arc<dyn Conn>, Error> {
        let n = self.dials.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(FakeConn {
            ok: n + 1 >= self.heal_after,
            failure: self.failure,
            closes: self.closes.clone(),
            calls: self.calls.clone(),
        }))
    }
}

pub(super) fn reconnecting(
    heal_after: usize,
) -> (Reconnecting<FakeDialer>, Arc<AtomicUsize>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    reconnecting_failing_with(
        heal_after,
        FakeFailure {
            status: opsapi::Status::Unavailable,
            provenance: FailureProvenance::ConnectionFatal,
        },
    )
}

/// Like [`reconnecting`], but failing conns return an explicit mapped status and
/// provenance.
pub(super) fn reconnecting_failing_with(
    heal_after: usize,
    failure: FakeFailure,
) -> (Reconnecting<FakeDialer>, Arc<AtomicUsize>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let dials = Arc::new(AtomicUsize::new(0));
    let closes = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let r = Reconnecting::new(FakeDialer {
        dials: dials.clone(),
        closes: closes.clone(),
        calls: calls.clone(),
        heal_after,
        failure,
    });
    (r, dials, closes, calls)
}

/// A fake dialer whose dial #0 connection fails one way and every later connection
/// fails another, so replay behavior can be tested independently of mapped status.
pub(super) struct TwoFailureDialer {
    pub(super) dials: Arc<AtomicUsize>,
    pub(super) closes: Arc<AtomicUsize>,
    pub(super) calls: Arc<AtomicUsize>,
    pub(super) first: FakeFailure,
    pub(super) second: FakeFailure,
}

#[async_trait]
impl Dialer for TwoFailureDialer {
    async fn dial(&self) -> Result<Arc<dyn Conn>, Error> {
        let n = self.dials.fetch_add(1, Ordering::SeqCst);
        let failure = if n == 0 { self.first } else { self.second };
        Ok(Arc::new(FakeConn {
            ok: false,
            failure,
            closes: self.closes.clone(),
            calls: self.calls.clone(),
        }))
    }
}

/// One coordinated fake connection represents concurrent QUIC streams without
/// duplicating a transport fixture: one call parks while another fails stream-locally.
/// The parked call and a follow-up call must both retain the same cached connection.
pub(super) struct CoordinatedConn {
    pub(super) closes: Arc<AtomicUsize>,
    pub(super) calls: Arc<AtomicUsize>,
    pub(super) parked: Arc<tokio::sync::Semaphore>,
    pub(super) release: Arc<tokio::sync::Semaphore>,
}

#[async_trait]
impl Conn for CoordinatedConn {
    async fn call(
        &self,
        method: &str,
        _identity: Option<&str>,
        _payload: &[u8],
    ) -> Result<Vec<u8>, CallFailure> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match method {
            "park" => {
                self.parked.add_permits(1);
                self.release
                    .acquire()
                    .await
                    .expect("test release semaphore stays open")
                    .forget();
                Ok(b"parked-ok".to_vec())
            }
            "stream-local" => Err(CallFailure {
                mapped: Error::unavailable("fake stream cancelled"),
                provenance: FailureProvenance::StreamLocal,
            }),
            _ => Ok(b"ok".to_vec()),
        }
    }

    fn close(&self) {
        self.closes.fetch_add(1, Ordering::SeqCst);
    }
}

pub(super) struct CoordinatedDialer {
    pub(super) dials: Arc<AtomicUsize>,
    pub(super) conn: Arc<CoordinatedConn>,
}

#[async_trait]
impl Dialer for CoordinatedDialer {
    async fn dial(&self) -> Result<Arc<dyn Conn>, Error> {
        self.dials.fetch_add(1, Ordering::SeqCst);
        Ok(self.conn.clone())
    }
}

/// A test dialer mirroring `EdgeDialer`'s contract over the fake `Conn` seam: each dial
/// consults the resolver and records the address it dialed, so the reset→redial path can
/// be proven without QUIC.
pub(super) struct ResolvingFakeDialer {
    pub(super) resolve: PeerResolver,
    pub(super) dialed: Arc<StdMutex<Vec<String>>>,
    pub(super) dials: Arc<AtomicUsize>,
    pub(super) closes: Arc<AtomicUsize>,
    pub(super) calls: Arc<AtomicUsize>,
    pub(super) heal_after: usize,
}

#[async_trait]
impl Dialer for ResolvingFakeDialer {
    async fn dial(&self) -> Result<Arc<dyn Conn>, Error> {
        let addr = (self.resolve)().await.map_err(Error::unavailable)?;
        self.dialed.lock().unwrap().push(addr);
        let n = self.dials.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(FakeConn {
            ok: n + 1 >= self.heal_after,
            failure: FakeFailure {
                status: opsapi::Status::Unavailable,
                provenance: FailureProvenance::ConnectionFatal,
            },
            closes: self.closes.clone(),
            calls: self.calls.clone(),
        }))
    }
}

/// A fake capability — the stand-in for a domain trait like `charactersapi::Ownership`.
pub(super) trait FakeCap: Send + Sync {}

pub(super) struct FakeImpl;

impl FakeCap for FakeImpl {}

/// The readiness checks a stub's `init` contributed under `stub:<provider>`.
pub(super) fn stub_ready_checks(ctx: &Context, provider: &str) -> usize {
    let name = format!("stub:{provider}");
    ctx.contributions::<httpmw::ReadyCheck>(httpmw::READINESS_SLOT)
        .into_iter()
        .filter(|c| c.name() == name)
        .count()
}

/// Records per-addr call counts AND per-addr build counts across a pool's lifetime, so a
/// test can assert BOTH that traffic spread across instances and that a kept instance was
/// not rebuilt on refresh.
#[derive(Clone, Default)]
pub(super) struct Recorder {
    calls: Arc<StdMutex<std::collections::HashMap<String, Arc<AtomicUsize>>>>,
    builds: Arc<StdMutex<std::collections::HashMap<String, Arc<AtomicUsize>>>>,
}

impl Recorder {
    pub(super) fn call_counter(&self, addr: &str) -> Arc<AtomicUsize> {
        self.calls
            .lock()
            .unwrap()
            .entry(addr.to_string())
            .or_insert_with(|| Arc::new(AtomicUsize::new(0)))
            .clone()
    }
    pub(super) fn hits(&self, addr: &str) -> usize {
        self.call_counter(addr).load(Ordering::SeqCst)
    }
    pub(super) fn note_build(&self, addr: &str) {
        self.builds
            .lock()
            .unwrap()
            .entry(addr.to_string())
            .or_insert_with(|| Arc::new(AtomicUsize::new(0)))
            .fetch_add(1, Ordering::SeqCst);
    }
    pub(super) fn builds(&self, addr: &str) -> usize {
        self.builds
            .lock()
            .unwrap()
            .get(addr)
            .map(|c| c.load(Ordering::SeqCst))
            .unwrap_or(0)
    }
}

/// A fake per-instance caller: records that THIS instance's address received the call
/// and echoes the address back as the response body, so a test can see which instance
/// served each request.
pub(super) struct RecordingCaller {
    pub(super) addr: String,
    pub(super) calls: Arc<AtomicUsize>,
}

#[async_trait]
impl Caller for RecordingCaller {
    async fn call(
        &self,
        _method: &str,
        _identity: Option<&str>,
        _payload: &[u8],
        _retry_mode: RetryMode,
    ) -> Result<Vec<u8>, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.addr.clone().into_bytes())
    }
}

/// A fake pool instance factory (no QUIC, no probe task). Every instance is HEALTHY
/// (a completed `Ok` probe, fresh) unless its addr is in `dead`, in which case its
/// cached verdict is a fresh `Err` so both selection AND readyz treat it as down.
pub(super) fn fake_factory(recorder: Recorder, dead: std::collections::HashSet<String>) -> InstanceFactory {
    Arc::new(move |addr: &str| {
        let addr = addr.to_string();
        recorder.note_build(&addr);
        let calls = recorder.call_counter(&addr);
        let caller: Arc<dyn Caller> = Arc::new(RecordingCaller {
            addr: addr.clone(),
            calls,
        });
        let health = Arc::new(InstanceHealth::seed());
        // Stamp a COMPLETED probe verdict so `healthy()`/`is_selectable()` see a definite
        // answer, not the fail-closed pending seed.
        if dead.contains(&addr) {
            *health.verdict.lock().unwrap() = Err("preset dead".to_string());
        } else {
            *health.verdict.lock().unwrap() = Ok(());
        }
        health
            .last_probe_at
            .store(coarse_now_secs().max(1), Ordering::SeqCst);
        let close: InstanceCloser = Arc::new(|| Box::pin(async {}));
        Instance {
            addr,
            caller,
            health,
            probe: None,
            close,
        }
    })
}

pub(super) fn list_of(addrs: &[&str]) -> PeerListResolver {
    let addrs: Vec<String> = addrs.iter().map(|s| s.to_string()).collect();
    Arc::new(move || {
        let addrs = addrs.clone();
        Box::pin(async move { Ok(addrs) })
    })
}

/// Per-instance outcome for the C3 fake transport. `ConnDeath` is the proven
/// connection-death class (maps to `Unavailable`, `!is_definitive_answer`); `AppAnswer` is
/// a definitive peer answer (`NotFound`, `is_definitive_answer` — the op RAN); `Succeed`
/// echoes the addr.
#[derive(Clone)]
pub(super) enum C3Behavior {
    ConnDeath,
    AppAnswer,
    Succeed,
}

/// A fake per-instance caller that COUNTS its invocations (so a double-send is observable)
/// and returns its preset outcome. `RetryMode` is intentionally ignored here — the C3
/// decision lives in `Pool::call`, one level ABOVE this per-instance caller (which is a
/// `Reconnecting` in production; its own single-conn `RetryMode` handling is unchanged).
pub(super) struct FailoverCaller {
    addr: String,
    calls: Arc<AtomicUsize>,
    behavior: C3Behavior,
}

#[async_trait]
impl Caller for FailoverCaller {
    async fn call(
        &self,
        _method: &str,
        _identity: Option<&str>,
        _payload: &[u8],
        _retry_mode: RetryMode,
    ) -> Result<Vec<u8>, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.behavior {
            C3Behavior::ConnDeath => Err(Error::unavailable(format!("{}: connection dead", self.addr))),
            C3Behavior::AppAnswer => Err(Error::not_found(format!("{}: no such method", self.addr))),
            C3Behavior::Succeed => Ok(self.addr.clone().into_bytes()),
        }
    }
}

/// A C3 fake factory: every instance is HEALTHY/selectable (the failure is discovered at
/// CALL time, exactly like a mid-request instance death — the probe verdict has NOT
/// flipped), so selection reaches the failing instance and the retry decision is driven by
/// `call`'s gate, not by `is_selectable`. Each instance's outcome comes from `behaviors`
/// (default `Succeed`); the shared `recorder` counts per-addr invocations.
pub(super) fn failover_factory(
    recorder: Recorder,
    behaviors: std::collections::HashMap<String, C3Behavior>,
) -> InstanceFactory {
    Arc::new(move |addr: &str| {
        let addr = addr.to_string();
        recorder.note_build(&addr);
        let calls = recorder.call_counter(&addr);
        let behavior = behaviors.get(&addr).cloned().unwrap_or(C3Behavior::Succeed);
        let caller: Arc<dyn Caller> = Arc::new(FailoverCaller {
            addr: addr.clone(),
            calls,
            behavior,
        });
        let health = Arc::new(InstanceHealth::seed());
        *health.verdict.lock().unwrap() = Ok(());
        health
            .last_probe_at
            .store(coarse_now_secs().max(1), Ordering::SeqCst);
        let close: InstanceCloser = Arc::new(|| Box::pin(async {}));
        Instance {
            addr,
            caller,
            health,
            probe: None,
            close,
        }
    })
}

pub(super) fn behaviors(pairs: &[(&str, C3Behavior)]) -> std::collections::HashMap<String, C3Behavior> {
    pairs.iter().map(|(a, b)| (a.to_string(), b.clone())).collect()
}

/// One scripted wire execution: a proven connection-fatal failure (the class
/// `Reconnecting` resets+replays on and the pool fails over on), or a success echoing the
/// instance addr.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum WireOutcome {
    Fatal,
    Ok,
    /// A peer ANSWER of the ill-typed-request-body class: the peer received the whole
    /// envelope, ran its dispatch and replied `ok:false` with
    /// `ResponseCode::InvalidRequest`. Built by handing the REAL `edge::Error` to the
    /// REAL `map_edge_call_failure`, so the fixture cannot drift from the production
    /// classification (provenance `PeerAnswer`, status `Invalid`).
    InvalidRequest,
}

/// The shared, ORDERED execution ledger. Every wire execution appends `"<addr>#<n>"`
/// (`n` = that instance's own 1-based execution count), so a test asserts the exact
/// interleaving WITH per-instance attribution — never a global count that could not tell
/// "A twice then B twice" from "A four times".
#[derive(Clone, Default)]
pub(super) struct WireLog {
    entries: Arc<StdMutex<Vec<String>>>,
}

impl WireLog {
    pub(super) fn record(&self, addr: &str, n: usize) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(format!("{addr}#{n}"));
    }
    pub(super) fn seq(&self) -> Vec<String> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// One instance's scripted transport, SHARED by every connection its dialer hands out —
/// so a `Reconnecting` replay on a FRESH connection still advances the SAME instance's
/// script. Running past the script is a PANIC, not a silent success: an extra retry layer
/// (or a widened budget) fails loudly at the exact instance that over-executed.
pub(super) struct InstanceScript {
    addr: String,
    log: WireLog,
    budget: usize,
    remaining: StdMutex<std::collections::VecDeque<WireOutcome>>,
    execs: AtomicUsize,
    dials: AtomicUsize,
    closes: AtomicUsize,
}

impl InstanceScript {
    pub(super) fn new(addr: &str, log: WireLog, plan: Vec<WireOutcome>) -> InstanceScript {
        InstanceScript {
            addr: addr.to_string(),
            log,
            budget: plan.len(),
            remaining: StdMutex::new(plan.into_iter().collect()),
            execs: AtomicUsize::new(0),
            dials: AtomicUsize::new(0),
            closes: AtomicUsize::new(0),
        }
    }

    /// Consumes the next scripted outcome, recording the execution first (so an
    /// over-execution is visible in the ledger of the panic message too).
    pub(super) fn next_outcome(&self) -> Result<Vec<u8>, CallFailure> {
        let n = self.execs.fetch_add(1, Ordering::SeqCst) + 1;
        self.log.record(&self.addr, n);
        let next = self
            .remaining
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front();
        match next {
            Some(WireOutcome::Ok) => Ok(self.addr.clone().into_bytes()),
            // The connection-death class: `ConnectionFatal` provenance (what `Reconnecting`
            // resets + replays on) mapping to `Unavailable` (what the pool fails over on).
            Some(WireOutcome::Fatal) => Err(CallFailure {
                mapped: Error::unavailable(format!("{}: connection dead", self.addr)),
                provenance: FailureProvenance::ConnectionFatal,
            }),
            // The peer-answer class: through the production mapping, so `provenance`
            // and `status` are whatever `core/remote` really derives from the edge error.
            Some(WireOutcome::InvalidRequest) => {
                Err(super::map_edge_call_failure(edge::Error::InvalidRequest(format!(
                    "{}: edge: invalid request body: invalid type: integer `123`",
                    self.addr
                ))))
            }
            None => panic!(
                "composed retry budget grew: instance {} executed wire call #{n}, its script \
                 allowed only {} (ledger: {:?})",
                self.addr,
                self.budget,
                self.log.seq()
            ),
        }
    }

    pub(super) fn execs(&self) -> usize {
        self.execs.load(Ordering::SeqCst)
    }
    pub(super) fn dials(&self) -> usize {
        self.dials.load(Ordering::SeqCst)
    }
    pub(super) fn closes(&self) -> usize {
        self.closes.load(Ordering::SeqCst)
    }
}

/// One connection handed out by [`ScriptedDialer`] — every connection of an instance
/// shares that instance's script, so redials do not rewind it.
pub(super) struct ScriptedConn {
    script: Arc<InstanceScript>,
}

#[async_trait]
impl Conn for ScriptedConn {
    async fn call(
        &self,
        _method: &str,
        _identity: Option<&str>,
        _payload: &[u8],
    ) -> Result<Vec<u8>, CallFailure> {
        self.script.next_outcome()
    }
    fn close(&self) {
        self.script.closes.fetch_add(1, Ordering::SeqCst);
    }
}

/// The instance's dialer: always dials successfully (a dial failure is a different
/// branch, already covered), counting dials so a REDIAL is observed directly rather than
/// inferred from a call count.
pub(super) struct ScriptedDialer {
    script: Arc<InstanceScript>,
}

#[async_trait]
impl Dialer for ScriptedDialer {
    async fn dial(&self) -> Result<Arc<dyn Conn>, Error> {
        self.script.dials.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(ScriptedConn {
            script: self.script.clone(),
        }))
    }
}

/// Holds the per-addr scripts and hands the pool an [`InstanceFactory`] that builds a REAL
/// `Reconnecting` per instance (the production composition — `edge_instance_factory` with
/// the QUIC dialer swapped for the scripted one, and `probe: None` so no timer exists).
/// Keeps each built script so a test can read that instance's exec/dial/close counters.
#[derive(Clone)]
pub(super) struct ScriptBook {
    log: WireLog,
    plans: Arc<StdMutex<std::collections::HashMap<String, Vec<WireOutcome>>>>,
    built: Arc<StdMutex<std::collections::HashMap<String, Arc<InstanceScript>>>>,
}

impl ScriptBook {
    pub(super) fn new(plans: &[(&str, &[WireOutcome])]) -> ScriptBook {
        ScriptBook {
            log: WireLog::default(),
            plans: Arc::new(StdMutex::new(
                plans
                    .iter()
                    .map(|(a, p)| (a.to_string(), p.to_vec()))
                    .collect(),
            )),
            built: Arc::new(StdMutex::new(std::collections::HashMap::new())),
        }
    }

    pub(super) fn seq(&self) -> Vec<String> {
        self.log.seq()
    }

    /// The built script for `addr` — an instance never built by the pool is itself a test
    /// failure (the pool must hold both instances for the failover question to be real).
    pub(super) fn instance(&self, addr: &str) -> Arc<InstanceScript> {
        self.built
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(addr)
            .cloned()
            .unwrap_or_else(|| panic!("the pool never built instance {addr}"))
    }

    pub(super) fn factory(&self) -> InstanceFactory {
        let book = self.clone();
        Arc::new(move |addr: &str| {
            let plan = book
                .plans
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(addr)
                .cloned()
                .unwrap_or_default();
            let script = Arc::new(InstanceScript::new(addr, book.log.clone(), plan));
            book.built
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(addr.to_string(), script.clone());
            // The REAL production caller: a `Reconnecting` owning its own connection cache
            // and its own single redial+replay policy.
            let recon = Arc::new(Reconnecting::new(ScriptedDialer {
                script: script.clone(),
            }));
            let caller: Arc<dyn Caller> = recon.clone();
            let health = Arc::new(InstanceHealth::seed());
            // Healthy + freshly stamped: the failure is discovered at CALL time (a
            // mid-request death), so selection reaches the instance and the retry decision
            // is `call`'s gate, not `is_selectable`.
            *health.verdict.lock().unwrap_or_else(|e| e.into_inner()) = Ok(());
            health
                .last_probe_at
                .store(coarse_now_secs().max(1), Ordering::SeqCst);
            let close: InstanceCloser = Arc::new(move || {
                let recon = recon.clone();
                Box::pin(async move { recon.close().await })
            });
            Instance {
                addr: addr.to_string(),
                caller,
                health,
                probe: None,
                close,
            }
        })
    }
}

/// A fake `Caller` that records the method/identity/payload/retry it was called with
/// and answers with a fixed body — enough to prove `remote::describe` calls the
/// reserved op correctly and deserializes the manifest.
pub(super) struct DescribeCaller {
    pub(super) body: Vec<u8>,
    pub(super) seen: std::sync::Mutex<Option<(String, bool, usize, RetryMode)>>,
}

#[async_trait]
impl Caller for DescribeCaller {
    async fn call(
        &self,
        method: &str,
        identity: Option<&str>,
        payload: &[u8],
        retry_mode: RetryMode,
    ) -> Result<Vec<u8>, Error> {
        *self.seen.lock().unwrap() =
            Some((method.to_string(), identity.is_some(), payload.len(), retry_mode));
        Ok(self.body.clone())
    }
}

pub(super) fn sample_manifest() -> opsapi::DescribeManifest {
    opsapi::DescribeManifest {
        ops: vec![opsapi::OpManifest {
            method: "match.report".into(),
            verb: "POST".into(),
            path: "/match/report".into(),
            auth: opsapi::AuthReq::None,
            success: 202,
            retry_mode: opsapi::RetryMode::OnceAfterReconnect,
            args: vec![opsapi::ArgMapping {
                param: "report_id".into(),
                wire_key: "ReportId".into(),
                source: opsapi::ArgSource::Body,
            }],
        }],
    }
}

/// The three health shapes `deliver_all` must tell apart: a completed-OK probe, a
/// completed-FAILED one (the condemned instance), and one that has never completed
/// (the optimistic cold start).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FakeHealth {
    Healthy,
    Condemned,
    NeverProbed,
}

/// A fake per-instance caller that takes `delay` on the TOKIO clock before accepting.
/// The delay is the whole instrument: with the clock paused, a delay between the two
/// fan-out bounds makes "which bound did this instance get" a boolean the test reads
/// off the returned count.
pub(super) struct SlowCaller {
    addr: String,
    calls: Arc<AtomicUsize>,
    delay: Duration,
    reachable: bool,
}

#[async_trait]
impl Caller for SlowCaller {
    async fn call(
        &self,
        _method: &str,
        _identity: Option<&str>,
        _payload: &[u8],
        _retry_mode: RetryMode,
    ) -> Result<Vec<u8>, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        if self.reachable {
            Ok(self.addr.clone().into_bytes())
        } else {
            Err(Error::new(opsapi::Status::Unavailable, "fake: front is gone"))
        }
    }
}

/// Instances whose caller takes `delay` and whose probe state comes from `health`
/// (absent = healthy). No QUIC, no probe task.
pub(super) fn fanout_factory(
    recorder: Recorder,
    delay: Duration,
    reachable: bool,
    health: std::collections::HashMap<String, FakeHealth>,
) -> InstanceFactory {
    Arc::new(move |addr: &str| {
        let addr = addr.to_string();
        recorder.note_build(&addr);
        let calls = recorder.call_counter(&addr);
        let caller: Arc<dyn Caller> = Arc::new(SlowCaller {
            addr: addr.clone(),
            calls,
            delay,
            reachable,
        });
        let state = health.get(&addr).copied().unwrap_or(FakeHealth::Healthy);
        let h = Arc::new(InstanceHealth::seed());
        match state {
            FakeHealth::Healthy => {
                *h.verdict.lock().unwrap() = Ok(());
                h.last_probe_at.store(coarse_now_secs().max(1), Ordering::SeqCst);
            }
            FakeHealth::Condemned => {
                *h.verdict.lock().unwrap() = Err("preset dead".to_string());
                h.last_probe_at.store(coarse_now_secs().max(1), Ordering::SeqCst);
            }
            // The seed IS never-probed: a pending verdict and a `0` stamp.
            FakeHealth::NeverProbed => {}
        }
        let close: InstanceCloser = Arc::new(|| Box::pin(async {}));
        Instance {
            addr,
            caller,
            health: h,
            probe: None,
            close,
        }
    })
}

pub(super) fn health_map(pairs: &[(&str, FakeHealth)]) -> std::collections::HashMap<String, FakeHealth> {
    pairs.iter().map(|(a, h)| ((*a).to_string(), *h)).collect()
}
