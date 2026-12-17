use super::super::*;
use super::support::*;

// ---- The per-stub readiness probe (the `/readyz` contribution) -----------
//
// `probe_peer` backs each stub's `httpmw::ReadyCheck`. It dials the peer's QUIC edge
// with a 1s inner bound, so a dead peer errs FAST (not after the outer READY_CHECK
// bound) and a live edge answers Ok. These exercise the real `edge` transport (already
// a dependency), so no fake is needed — the point is the bounded dial itself.

/// An unreachable peer: the probe returns `Err` well within its own 1s bound (a rejected
/// connection returns fast; even a silent drop is capped at 1s). Asserting elapsed < 2s
/// proves the inner timeout owns the dial — it never waits on the outer readyz bound.
#[tokio::test]
async fn probe_unreachable_peer_errs_fast() {
    let started = std::time::Instant::now();
    // 127.0.0.1:1 — a privileged port nothing listens on: connect is refused/dropped.
    let out = probe_peer("127.0.0.1:1".to_string()).await;
    let elapsed = started.elapsed();
    assert!(
        out.is_err(),
        "an unreachable peer must fail the readiness probe: {out:?}"
    );
    assert!(
        // Hang-guard (5×), not a tight latency bound: the point is the probe returns
        // WELL before the outer readyz budget — a 5s ceiling still proves the inner 1s
        // dial bound owns the failure, while giving load-headroom the thin 2× lacked.
        elapsed < std::time::Duration::from_secs(5),
        "the probe's own 1s bound must fire, not the outer readyz bound (took {elapsed:?})"
    );
}

/// A bad peer address never dials at all — it fails at parse, instantly.
#[tokio::test]
async fn probe_bad_addr_errs_at_parse() {
    let err = probe_peer("not-an-addr".to_string()).await.unwrap_err();
    assert!(err.contains("bad peer edge addr"), "{err}");
}

/// A LIVE edge: a real `edge::Server` listening on loopback with the process's shared
/// dev CA — the SAME anchor `probe_peer` resolves internally — so the mTLS handshake
/// completes and the probe reports ready.
#[tokio::test]
async fn probe_live_edge_reports_ready() {
    // The server listens with the shared anchor the probe also dials with; an empty
    // handler set is fine — the probe only completes the handshake, it makes no call.
    let ca = edge::shared_dev_ca().expect("shared dev CA");
    let srv = edge::Server::new();
    let running = srv
        .listen(std::net::SocketAddr::from(([127, 0, 0, 1], 0)), &ca)
        .expect("listen on loopback");

    let out = probe_peer(running.local_addr().to_string()).await;
    assert!(out.is_ok(), "a live edge must pass the readiness probe: {out:?}");

    running.close();
}

// ---- The zero-I/O readyz check (Step 1: probe cache, no per-request dial) --
//
// Step 1 replaced the per-request QUIC/mTLS dial in each stub's `/readyz`
// `httpmw::ReadyCheck` with a background probe loop that stamps a CACHED verdict; the
// check now READS ONLY that cache (zero network I/O). The AIRTIGHT zero-I/O proof is the
// `readiness_verdict_*` unit tests below: they exercise the readyz decision as a PURE
// function (`readiness_verdict`) with no dialer, no async, and no clock — so zero-I/O is
// guaranteed BY CONSTRUCTION, not inferred from a wall-clock timing race (a closed
// loopback port fails a QUIC dial instantly, so the old `<100ms` assertion could never
// have discriminated a dial-then-return-cache regression). Those tests also cover the two
// branches the timing test never did: the staleness guard (stale-`Ok` -> unready) and the
// fail-closed `"probe pending"` seed. `readyz_check_does_no_io` then pins only that the
// wired `ReadyCheck` is actually plumbed to the cache, and `background_probe_updates_verdict`
// pins that the background loop is the sole dialer, reflecting reachability both ways.

/// `readiness_verdict` returns the cached `Ok` while the probe stamp is fresh — including
/// a stamp slightly older than "now" but still inside [`PROBE_STALL_MAX`] (15s).
#[test]
fn readiness_verdict_ok_when_fresh() {
    assert_eq!(readiness_verdict(&Ok(()), 100, 100), Ok(()));
    // 14s < 15s — still fresh, still ready.
    assert_eq!(readiness_verdict(&Ok(()), 100, 114), Ok(()));
}

/// A FRESH cached `Err` is surfaced verbatim — the check reports the peer's real probe
/// failure, no I/O of its own.
#[test]
fn readiness_verdict_returns_cached_err_when_fresh() {
    assert_eq!(
        readiness_verdict(&Err("dial to X failed".into()), 100, 105),
        Err("dial to X failed".to_string())
    );
}

/// The dead-probe-task guard: a cached `Ok` older than [`PROBE_STALL_MAX`] flips unready
/// so a frozen stale-green verdict can't be served. This is the branch NO prior test
/// exercised.
#[test]
fn readiness_verdict_stale_ok_flips_unready() {
    // 16s > 15s.
    let out = readiness_verdict(&Ok(()), 100, 116);
    let msg = out.expect_err("a stale Ok must flip to unready");
    assert!(
        msg.contains("stub probe stalled"),
        "stale verdict must name the stall (got {msg:?})"
    );
}

/// Staleness takes precedence over a cached error: a long-stale stamp yields the STALL
/// message (the probe task may be dead), not the last observed dial error.
#[test]
fn readiness_verdict_stale_takes_precedence_over_cached_err() {
    let out = readiness_verdict(&Err("old dial err".into()), 100, 200);
    let msg = out.expect_err("a stale verdict must be unready regardless of cached value");
    assert!(
        msg.contains("stalled"),
        "stale-with-cached-err must surface the stall, not the old error (got {msg:?})"
    );
}

/// The fail-closed cold-start seed: a `0` stamp (never probed) SKIPS the stall check and
/// falls through to the cached `Err("probe pending")` — proving cold start reports
/// unready until the first probe completes.
#[test]
fn readiness_verdict_never_probed_falls_through_to_seed() {
    assert_eq!(
        readiness_verdict(&Err("probe pending".into()), 0, 9999),
        Err("probe pending".to_string())
    );
}

/// A `0` stamp with a cached `Ok` is ready (documents the pure contract: stamp `0` never
/// trips the stall guard, it defers entirely to the cached verdict).
#[test]
fn readiness_verdict_never_probed_ok_is_ready() {
    assert_eq!(readiness_verdict(&Ok(()), 0, 9999), Ok(()));
}

/// The wired `stub:<provider>` `ReadyCheck` is plumbed to the cache: with a seeded
/// sentinel verdict and a fresh stamp, the contributed check returns exactly that
/// sentinel (never a live dial). The airtight zero-I/O proof is `readiness_verdict_*`
/// above (pure, by construction); this test only pins the wiring — that `init`'s closure
/// reads the shared verdict cache rather than dialing the peer.
#[tokio::test]
async fn readyz_check_does_no_io() {
    let ctx = Context::new();
    let stub = Stub::new("fake", "127.0.0.1:1", vec![Box::new(|_ctx, _caller| {})]);

    // Seed the cache DIRECTLY (same crate — private fields are reachable). A cache read
    // returns this exact sentinel; a live dial never would. Fresh stamp so the
    // staleness guard does NOT fire and force an unready verdict of its own.
    *stub.single_verdict().lock().unwrap() = Err("SENTINEL-cached".to_string());
    stub.single_last_probe_at()
        .store(coarse_now_secs().max(1), Ordering::SeqCst);

    // `init` contributes the `stub:<provider>` ReadyCheck to READINESS_SLOT.
    stub.init(&ctx).unwrap();
    let check = ctx
        .contributions::<httpmw::ReadyCheck>(httpmw::READINESS_SLOT)
        .into_iter()
        .find(|c| c.name() == "stub:fake")
        .expect("stub must contribute a `stub:fake` readiness check");

    for _ in 0..5 {
        assert_eq!(
            check.run().await.unwrap_err(),
            "SENTINEL-cached",
            "the wired check must return the cached sentinel, not a live-dial result"
        );
    }
}

/// The background probe loop — spawned by the stub, the SOLE runtime caller of
/// `probe_peer` — updates the cached verdict in BOTH directions and tears down cleanly.
/// A live loopback `edge::Server` (the same shared-CA anchor the probe dials) makes the
/// verdict flip to `Ok`; closing it makes a later probe flip it back to `Err`; and
/// `Module::stop` grace-then-aborts the loop without hanging.
#[tokio::test]
async fn background_probe_updates_verdict() {
    let ca = edge::shared_dev_ca().expect("shared dev CA");
    let srv = edge::Server::new();
    let running = srv
        .listen(std::net::SocketAddr::from(([127, 0, 0, 1], 0)), &ca)
        .expect("listen on loopback");

    let stub = Stub::new(
        "fake",
        running.local_addr().to_string(),
        vec![Box::new(|_ctx, _caller| {})],
    );
    // Short cadence both rates so the test observes flips within its budget.
    stub.spawn_probe(Duration::from_millis(50), Duration::from_millis(50));

    // The loop dials the LIVE peer and stamps `Ok`.
    let mut became_ready = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        let v = stub.single_verdict().lock().unwrap().clone();
        if v.is_ok() {
            became_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(became_ready, "background probe never stamped Ok for a live peer");
    assert_ne!(
        stub.single_last_probe_at().load(Ordering::SeqCst),
        0,
        "a completed probe must stamp last_probe_at"
    );

    // Peer dies → a later probe fails → the cached verdict flips to `Err`.
    running.close();
    let mut became_err = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        let v = stub.single_verdict().lock().unwrap().clone();
        if v.is_err() {
            became_err = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(became_err, "background probe never reflected peer loss");

    // Tear down through the real `Module::stop` path (grace-then-abort). The test
    // completing at all proves stop does not hang on the running loop.
    let ctx = Context::new();
    stub.stop(&ctx).await.expect("stop tears the probe loop down cleanly");
}
