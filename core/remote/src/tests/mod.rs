mod boot;
mod probe;
mod redial;
mod stub;
mod support;

use self::support::*;
use super::*;

// ---- C1: the client-side round-robin connection pool ---------------------
//
// `Pool` holds ONE per-instance caller per resolved address and spreads calls across
// the healthy ones — the property `exactly_one`/a single conn structurally cannot give.
// These prove it with a FAKE per-instance transport (no QUIC, no probe tasks): a fake
// factory builds a `RecordingCaller` per addr (recording which instance received the
// call) with a preset health verdict, so distribution, skip-dead, empty, and set
// reconciliation are asserted by construction, not inferred.

/// The distribution property `exactly_one`/a single conn cannot provide: with a resolver
/// answering `[A, B]`, repeated calls SPREAD across BOTH instances round-robin (not always
/// the first), and every call is served by exactly one instance.
#[tokio::test]
async fn pool_distributes_round_robin_across_two_instances() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(
        list_of(&["A", "B"]),
        fake_factory(recorder.clone(), Default::default()),
    );

    for _ in 0..6 {
        pool.call("m", None, b"{}", RetryMode::Never).await.unwrap();
    }

    assert!(recorder.hits("A") > 0, "A must receive traffic (A={})", recorder.hits("A"));
    assert!(recorder.hits("B") > 0, "B must receive traffic (B={})", recorder.hits("B"));
    assert_eq!(
        recorder.hits("A") + recorder.hits("B"),
        6,
        "every call is served by exactly one instance"
    );
}

/// A dead instance is SKIPPED by selection: with `[A healthy, B dead]`, every call routes
/// to A (never B), and the pool stays READY because >= 1 instance is up.
#[tokio::test]
async fn pool_skips_dead_instance_and_stays_ready() {
    let recorder = Recorder::default();
    let mut dead = std::collections::HashSet::new();
    dead.insert("B".to_string());
    let pool = Pool::with_factory(list_of(&["A", "B"]), fake_factory(recorder.clone(), dead));

    for _ in 0..6 {
        let out = pool.call("m", None, b"{}", RetryMode::Never).await.unwrap();
        assert_eq!(out, b"A", "traffic must route only to the healthy instance A");
    }

    assert_eq!(recorder.hits("B"), 0, "the dead instance must never be selected");
    assert_eq!(recorder.hits("A"), 6);
    assert!(
        pool.readyz().is_ok(),
        "a pool with >= 1 healthy instance stays Ready (some-down, not all-down)"
    );
}

/// An empty instance list is Unavailable, not a panic — and the pool reports `/readyz`
/// down (all-down / none-resolved).
#[tokio::test]
async fn pool_empty_list_returns_unavailable_not_panic() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(list_of(&[]), fake_factory(recorder, Default::default()));

    let err = pool
        .call("m", None, b"{}", RetryMode::Never)
        .await
        .unwrap_err();
    assert_eq!(err.status, opsapi::Status::Unavailable);
    assert!(pool.readyz().is_err(), "an empty pool is not ready");
}

/// A pool where ALL instances are down reports readyz down (the all-down arm), distinct
/// from the some-down Ready arm above.
#[tokio::test]
async fn pool_all_down_reports_not_ready() {
    let recorder = Recorder::default();
    let mut dead = std::collections::HashSet::new();
    dead.insert("A".to_string());
    dead.insert("B".to_string());
    let pool = Pool::with_factory(list_of(&["A", "B"]), fake_factory(recorder, dead));

    // A refresh populates the (all-dead) set; the call selects None on a POPULATED set
    // (the `select`→None branch, distinct from the n==0 empty-list branch) → Unavailable.
    let err = pool
        .call("m", None, b"{}", RetryMode::Never)
        .await
        .unwrap_err();
    assert_eq!(
        err.status,
        opsapi::Status::Unavailable,
        "a populated but all-down set must select None → Unavailable"
    );
    let msg = pool.readyz().expect_err("all-down pool must be unready");
    assert!(msg.contains("all"), "all-down verdict must name it: {msg}");
}

/// finding-1 (latest-resolve-wins): a SLOW older resolve must NOT clobber a fresher set.
/// The first resolve returns `[A,B]` but is held parked past a second resolve that returns
/// `[A]` and applies; when the slow resolve finally lands, its stale `[A,B]` is DROPPED by
/// the generation guard, so the final set is `[A]`. Without the guard it would be `[A,B]`.
#[tokio::test]
async fn pool_slow_resolve_does_not_clobber_newer_set() {
    let recorder = Recorder::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(tokio::sync::Notify::new()); // first resolve has started
    let release = Arc::new(tokio::sync::Notify::new()); // let the first resolve finish

    let c = calls.clone();
    let e = entered.clone();
    let r = release.clone();
    let list: PeerListResolver = Arc::new(move || {
        let n = c.fetch_add(1, Ordering::SeqCst);
        let e = e.clone();
        let r = r.clone();
        Box::pin(async move {
            if n == 0 {
                // The SLOW, OLDER resolve: signal it started (its generation is claimed),
                // then park until released — it returns the STALE list [A,B].
                e.notify_one();
                r.notified().await;
                Ok(vec!["A".to_string(), "B".to_string()])
            } else {
                // The FAST, NEWER resolve: returns [A] immediately.
                Ok(vec!["A".to_string()])
            }
        })
    });

    let pool = Arc::new(Pool::with_factory(
        list,
        fake_factory(recorder, Default::default()),
    ));

    // t1 claims generation 1, then parks inside its (slow) resolve.
    let p1 = pool.clone();
    let t1 = tokio::spawn(async move { p1.refresh_once().await });
    entered.notified().await; // gen 1 is claimed and parked

    // t2 (inline) claims generation 2, resolves [A] fast, and APPLIES it.
    pool.refresh_once().await;
    {
        let g = pool.instances.lock().unwrap();
        assert_eq!(
            g.iter().map(|i| i.addr.clone()).collect::<Vec<_>>(),
            vec!["A".to_string()],
            "the newer resolve applied [A]"
        );
    }

    // Release the slow older resolve; its stale [A,B] must be DROPPED, not clobber [A].
    release.notify_one();
    t1.await.unwrap();
    let g = pool.instances.lock().unwrap();
    assert_eq!(
        g.iter().map(|i| i.addr.clone()).collect::<Vec<_>>(),
        vec!["A".to_string()],
        "the slow older resolve must not clobber the newer set"
    );
}

/// finding-2 (detached teardown): tearing down removed instances must NOT sit on the
/// request path. A scale-down whose removed instances have a SLOW `close` still returns
/// the triggering `call` promptly — the teardown is detached.
#[tokio::test]
async fn pool_teardown_is_detached_off_the_request_path() {
    let recorder = Recorder::default();
    // The list answers [A,B,C] first (seed), then [] (scale to zero → 3 removals).
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let list: PeerListResolver = Arc::new(move || {
        let n = c.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if n == 0 {
                Ok(vec!["A".to_string(), "B".to_string(), "C".to_string()])
            } else {
                Ok(Vec::new())
            }
        })
    });
    // A factory whose instances have a `close` that blocks a LONG time — if teardown were
    // on the request path the triggering call would wait for all three.
    let factory: InstanceFactory = Arc::new(move |addr: &str| {
        let addr = addr.to_string();
        let calls = recorder.call_counter(&addr);
        let caller: Arc<dyn Caller> = Arc::new(RecordingCaller {
            addr: addr.clone(),
            calls,
        });
        let health = Arc::new(InstanceHealth::seed());
        *health.verdict.lock().unwrap() = Ok(());
        health
            .last_probe_at
            .store(coarse_now_secs().max(1), Ordering::SeqCst);
        let close: InstanceCloser = Arc::new(|| {
            Box::pin(async {
                // Far longer than the test's promptness bound; the detached task is
                // aborted when the test runtime shuts down, so it never hangs the test.
                tokio::time::sleep(Duration::from_secs(30)).await
            })
        });
        Instance {
            addr,
            caller,
            health,
            probe: None,
            close,
        }
    });

    let pool = Pool::with_factory(list, factory);

    // Seed [A,B,C] (does not set the throttle, so the next `call` will refresh).
    pool.refresh_once().await;

    // The triggering call: refresh resolves [] → removes A,B,C (slow closes) → detached.
    let started = std::time::Instant::now();
    let err = pool
        .call("m", None, b"{}", RetryMode::Never)
        .await
        .unwrap_err();
    let elapsed = started.elapsed();

    assert_eq!(err.status, opsapi::Status::Unavailable, "scaled to zero → Unavailable");
    assert!(
        elapsed < Duration::from_secs(2),
        "the triggering call must not serialize behind the 3 slow closes (took {elapsed:?})"
    );
}

/// The set reconciliation: `[A,B]` seeds two; `[A,B] -> [A]` drops B (and returns it for
/// teardown); `[A] -> [A,C]` adds C and KEEPS A (A is not rebuilt — its connection +
/// probe survive the refresh).
#[test]
fn pool_reconcile_adds_and_drops_and_keeps_instances() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(list_of(&[]), fake_factory(recorder.clone(), Default::default()));

    fn addrs(pool: &Pool) -> Vec<String> {
        pool.instances
            .lock()
            .unwrap()
            .iter()
            .map(|i| i.addr.clone())
            .collect()
    }

    let _ = pool.reconcile_for_test(vec!["A".into(), "B".into()]);
    assert_eq!(addrs(&pool), vec!["A".to_string(), "B".to_string()]);

    // [A,B] -> [A]: B is dropped and returned for teardown.
    let removed = pool.reconcile_for_test(vec!["A".into()]);
    assert_eq!(addrs(&pool), vec!["A".to_string()]);
    assert_eq!(
        removed.iter().map(|i| i.addr.clone()).collect::<Vec<_>>(),
        vec!["B".to_string()],
        "the vanished instance is returned so the caller tears its probe/conn down"
    );

    // [A] -> [A,C]: C is added, A is kept (not rebuilt).
    let _ = pool.reconcile_for_test(vec!["A".into(), "C".into()]);
    assert_eq!(addrs(&pool), vec!["A".to_string(), "C".to_string()]);
    assert_eq!(recorder.builds("A"), 1, "kept instance A must not be rebuilt on refresh");
    assert_eq!(recorder.builds("B"), 1);
    assert_eq!(recorder.builds("C"), 1);
}

/// The per-instance health predicates that drive selection + readyz: pending (never
/// probed) is selectable but not healthy (optimistic cold start, fail-closed readyz); a
/// fresh `Ok` is both; a fresh `Err` corpse is neither; a stale `Ok` (dead probe task)
/// flips to neither.
#[test]
fn instance_health_selectable_and_healthy_branches() {
    let now = 1000u64;

    let pending = InstanceHealth::seed();
    assert!(!pending.healthy(now), "never-probed is not healthy (fail-closed)");
    assert!(pending.is_selectable(now), "never-probed is selectable (optimistic cold start)");

    let ok = InstanceHealth::seed();
    *ok.verdict.lock().unwrap() = Ok(());
    ok.last_probe_at.store(now, Ordering::SeqCst);
    assert!(ok.healthy(now) && ok.is_selectable(now), "fresh Ok is healthy + selectable");

    let dead = InstanceHealth::seed();
    *dead.verdict.lock().unwrap() = Err("down".into());
    dead.last_probe_at.store(now, Ordering::SeqCst);
    assert!(!dead.healthy(now) && !dead.is_selectable(now), "a fresh corpse is neither");

    let stale = InstanceHealth::seed();
    *stale.verdict.lock().unwrap() = Ok(());
    stale.last_probe_at.store(now, Ordering::SeqCst);
    let later = now + PROBE_STALL_MAX.as_secs() + 1;
    assert!(!stale.healthy(later), "stale Ok flips to not-healthy");
    assert!(!stale.is_selectable(later), "a stale-Ok instance is skipped by selection");
}

// ---- C2: a POOLED stub wires a `Pool` capability caller + full-set PEER_SLOT ----
//
// A `PeerSource::pooled` stub is the managed multi-instance wiring: its capability caller
// is a `Pool` (whose round-robin distribution across `[A,B]` is proven by
// `pool_distributes_round_robin_across_two_instances` above — the property `exactly_one`
// structurally refused), and its boot snapshot carries ALL instances into `PEER_SLOT` so a
// co-hosted gateway route table pools across the SAME set. These pin the STUB wiring; the
// pool's own behaviour is the C1 block.

/// The full-set PEER_SLOT population (C2): a pooled stub contributes ALL its boot instances
/// to `PEER_SLOT`, not a collapsed first element. This is the set the gateway route table
/// reads to build its own per-provider `Pool`.
#[test]
fn pooled_stub_contributes_full_instance_set_to_peer_slot() {
    let ctx = Context::new();
    let stub = Stub::new(
        "fake",
        PeerSource::pooled(
            vec!["127.0.0.1:9000".to_string(), "127.0.0.1:9100".to_string()],
            list_of(&["127.0.0.1:9000", "127.0.0.1:9100"]),
        ),
        vec![Box::new(|_ctx, _caller| {})],
    );
    stub.init(&ctx).unwrap();
    let peers: Vec<opsapi::PeerAddr> = ctx.contributions(opsapi::PEER_SLOT);
    let found = peers.iter().find(|p| p.provider == "fake").expect("PEER_SLOT contribution");
    assert_eq!(
        found.addrs,
        vec!["127.0.0.1:9000".to_string(), "127.0.0.1:9100".to_string()],
        "a pooled stub carries the WHOLE instance set into PEER_SLOT (not the first only)"
    );
}

/// A pooled stub's `register` still applies every injected factory (topology-blind), handing
/// each the `Pool` as the `opsapi::Caller` — the consumer's `require` resolves to a pool
/// exactly as it would a single `Reconnecting` conn, unaware which it got.
#[test]
fn pooled_stub_runs_every_factory_over_the_pool_caller() {
    let ctx = Context::new();
    let hits = Arc::new(AtomicUsize::new(0));
    let captured: Arc<StdMutex<Option<Arc<dyn Caller>>>> = Arc::new(StdMutex::new(None));

    let h = hits.clone();
    let cap = captured.clone();
    let factories: Vec<RemoteFactory> = vec![Box::new(move |_ctx: &Context, caller| {
        h.fetch_add(1, Ordering::SeqCst);
        *cap.lock().unwrap() = Some(caller);
    })];

    let stub = Stub::new(
        "fake",
        PeerSource::pooled(vec!["127.0.0.1:9000".to_string()], list_of(&["127.0.0.1:9000"])),
        factories,
    );
    stub.register(&ctx).unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 1, "register must run the factory for a pooled stub");
    assert!(captured.lock().unwrap().is_some(), "the factory was handed the pool caller");
}

/// A pooled stub's `/readyz` is `Pool::readyz` (some-down-vs-all-down over the per-instance
/// verdicts), contributed under the SAME `stub:<provider>` name a single stub uses — and it
/// is fail-closed DOWN at cold start (no instance resolved/probed yet), mirroring the single
/// stub's `Err("probe pending")` seed. Zero I/O: it reads the empty instance set.
#[tokio::test]
async fn pooled_stub_readyz_is_pool_readyz_and_cold_start_down() {
    let ctx = Context::new();
    let stub = Stub::new(
        "fake",
        PeerSource::pooled(vec!["127.0.0.1:9000".to_string()], list_of(&["127.0.0.1:9000"])),
        vec![Box::new(|_ctx, _caller| {})],
    );
    stub.init(&ctx).unwrap();
    let check = ctx
        .contributions::<httpmw::ReadyCheck>(httpmw::READINESS_SLOT)
        .into_iter()
        .find(|c| c.name() == "stub:fake")
        .expect("a pooled stub must contribute a `stub:fake` readiness check");
    let err = check.run().await.expect_err("cold-start pool (no instances resolved) is down");
    assert!(err.contains("no resolved instances"), "cold-start down verdict: {err}");
}

// ---- C3: RetryMode-gated cross-instance failover ----------------------------
//
// The pool's `call` may fail over to a DIFFERENT instance ONLY when three orthogonal
// conditions all hold: (1) RetryMode::OnceAfterReconnect (WHETHER — a mutation NEVER
// re-sends), (2) the failure is a PROVEN connection-death class (`!is_definitive_answer`
// — a peer that ANSWERED ran the op), and (3) a different instance exists (WHERE — the
// cursor advances OFF the dead addr). These prove each condition's failing branch with a
// per-instance INVOCATION COUNTER, so a double-send is observable by construction.
//
// The failure representatives mirror the ONLY errors that reach the Caller boundary as
// `Err` (a domain error rides in-envelope as `Ok(bytes)`): `Error::unavailable` = every
// transport fault incl. a connection death (`!is_definitive_answer`), and
// `Error::not_found` = `UnknownMethod`, the sole "peer answered" definitive Err.

/// THE double-execute guard (the branch that would double-send if C3 cross-retried a
/// mutation): a `RetryMode::Never` op whose selected instance dies with the connection-death
/// class returns the error and NEVER re-sends to another instance — the exactly-once (at
/// most once) side-effect property. The cursor starts at 0, so the first (index-0)
/// instance `dead` is selected; the second `live` must receive ZERO calls.
#[tokio::test]
async fn mutation_never_cross_retries_on_connection_death() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(
        list_of(&["dead", "live"]),
        failover_factory(recorder.clone(), behaviors(&[("dead", C3Behavior::ConnDeath)])),
    );

    let err = pool
        .call("m", None, b"{}", RetryMode::Never)
        .await
        .expect_err("a mutation onto a dying instance returns the error");

    assert_eq!(err.status, opsapi::Status::Unavailable, "the connection-death error is returned verbatim");
    assert_eq!(recorder.hits("dead"), 1, "the selected instance was invoked exactly once");
    assert_eq!(
        recorder.hits("live"),
        0,
        "a MUTATION must NEVER be re-sent to another instance (double-execute hazard)"
    );
}

/// The failover the single-conn path structurally cannot do: a `RetryMode::OnceAfterReconnect`
/// (`#[retry_safe]`) op whose selected instance is a proven connection death transparently
/// retries on a DIFFERENT instance and succeeds. `dead` (index 0) is selected first and dies;
/// the retry advances the cursor OFF `dead` to `live`, which serves the request.
#[tokio::test]
async fn retry_safe_read_fails_over_to_a_different_instance() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(
        list_of(&["dead", "live"]),
        failover_factory(recorder.clone(), behaviors(&[("dead", C3Behavior::ConnDeath)])),
    );

    let out = pool
        .call("m", None, b"{}", RetryMode::OnceAfterReconnect)
        .await
        .expect("a retry-safe read fails over to a healthy instance");

    assert_eq!(out, b"live", "the retry landed on the DIFFERENT (cursor-advanced) instance");
    assert_eq!(recorder.hits("dead"), 1, "the dead instance was tried once");
    assert_eq!(recorder.hits("live"), 1, "the failover reached a different instance");
}

/// An application (definitive-answer) error is NOT cross-retried even for a retry-safe op:
/// re-running an op the peer already RAN elsewhere is the double-execute hazard. `ans`
/// (index 0) answers `NotFound` (`is_definitive_answer` — a real `UnknownMethod`); the pool
/// returns it verbatim and NEVER touches `live`.
#[tokio::test]
async fn application_error_is_not_cross_retried_even_retry_safe() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(
        list_of(&["ans", "live"]),
        failover_factory(recorder.clone(), behaviors(&[("ans", C3Behavior::AppAnswer)])),
    );

    let err = pool
        .call("m", None, b"{}", RetryMode::OnceAfterReconnect)
        .await
        .expect_err("a definitive peer answer is an error the op RAN into, returned verbatim");

    assert_eq!(err.status, opsapi::Status::NotFound, "the application answer is returned verbatim");
    assert_eq!(recorder.hits("ans"), 1, "the answering instance was invoked once");
    assert_eq!(
        recorder.hits("live"),
        0,
        "an op the peer ANSWERED must NOT be re-run on another instance"
    );
}

/// The cross-instance retry is BOUNDED to exactly one attempt: with `[d1 dead, d2 dead]` and
/// a retry-safe op, the pool tries `d1` then fails over ONCE to `d2` (never a third / never a
/// loop), and returns `d2`'s error. Each dead instance is invoked exactly once.
#[tokio::test]
async fn retry_safe_failover_is_bounded_to_one_cross_instance_attempt() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(
        list_of(&["d1", "d2"]),
        failover_factory(
            recorder.clone(),
            behaviors(&[("d1", C3Behavior::ConnDeath), ("d2", C3Behavior::ConnDeath)]),
        ),
    );

    let err = pool
        .call("m", None, b"{}", RetryMode::OnceAfterReconnect)
        .await
        .expect_err("both instances dead → the final failover error is returned");

    assert_eq!(err.status, opsapi::Status::Unavailable);
    assert_eq!(recorder.hits("d1"), 1, "the first instance is tried exactly once");
    assert_eq!(recorder.hits("d2"), 1, "the failover instance is tried exactly once (no loop)");
    assert_eq!(
        recorder.hits("d1") + recorder.hits("d2"),
        2,
        "bounded: at most one cross-instance retry, no third attempt"
    );
}

// ---- The COMPOSED retry budget: a real `Reconnecting` UNDER a `Pool` ---------
//
// Every C3 test above injects a per-instance `FailoverCaller` that IGNORES `retry_mode`,
// so the two-layer budget — `Reconnecting`'s per-connection redial+replay INSIDE the
// pool's cross-instance failover — was asserted by nothing. These two tests build the
// production composition (a real `Reconnecting` per instance, over a scripted fake
// transport, under a real `Pool`) and pin the EXACT wire-execution sequence, per
// instance.
//
// This documents the CURRENT behaviour as safe-by-composition; it is NOT a cap:
// * `OnceAfterReconnect` (idempotent `#[retry_safe]` read) composes to at most FOUR wire
//   executions — A initial + A replay, then B initial + B replay. Instance B keeps its
//   OWN reconnect self-heal on the failover path deliberately; capping B to `Never` would
//   regress a real recovery path, and N executions of an idempotent read are safe.
// * `Never` (a mutation) composes to exactly ONE wire execution: the `retry_mode` gate in
//   `Pool::call` is checked FIRST, so failover is unreachable, and `Reconnecting` does not
//   replay either.
//
// Timing: the fixture contains NO timer at all — instances are built with `probe: None`
// (no probe loop), the list resolver is ready immediately, and every dial completes
// synchronously — so nothing races a clock and no paused-clock bookkeeping is needed.

/// THE composition test: a real `Reconnecting` per instance UNDER a real `Pool`, one
/// `RetryMode::OnceAfterReconnect` (`#[retry_safe]`) op. Instance A dies fatally on its
/// initial call AND on its own single replay; the pool then fails over to B, which dies
/// fatally on first touch and heals on ITS OWN single redial+replay.
///
/// The pinned sequence is exactly `A#1, A#2, B#1, B#2` — the documented composed worst
/// case of 4 wire executions for an idempotent op. It goes RED in both directions:
/// * capping the failover call to `RetryMode::Never` (the DROPPED "fix" to the non-bug)
///   removes `B#2` and turns the success into an error — B would lose its reconnect
///   self-heal;
/// * any additional retry layer over-runs a script and panics at the offending instance.
#[tokio::test]
async fn composed_retry_safe_op_runs_a_initial_plus_replay_then_b_initial_plus_replay() {
    let book = ScriptBook::new(&[
        // A: fatal on the initial call, fatal again on `Reconnecting`'s one replay.
        ("A", &[WireOutcome::Fatal, WireOutcome::Fatal]),
        // B: fatal on first touch, healed on `Reconnecting`'s one replay.
        ("B", &[WireOutcome::Fatal, WireOutcome::Ok]),
    ]);
    let pool = Pool::with_factory(list_of(&["A", "B"]), book.factory());

    let out = pool
        .call("characters.ownerOf", None, b"{}", RetryMode::OnceAfterReconnect)
        .await
        .expect("B's OWN redial+replay must still heal the call on the failover path");

    assert_eq!(out, b"B", "the answer came from the failover instance");
    assert_eq!(
        book.seq(),
        vec!["A#1", "A#2", "B#1", "B#2"],
        "exact composed sequence: A initial + A replay, then B initial + B replay"
    );
    assert_eq!(book.seq().len(), 4, "the documented composed worst case is 4 wire executions");

    let a = book.instance("A");
    assert_eq!(a.execs(), 2, "A: initial + its own single replay, never a third");
    assert_eq!(a.dials(), 2, "A redialed exactly once (the replay used a FRESH conn)");
    assert_eq!(a.closes(), 2, "both of A's fatally-failed conns were reset");

    let b = book.instance("B");
    assert_eq!(b.execs(), 2, "B: the pool's initial failover call + B's OWN replay");
    assert_eq!(
        b.dials(),
        2,
        "B redialed itself — the failover call retains `Reconnecting`'s self-heal (a cap \
         to RetryMode::Never here would make this 1 and fail the call)"
    );
    assert_eq!(b.closes(), 1, "only B's first (dead) conn was reset; the healed one stays cached");
}

/// The WHETHER-gate (`Pool::call`, `retry_mode != OnceAfterReconnect` checked FIRST): a
/// mutation whose instance dies fatally totals EXACTLY ONE wire execution — neither
/// `Reconnecting`'s replay nor the pool's failover fires, so the side effect ran at most
/// once.
///
/// Failover-unreachability is proven BY CONSTRUCTION, not by absence of errors: instance
/// B is built with an EMPTY script, so any wire execution on B panics; B's dial counter is
/// asserted at 0, so B's transport was never even opened.
#[tokio::test]
async fn composed_mutation_executes_exactly_once_and_never_reaches_failover() {
    let book = ScriptBook::new(&[
        ("A", &[WireOutcome::Fatal]),
        // B has NO budget at all: one touch is a loud panic, not a quiet extra call.
        ("B", &[]),
    ]);
    let pool = Pool::with_factory(list_of(&["A", "B"]), book.factory());

    let err = pool
        .call("characters.create", None, b"{}", RetryMode::Never)
        .await
        .expect_err("a mutation onto a dying instance returns the error verbatim");

    assert_eq!(err.status, opsapi::Status::Unavailable);
    assert_eq!(book.seq(), vec!["A#1"], "exactly one wire execution, on the selected instance");

    let a = book.instance("A");
    assert_eq!(a.execs(), 1, "a mutation is never replayed on its own connection");
    assert_eq!(a.dials(), 1, "no redial for the aborted call (the NEXT request redials)");
    assert_eq!(a.closes(), 1, "the dead conn is still reset — reset precedes the RetryMode gate");

    let b = book.instance("B");
    assert_eq!(b.execs(), 0, "the failover instance ran NOTHING for a mutation");
    assert_eq!(
        b.dials(),
        0,
        "the failover instance's transport was never even dialed — the WHETHER-gate \
         returns before `Pool::call` selects a second instance"
    );
}

/// The `Status::Invalid` short-circuit in `is_definitive_answer`, proven on the SAME
/// per-instance ledger shape as the mutation test above: a `#[retry_safe]`
/// (`OnceAfterReconnect`) op whose selected instance A answers
/// `edge::Error::InvalidRequest` must total EXACTLY ONE wire execution — instance J
/// ("B") is never called and never even dialed.
///
/// The once-wrong branch: before `Status::Invalid` joined `is_definitive_answer`, an
/// `Invalid` fell into the failover set, so a single attacker-supplied ill-typed body on
/// a retry-safe op bought up to 4 wire executions across the pool (`Pool` failover x each
/// instance's `Reconnecting` replay) that could never succeed — the peer's verdict is
/// deterministic in the request bytes.
///
/// Failover-unreachability is proven BY CONSTRUCTION: B is built with an EMPTY script, so
/// one touch panics loudly, and its dial counter is asserted at 0. Timing: no clocks —
/// `probe: None`, immediate resolver, synchronous dials.
#[tokio::test]
async fn composed_retry_safe_invalid_request_answers_once_and_never_reaches_failover() {
    let book = ScriptBook::new(&[
        ("A", &[WireOutcome::InvalidRequest]),
        // B has NO budget: any wire execution on the failover instance is a panic.
        ("B", &[]),
    ]);
    let pool = Pool::with_factory(list_of(&["A", "B"]), book.factory());

    // `characters.ownerOf` with the retry-safe mode — the ONLY mode that can reach the
    // failover gate at all, so this is the mode where the short-circuit matters.
    let err = pool
        .call("characters.ownerOf", None, b"{}", RetryMode::OnceAfterReconnect)
        .await
        .expect_err("a peer that answered 'I cannot decode this body' is a final answer");

    assert_eq!(
        err.status,
        opsapi::Status::Invalid,
        "the peer's answer is returned verbatim, not laundered into Unavailable"
    );
    assert_eq!(err.status.http(), 400);
    assert_eq!(
        book.seq(),
        vec!["A#1"],
        "exactly one wire execution: no Reconnecting replay (peer answer, not fatal) and \
         no cross-instance failover (definitive answer)"
    );

    let a = book.instance("A");
    assert_eq!(a.execs(), 1, "A answered once and is not re-asked the same question");
    assert_eq!(a.dials(), 1, "no redial — a peer answer proves the connection is healthy");
    assert_eq!(a.closes(), 0, "a healthy connection that answered must NOT be reset");

    let b = book.instance("B");
    assert_eq!(b.execs(), 0, "the failover instance ran NOTHING for a definitive answer");
    assert_eq!(
        b.dials(),
        0,
        "the failover instance's transport was never even opened — `is_definitive_answer` \
         returns before `Pool::call` selects a second instance"
    );
}

// --- describe() client helper (routing-as-data, D1) -------------------------

#[tokio::test]
async fn describe_calls_reserved_op_no_identity_no_body_retry_safe() {
    let manifest = sample_manifest();
    let caller = DescribeCaller {
        body: serde_json::to_vec(&manifest).unwrap(),
        seen: std::sync::Mutex::new(None),
    };
    let got = crate::describe(&caller).await.unwrap();
    assert_eq!(got, manifest);

    let (method, had_identity, payload_len, retry) = caller.seen.lock().unwrap().clone().unwrap();
    assert_eq!(method, opsapi::DESCRIBE_METHOD);
    assert!(!had_identity, "describe is unauthenticated");
    assert_eq!(payload_len, 0, "describe takes no arguments");
    // Read-only/idempotent: allowed one replay after reconnect (like a `#[retry_safe]` read).
    assert_eq!(retry, RetryMode::OnceAfterReconnect);
}

#[tokio::test]
async fn describe_surfaces_malformed_manifest_as_internal_error() {
    let caller = DescribeCaller {
        body: b"not json".to_vec(),
        seen: std::sync::Mutex::new(None),
    };
    let err = crate::describe(&caller).await.unwrap_err();
    assert_eq!(err.status, opsapi::Status::Internal);
}

/// LIVE serve→fetch round-trip (routing-as-data SERVE side, D1.5b): a real edge server
/// registers the reserved `__describe` op (exactly as `app::run` does on an edge-serving
/// process) carrying a two-MODULE aggregate manifest, and `remote::describe` over a real
/// `edge::Client` dials it and gets EVERY contributed op back. This is the end-to-end
/// path D1's `DescribeCaller` could only fake in-process — proving a managed gateway (D2)
/// dialing a peer's `__describe` really does receive that peer's whole `#[http]` surface.
#[tokio::test]
async fn describe_round_trips_over_a_live_edge_returning_every_op() {
    let ca = edge::DevCA::generate().unwrap();

    // The aggregate `app::run` would serve for a process co-hosting two `#[http]`
    // modules — one op from each, in concat order.
    let mut manifest = sample_manifest(); // match.report
    manifest.ops.push(opsapi::OpManifest {
        method: "characters.create".into(),
        verb: "POST".into(),
        path: "/characters".into(),
        auth: opsapi::AuthReq::Player,
        success: 201,
        retry_mode: opsapi::RetryMode::Never,
        args: Vec::new(),
    });

    let mut server = edge::Server::new();
    server.register_describe(manifest.clone());
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();

    let client = edge::Client::dial(running.local_addr(), &ca).await.unwrap();
    let got = crate::describe(&client).await.unwrap();

    // The fetched manifest is byte-for-byte the served one, and BOTH modules' ops are
    // present — not just "a response arrived".
    assert_eq!(got, manifest);
    let methods: Vec<String> = got.ops.iter().map(|o| o.method.clone()).collect();
    assert!(methods.contains(&"match.report".to_string()), "{methods:?}");
    assert!(methods.contains(&"characters.create".to_string()), "{methods:?}");
}

// ===========================================================================
// The push fan-out (Step 3): `Pool::deliver_all` and `Pool::fanout_state`.
//
// Both are best-effort-sender seams with no `Err` to observe, so every property here
// is proven by construction with fake instances: WHICH instances were attempted
// (per-instance call counters), WHICH answers were counted (the returned number), and
// WHICH bound each attempt got (a paused clock plus a per-call delay parked between
// `FANOUT_UNHEALTHY_TIMEOUT` and `FANOUT_CALL_TIMEOUT`).
// ===========================================================================

/// Health picks the DEADLINE, never the target (the round-2 reversal). With every
/// instance taking 4s — between [`FANOUT_UNHEALTHY_TIMEOUT`] (2s) and
/// [`FANOUT_CALL_TIMEOUT`] (8s) — the condemned instance is still ATTEMPTED (its call
/// counter moves) but times out on the short bound, while the healthy and the
/// never-probed instance are both counted on the long one.
///
/// Restoring the health GATE turns this into `hits(B) == 0`: the condemned front is
/// never dialled, which is the condemned-slow-front bug this shape closed.
#[tokio::test(start_paused = true)]
async fn deliver_all_gives_a_condemned_instance_the_short_bound_and_still_attempts_it() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(
        list_of(&["A", "B", "C"]),
        fanout_factory(
            recorder.clone(),
            Duration::from_secs(4),
            true,
            health_map(&[
                ("A", FakeHealth::Healthy),
                ("B", FakeHealth::Condemned),
                ("C", FakeHealth::NeverProbed),
            ]),
        ),
    );

    let delivered = pool.deliver_all("push.deliver", b"[]").await;

    assert_eq!(recorder.hits("B"), 1, "a condemned instance is still attempted");
    assert_eq!(recorder.hits("A"), 1);
    assert_eq!(recorder.hits("C"), 1);
    assert_eq!(
        delivered, 2,
        "the healthy and never-probed instances get the long bound; the condemned one \
         is cut at the short bound"
    );
}

/// The other half of the same knob: at 1s every instance answers INSIDE the short
/// bound, so the condemned one is counted too. Without this the test above would also
/// pass with a gate that skipped B outright.
#[tokio::test(start_paused = true)]
async fn deliver_all_counts_a_condemned_instance_that_answers_within_the_short_bound() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(
        list_of(&["A", "B", "C"]),
        fanout_factory(
            recorder.clone(),
            Duration::from_secs(1),
            true,
            health_map(&[
                ("A", FakeHealth::Healthy),
                ("B", FakeHealth::Condemned),
                ("C", FakeHealth::NeverProbed),
            ]),
        ),
    );

    assert_eq!(
        pool.deliver_all("push.deliver", b"[]").await,
        3,
        "a condemned front that still serves the method delivers"
    );
    assert_eq!(recorder.hits("B"), 1);
}

/// No resolved instance is `0`, not a panic and not an error — the sender treats it as
/// "nobody accepted" and drops the batch.
#[tokio::test]
async fn deliver_all_on_an_empty_instance_set_is_zero() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(
        list_of(&[]),
        fanout_factory(recorder.clone(), Duration::ZERO, true, health_map(&[])),
    );

    assert_eq!(pool.deliver_all("push.deliver", b"[]").await, 0);
}

/// Every instance unreachable is still `0` rather than an error surfacing at the
/// producer: a server→client message has no durable copy to redeliver, so a dead front
/// must never become a caller-visible failure. Both instances ARE attempted.
#[tokio::test]
async fn deliver_all_never_fails_when_no_instance_accepts() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(
        list_of(&["A", "B"]),
        fanout_factory(recorder.clone(), Duration::ZERO, false, health_map(&[])),
    );

    assert_eq!(pool.deliver_all("push.deliver", b"[]").await, 0);
    assert_eq!(recorder.hits("A"), 1);
    assert_eq!(recorder.hits("B"), 1);
}

/// `Unresolved` (never looked up) and `Empty` (looked up, nothing there) are different
/// answers, and the trap is between them: a resolver ERROR returns from `refresh_once`
/// BEFORE stamping `applied_gen`, so a pool whose agent is down stays `Unresolved` —
/// which is what keeps the sender waiting once rather than discarding messages, and
/// what makes the drain's one-shot wait latch necessary.
#[tokio::test]
async fn fanout_state_separates_never_resolved_from_resolved_to_nothing() {
    let recorder = Recorder::default();
    let attempts = Arc::new(AtomicUsize::new(0));
    let a = attempts.clone();
    // Resolve #1 errors, #2 answers [], #3 answers [A].
    let list: PeerListResolver = Arc::new(move || {
        let n = a.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            match n {
                0 => Err("agent unreachable".to_string()),
                1 => Ok(Vec::new()),
                _ => Ok(vec!["A".to_string()]),
            }
        })
    });
    let pool = Pool::with_factory(
        list,
        fanout_factory(recorder, Duration::ZERO, true, health_map(&[])),
    );

    assert_eq!(pool.fanout_state(), FanoutState::Unresolved, "before any resolve");

    pool.refresh_once().await;
    assert_eq!(
        pool.fanout_state(),
        FanoutState::Unresolved,
        "a resolver error must NOT count as a resolve: the set is unknown, not empty"
    );

    pool.refresh_once().await;
    assert_eq!(
        pool.fanout_state(),
        FanoutState::Empty,
        "a resolve returning no addresses is the one state a sender may short-circuit on"
    );

    pool.refresh_once().await;
    assert_eq!(pool.fanout_state(), FanoutState::Ready(1));
}
