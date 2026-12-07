use super::super::*;
use super::support::*;

// ---- Fake transport for the redial-once logic --------------------------

#[test]
fn edge_failures_map_to_provenance_before_status_erasure() {
    let cases = [
        (
            edge::Error::Connection("lost".into()),
            FailureProvenance::ConnectionFatal,
            opsapi::Status::Unavailable,
        ),
        (
            edge::Error::Remote("handler failed".into()),
            FailureProvenance::PeerAnswer,
            opsapi::Status::Unavailable,
        ),
        (
            edge::Error::UnknownMethod("edge: unknown method fake".into()),
            FailureProvenance::PeerAnswer,
            opsapi::Status::NotFound,
        ),
        (
            edge::Error::Stream("stopped".into()),
            FailureProvenance::StreamLocal,
            opsapi::Status::Unavailable,
        ),
        (
            edge::Error::FrameTooLarge { size: 2, max: 1 },
            FailureProvenance::StreamLocal,
            opsapi::Status::Unavailable,
        ),
        (
            edge::Error::Connect("unprovenanced at call seam".into()),
            FailureProvenance::StreamLocal,
            opsapi::Status::Unavailable,
        ),
    ];

    for (failure, provenance, status) in cases {
        let mapped = map_edge_call_failure(failure);
        assert_eq!(mapped.provenance, provenance);
        assert_eq!(mapped.mapped.status, status);
    }
}

/// A healthy first connection: one dial, one call, no redial.
#[tokio::test]
async fn healthy_call_does_not_redial() {
    let (r, dials, closes, _) = reconnecting(1); // dial #0 → ok
    let out = r
        .call("characters.ownerOf", None, b"{}", RetryMode::OnceAfterReconnect)
        .await
        .unwrap();
    assert_eq!(out, b"ok");
    assert_eq!(dials.load(Ordering::SeqCst), 1, "must not redial a healthy conn");
    assert_eq!(closes.load(Ordering::SeqCst), 0);
}

/// A dead first connection heals on the SINGLE retry: the first call fails, the
/// conn is reset (closed) and re-dialed, and the retry succeeds — exactly two dials.
#[tokio::test]
async fn redials_once_and_succeeds() {
    let (r, dials, closes, _) = reconnecting(2); // dial #0 → dead, dial #1 → ok
    let out = r
        .call("characters.ownerOf", None, b"{}", RetryMode::OnceAfterReconnect)
        .await
        .unwrap();
    assert_eq!(out, b"ok");
    assert_eq!(dials.load(Ordering::SeqCst), 2, "exactly one reconnect");
    assert_eq!(closes.load(Ordering::SeqCst), 1, "the dead conn was closed on reset");
}

/// A persistently dead peer: the first call fails, one reconnect is attempted, the
/// retry also fails — the error propagates and there is NO third dial. BOTH dead
/// conns are reset (closes == 2): a dead c2 must not stay cached for the next request.
#[tokio::test]
async fn gives_up_after_one_retry() {
    let (r, dials, closes, _) = reconnecting(usize::MAX); // every conn dead
    let err = r
        .call("characters.ownerOf", None, b"{}", RetryMode::OnceAfterReconnect)
        .await
        .unwrap_err();
    assert_eq!(err.status, opsapi::Status::Unavailable);
    assert_eq!(dials.load(Ordering::SeqCst), 2, "one initial dial + one retry, no more");
    assert_eq!(closes.load(Ordering::SeqCst), 2, "BOTH dead conns were closed (c2 too)");
}

/// Peer-answer provenance preserves the shared connection regardless of mapped status:
/// `Remote` maps to Unavailable while `UnknownMethod` maps to NotFound, but neither may
/// reset or replay in either retry mode.
#[tokio::test]
async fn peer_answers_do_not_reset_or_replay() {
    for status in [opsapi::Status::Unavailable, opsapi::Status::NotFound] {
        for mode in [RetryMode::Never, RetryMode::OnceAfterReconnect] {
            let (r, dials, closes, calls) = reconnecting_failing_with(
                usize::MAX,
                FakeFailure {
                    status,
                    provenance: FailureProvenance::PeerAnswer,
                },
            );
            let err = r
                .call("characters.ownerOf", None, b"{}", mode)
                .await
                .unwrap_err();
            assert_eq!(err.status, status, "mapped peer answer returned ({mode:?})");
            assert_eq!(dials.load(Ordering::SeqCst), 1, "no peer-answer redial ({mode:?})");
            assert_eq!(closes.load(Ordering::SeqCst), 0, "peer answer keeps conn ({mode:?})");
            assert_eq!(calls.load(Ordering::SeqCst), 1, "no peer-answer replay ({mode:?})");
        }
    }
}

/// Stream-local provenance also preserves the connection and never replays. Use
/// `Internal` deliberately: status is independent from provenance in both directions.
#[tokio::test]
async fn stream_local_failures_do_not_reset_or_replay() {
    for mode in [RetryMode::Never, RetryMode::OnceAfterReconnect] {
        let (r, dials, closes, calls) = reconnecting_failing_with(
            usize::MAX,
            FakeFailure {
                status: opsapi::Status::Internal,
                provenance: FailureProvenance::StreamLocal,
            },
        );
        let err = r
            .call("characters.create", None, b"{}", mode)
            .await
            .unwrap_err();
        assert_eq!(err.status, opsapi::Status::Internal);
        assert_eq!(dials.load(Ordering::SeqCst), 1, "no stream-local redial ({mode:?})");
        assert_eq!(closes.load(Ordering::SeqCst), 0, "stream-local keeps conn ({mode:?})");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "no stream-local replay ({mode:?})");
    }
}

/// `close` drops and closes the cached connection.
#[tokio::test]
async fn close_closes_cached_conn() {
    let (r, _dials, closes, _) = reconnecting(1);
    r.call("characters.ownerOf", None, b"{}", RetryMode::Never)
        .await
        .unwrap(); // caches a conn
    r.close().await;
    assert_eq!(closes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn unsafe_failure_resets_without_replaying_and_next_request_redials() {
    let (r, dials, closes, calls) = reconnecting(2);
    let err = r
        .call("characters.create", None, b"{}", RetryMode::Never)
        .await
        .unwrap_err();
    assert_eq!(err.status, opsapi::Status::Unavailable);
    assert_eq!(dials.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "unsafe call must not replay");
    assert_eq!(closes.load(Ordering::SeqCst), 1, "failed connection is still reset");

    let out = r
        .call("characters.create", None, b"{}", RetryMode::Never)
        .await
        .unwrap();
    assert_eq!(out, b"ok");
    assert_eq!(dials.load(Ordering::SeqCst), 2, "next independent request redials");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

/// A fatal first attempt triggers the one replay. If c2 then reports a stream-local
/// failure or peer answer, it stays cached; a following request reuses it without a
/// third dial. Statuses are deliberately varied to prove provenance is authoritative.
#[tokio::test]
async fn nonfatal_second_attempt_keeps_fresh_connection_cached() {
    for second in [
        FakeFailure {
            status: opsapi::Status::Internal,
            provenance: FailureProvenance::StreamLocal,
        },
        FakeFailure {
            status: opsapi::Status::NotFound,
            provenance: FailureProvenance::PeerAnswer,
        },
    ] {
        let dials = Arc::new(AtomicUsize::new(0));
        let closes = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let r = Reconnecting::new(TwoFailureDialer {
            dials: dials.clone(),
            closes: closes.clone(),
            calls: calls.clone(),
            first: FakeFailure {
                status: opsapi::Status::Unavailable,
                provenance: FailureProvenance::ConnectionFatal,
            },
            second,
        });
        let err = r
            .call("characters.ownerOf", None, b"{}", RetryMode::OnceAfterReconnect)
            .await
            .unwrap_err();
        assert_eq!(err.status, second.status);
        assert_eq!(dials.load(Ordering::SeqCst), 2, "initial dial plus one reconnect");
        assert_eq!(closes.load(Ordering::SeqCst), 1, "only fatal c1 closes");

        let again = r
            .call("characters.ownerOf", None, b"{}", RetryMode::Never)
            .await
            .unwrap_err();
        assert_eq!(again.status, second.status);
        assert_eq!(dials.load(Ordering::SeqCst), 2, "following call reuses c2");
        assert_eq!(closes.load(Ordering::SeqCst), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }
}

#[tokio::test]
async fn stream_local_failure_preserves_concurrent_call_and_cached_connection() {
    let dials = Arc::new(AtomicUsize::new(0));
    let closes = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let parked_signal = Arc::new(tokio::sync::Semaphore::new(0));
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let conn = Arc::new(CoordinatedConn {
        closes: closes.clone(),
        calls: calls.clone(),
        parked: parked_signal.clone(),
        release: release.clone(),
    });
    let reconnecting = Arc::new(Reconnecting::new(CoordinatedDialer {
        dials: dials.clone(),
        conn,
    }));

    let parked = tokio::spawn({
        let reconnecting = reconnecting.clone();
        async move { reconnecting.call("park", None, b"{}", RetryMode::Never).await }
    });
    parked_signal
        .acquire()
        .await
        .expect("parked signal semaphore stays open")
        .forget();

    let failure = reconnecting
        .call(
            "stream-local",
            None,
            b"{}",
            RetryMode::OnceAfterReconnect,
        )
        .await
        .unwrap_err();
    assert_eq!(failure.status, opsapi::Status::Unavailable);
    assert_eq!(dials.load(Ordering::SeqCst), 1);
    assert_eq!(closes.load(Ordering::SeqCst), 0);

    release.add_permits(1);
    assert_eq!(parked.await.unwrap().unwrap(), b"parked-ok");
    assert_eq!(
        reconnecting
            .call("after", None, b"{}", RetryMode::Never)
            .await
            .unwrap(),
        b"ok"
    );
    assert_eq!(dials.load(Ordering::SeqCst), 1, "follow-up reuses shared connection");
    assert_eq!(closes.load(Ordering::SeqCst), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

// ---- A5: dial-time re-resolution via the resolver seam -------------------
//
// The property the design leans on: a `Stub`/`Reconnecting` picks up a MOVED peer on
// reconnect WITHOUT a consumer restart, because the address is re-resolved inside
// `EdgeDialer::dial` on every dial (frozen-string code could not do this). Proven at
// two levels: the real `EdgeDialer` re-invokes its resolver per dial, and `Reconnecting`
// drives a fresh resolve after a connection-fatal reset.

/// The REAL `EdgeDialer` re-resolves on EVERY dial: a resolver returning a different
/// (unparseable) address each call makes each dial's error name the CURRENT address —
/// a frozen string would name the same one both times. No network: parse fails before
/// any edge dial.
#[tokio::test]
async fn edge_dialer_reresolves_the_address_on_each_dial() {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let resolver: PeerResolver = Arc::new(move || {
        let n = seen.fetch_add(1, Ordering::SeqCst);
        let addr = if n == 0 { "addr-ONE-unparseable" } else { "addr-TWO-unparseable" }.to_string();
        Box::pin(async move { Ok(addr) })
    });
    let dialer = EdgeDialer { resolve: resolver };

    // `Arc<dyn Conn>` is not `Debug`, so pattern-match rather than `unwrap_err`.
    let Err(e1) = dialer.dial().await else { panic!("unparseable addr must not dial") };
    assert_eq!(e1.status, opsapi::Status::Unavailable);
    assert!(e1.to_string().contains("addr-ONE-unparseable"), "first dial names A: {e1}");

    let Err(e2) = dialer.dial().await else { panic!("unparseable addr must not dial") };
    assert!(e2.to_string().contains("addr-TWO-unparseable"), "second dial names B: {e2}");
    assert_eq!(calls.load(Ordering::SeqCst), 2, "resolver invoked once per dial");
}

/// A resolver ERROR (unresolvable peer) is mapped to `Unavailable` (503) by the dialer —
/// the same class as a bad address, so a consumer sees "peer not there", not a panic.
#[tokio::test]
async fn edge_dialer_maps_resolver_error_to_unavailable() {
    let resolver: PeerResolver =
        Arc::new(|| Box::pin(async { Err("agent said no".to_string()) }));
    let dialer = EdgeDialer { resolve: resolver };
    let Err(err) = dialer.dial().await else { panic!("resolver error must not dial") };
    assert_eq!(err.status, opsapi::Status::Unavailable);
    assert!(err.to_string().contains("agent said no"), "{err}");
}

/// The re-resolve-on-reconnect property, end to end through `Reconnecting`: ONE caller
/// (constructed once — no consumer restart), a resolver returning addr A then addr B,
/// and a forced connection-fatal reset between them. The retry re-dials, the dialer
/// re-resolves, and the SECOND dial targets B. A pre-A5 frozen-string dialer would have
/// dialed A twice.
#[tokio::test]
async fn reconnecting_reresolves_to_the_new_address_after_reset() {
    let flip = Arc::new(AtomicUsize::new(0));
    let seen = flip.clone();
    let resolver: PeerResolver = Arc::new(move || {
        let n = seen.fetch_add(1, Ordering::SeqCst);
        let addr = if n == 0 { "10.0.0.1:1" } else { "10.0.0.2:2" }.to_string();
        Box::pin(async move { Ok(addr) })
    });
    let dialed = Arc::new(StdMutex::new(Vec::new()));
    let r = Reconnecting::new(ResolvingFakeDialer {
        resolve: resolver,
        dialed: dialed.clone(),
        dials: Arc::new(AtomicUsize::new(0)),
        closes: Arc::new(AtomicUsize::new(0)),
        calls: Arc::new(AtomicUsize::new(0)),
        heal_after: 2, // dial #0 fatal → reset → dial #1 ok
    });

    let out = r
        .call("characters.ownerOf", None, b"{}", RetryMode::OnceAfterReconnect)
        .await
        .unwrap();
    assert_eq!(out, b"ok");
    assert_eq!(
        *dialed.lock().unwrap(),
        vec!["10.0.0.1:1".to_string(), "10.0.0.2:2".to_string()],
        "reset re-dialed AND re-resolved to B — the same caller, no restart"
    );
}

/// The standalone constant resolver: a fixed address is returned unchanged on every
/// call — no re-resolution, byte-identical to the pre-A5 frozen string.
#[tokio::test]
async fn constant_resolver_returns_the_same_addr_each_call() {
    let r = constant_resolver("127.0.0.1:9000".to_string());
    assert_eq!(r().await.unwrap(), "127.0.0.1:9000");
    assert_eq!(r().await.unwrap(), "127.0.0.1:9000");
}

/// `init` contributes the peer address to `PEER_SLOT` as a SINGLE-ELEMENT SET (the A5
/// shape C2/D2 extend): the boot snapshot the gateway route table reads.
#[test]
fn init_contributes_peer_addr_as_single_element_set() {
    let ctx = Context::new();
    let stub = Stub::new("fake", "127.0.0.1:9000", vec![Box::new(|_ctx, _caller| {})]);
    stub.init(&ctx).unwrap();
    let peers: Vec<opsapi::PeerAddr> = ctx.contributions(opsapi::PEER_SLOT);
    let found = peers
        .iter()
        .find(|p| p.provider == "fake")
        .expect("peer address contributed to PEER_SLOT");
    assert_eq!(found.addrs, vec!["127.0.0.1:9000".to_string()]);
}
