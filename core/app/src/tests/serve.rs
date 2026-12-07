use super::super::*;
use super::support::*;

// ============================================================================
// Whole-request inbound HTTP timeout (round 4, finding 3): `run` wraps the served
// router in the `request_timeout` middleware (default 30s, `0` disables) that
// emits 408 on elapse (a gRPC request: trailers-only UNAVAILABLE). Exercised through the REAL plain-HTTP boot path (`run`,
// DB-less) with a route-mounting module — the same branch every process serves on.
// ============================================================================

/// A short-configured timeout trips the slow handler (408) but leaves a fast request
/// untouched (200) — proving `run` applied the layer on the plain-HTTP branch.
#[tokio::test(flavor = "multi_thread")]
async fn run_http_request_timeout_408s_slow_handler_but_not_fast() {
    let port = free_port();
    let mut cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None)
        .without_db();
    cfg.listen_addr = format!("127.0.0.1:{port}");
    cfg.http_request_timeout = Some(std::time::Duration::from_millis(150));

    // Driven via `select!` on this task, not `tokio::spawn` — see
    // `run_with_tls_files_serves_https` for why (no `Send` proof of `run`'s
    // generator required or wanted; select-drop replaces the old `abort()`).
    tokio::select! {
        res = run(cfg, vec![Box::new(SlowRoutes { slow_ms: 5000 })], None, None) => {
            panic!("server exited early: {res:?}")
        }
        _ = async {
            let client = reqwest::Client::new();

            // A fast request is unaffected by the layer.
            let fast = get_when_up(&client, &format!("http://127.0.0.1:{port}/fast")).await;
            assert_eq!(fast.status(), reqwest::StatusCode::OK);
            assert_eq!(fast.text().await.unwrap(), "fast");

            // The slow handler exceeds the 150ms budget → 408 Request Timeout
            // (deliberately 408, not 504 — see the layer-site comment in `run`).
            let slow = client
                .get(format!("http://127.0.0.1:{port}/slow"))
                .send()
                .await
                .expect("slow request");
            assert_eq!(slow.status(), reqwest::StatusCode::REQUEST_TIMEOUT);
        } => {}
    }
}

/// `http_request_timeout = None` (env `HTTP_REQUEST_TIMEOUT_MS=0`) drops the layer:
/// a slow handler runs to completion with 200.
#[tokio::test(flavor = "multi_thread")]
async fn run_http_request_timeout_zero_disables_the_layer() {
    let port = free_port();
    let mut cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None)
        .without_db();
    cfg.listen_addr = format!("127.0.0.1:{port}");
    cfg.http_request_timeout = None; // the `0` disables-case

    // Driven via `select!` on this task, not `tokio::spawn` — see
    // `run_with_tls_files_serves_https` for why.
    tokio::select! {
        res = run(cfg, vec![Box::new(SlowRoutes { slow_ms: 300 })], None, None) => {
            panic!("server exited early: {res:?}")
        }
        _ = async {
            let client = reqwest::Client::new();

            // With no layer, the 300ms handler completes instead of being timed out.
            let slow = get_when_up(&client, &format!("http://127.0.0.1:{port}/slow")).await;
            assert_eq!(slow.status(), reqwest::StatusCode::OK);
            assert_eq!(slow.text().await.unwrap(), "slow");
        } => {}
    }
}

/// A gRPC request the timeout cuts gets a trailers-only UNAVAILABLE (HTTP 200,
/// `grpc-status: 14`) instead of the 408 a gRPC client would map to UNKNOWN; every
/// `application/grpc*` content type counts, and a plain request still gets 408.
#[tokio::test(flavor = "multi_thread")]
async fn run_http_request_timeout_answers_grpc_with_unavailable() {
    let port = free_port();
    let mut cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None)
        .without_db();
    cfg.listen_addr = format!("127.0.0.1:{port}");
    cfg.http_request_timeout = Some(std::time::Duration::from_millis(150));

    // Driven via `select!` on this task, not `tokio::spawn` — see
    // `run_with_tls_files_serves_https` for why.
    tokio::select! {
        res = run(cfg, vec![Box::new(SlowRoutes { slow_ms: 5000 })], None, None) => {
            panic!("server exited early: {res:?}")
        }
        _ = async {
            let client = reqwest::Client::new();
            let _ = get_when_up(&client, &format!("http://127.0.0.1:{port}/fast")).await;

            for content_type in ["application/grpc", "application/grpc+proto"] {
                let resp = client
                    .get(format!("http://127.0.0.1:{port}/slow"))
                    .header("content-type", content_type)
                    .send()
                    .await
                    .expect("grpc request");
                assert_eq!(resp.status(), reqwest::StatusCode::OK, "{content_type}");
                let headers = resp.headers();
                assert_eq!(headers.get("grpc-status").unwrap(), "14", "{content_type}");
                assert_eq!(headers.get("content-type").unwrap(), "application/grpc");
                assert!(headers.get("grpc-message").is_some(), "{content_type}");
                assert!(resp.bytes().await.unwrap().is_empty(), "trailers-only: no body");
            }

            let plain = client
                .get(format!("http://127.0.0.1:{port}/slow"))
                .header("content-type", "application/json")
                .send()
                .await
                .expect("plain request");
            assert_eq!(plain.status(), reqwest::StatusCode::REQUEST_TIMEOUT);
            assert!(plain.headers().get("grpc-status").is_none());
        } => {}
    }
}

// ============================================================================
// Plain-HTTP graceful drain owns its connection tasks (Step 8). `serve_http` (the
// exact branch `run` dispatches to for a non-TLS process) serves through
// axum-server's `Handle` — each connection task owns its hyper future and a
// grace-expiry abort DROPS it in place (true cancellation), NOT the detached-task
// leak `axum::serve` produced. Driven directly with the same watch signal `run`
// wires (like `serve_https_files_serves_router_and_drains_on_signal`), so the test
// SYNCHRONIZES on the handler actually running rather than sleeping past a race —
// the old `axum::serve` code would FALSE-PASS a sleep-only test because the outer
// select! returned before the detached handler resumed.
// ============================================================================

/// The negative path the fix closes: a handler stuck well past the drain grace must
/// be CANCELLED at grace expiry — its future dropped in place — and must therefore
/// never wake to run its post-sleep body. On the old detached-task code the abandoned
/// handler would resume after `serve` had already returned (teardown underway) and set
/// both flags; post-fix it stays false because the future was dropped.
#[tokio::test(flavor = "multi_thread")]
async fn serve_http_cancels_hung_handler_at_grace_and_never_wakes_it() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    // Signalled the instant the handler starts executing (synchronize, don't sleep).
    let entered = Arc::new(tokio::sync::Notify::new());
    // Set once `serve_http` returns — i.e. ordered teardown is beginning; a handler that
    // wakes AFTER this and reads it is exactly the abandoned-task defect.
    let stopped = Arc::new(AtomicBool::new(false));
    // The handler's post-sleep effects — must stay false (handler cancelled, never woke).
    let handler_finished = Arc::new(AtomicBool::new(false));
    let touched_after_stop = Arc::new(AtomicBool::new(false));

    let (e, st, hf, tas) = (
        entered.clone(),
        stopped.clone(),
        handler_finished.clone(),
        touched_after_stop.clone(),
    );
    let router = axum::Router::new().route(
        "/hang",
        get(move || {
            let (e, st, hf, tas) = (e.clone(), st.clone(), hf.clone(), tas.clone());
            async move {
                e.notify_one();
                // Sleeps WELL past the drain grace below; on the fixed path the enclosing
                // future is dropped before this resolves.
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                // Only reachable if the handler was NOT cancelled — records whether it woke
                // after teardown had begun.
                tas.store(st.load(Ordering::SeqCst), Ordering::SeqCst);
                hf.store(true, Ordering::SeqCst);
                "done"
            }
        }),
    );

    let port = free_port();
    let bind = format!("127.0.0.1:{port}");
    let grace = std::time::Duration::from_millis(300);
    let (sig_tx, sig_rx) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(async move { serve_http(&bind, router, grace, sig_rx).await });

    // Fire the request that hangs inside the handler (own task; we never expect a body).
    let hang = tokio::spawn(async move {
        let client = reqwest::Client::new();
        let _ = client
            .get(format!("http://127.0.0.1:{port}/hang"))
            .timeout(std::time::Duration::from_secs(30))
            .send()
            .await;
    });

    // SYNCHRONIZE: wait until the handler is actually running, not a blind sleep.
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .expect("handler never entered");

    // Flip the shutdown signal; `serve_http` must return within ~grace (drain then abort),
    // NOT wait for the 2s handler.
    sig_tx.send(true).unwrap();
    let served = tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .expect("serve_http must return within the drain grace, not hang on the handler")
        .expect("serve task panicked");
    served.expect("serve_http returned an error");

    // Teardown has begun.
    stopped.store(true, Ordering::SeqCst);

    // Wait comfortably past the handler's own 2s sleep: on the OLD detached-task code the
    // abandoned handler WOULD wake by now and set both flags. Post-fix its future was
    // dropped at grace, so it never resumes.
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    assert!(
        !handler_finished.load(Ordering::SeqCst),
        "hung handler must be cancelled at grace, not run to completion after teardown"
    );
    assert!(
        !touched_after_stop.load(Ordering::SeqCst),
        "cancelled handler must not touch state after teardown began"
    );

    hang.abort();
}

/// The graceful half of the same ordering: a request already in flight when the signal
/// fires that finishes WITHIN the grace must complete successfully (drain first, abort
/// only on grace expiry) — proving the fix drains gracefully and does not hard-kill
/// live connections the instant the signal arrives.
#[tokio::test(flavor = "multi_thread")]
async fn serve_http_completes_in_flight_request_within_grace() {
    let entered = std::sync::Arc::new(tokio::sync::Notify::new());
    let e = entered.clone();
    let router = axum::Router::new().route(
        "/drain",
        get(move || {
            let e = e.clone();
            async move {
                e.notify_one();
                // Finishes well WITHIN the 2s grace below.
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                "drained"
            }
        }),
    );

    let port = free_port();
    let bind = format!("127.0.0.1:{port}");
    let grace = std::time::Duration::from_secs(2);
    let (sig_tx, sig_rx) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(async move { serve_http(&bind, router, grace, sig_rx).await });

    let resp = tokio::spawn(async move {
        reqwest::Client::new()
            .get(format!("http://127.0.0.1:{port}/drain"))
            .send()
            .await
    });

    // SYNCHRONIZE on the handler running, then flip shutdown WHILE it is in flight.
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .expect("handler never entered");
    sig_tx.send(true).unwrap();

    // The in-flight request must still get its response during the graceful drain.
    let resp = tokio::time::timeout(std::time::Duration::from_secs(5), resp)
        .await
        .expect("in-flight request hung")
        .expect("request task panicked")
        .expect("request errored");
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    assert_eq!(resp.text().await.unwrap(), "drained");

    let served = tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .expect("serve_http must return after the drain")
        .expect("serve task panicked");
    served.expect("serve_http returned an error");
}


// ============================================================================
// Step 9a — the WebSocket upgrade OUTLIVES the HTTP layer stack. The push hub's one
// load-bearing premise: the request timeout (and every layer around it) bounds
// request-received → response-STARTED, so the `101` resolves the timed service future
// and the upgraded socket lives on OUTSIDE it. `modules/gateway`'s suite cannot see
// this — its `oneshot` requests carry no `hyper::upgrade::OnUpgrade` extension, so no
// upgrade happens there at all — and a hand-built router with its own timeout layer
// would prove a replica of the stack, not the stack. So this boots the real `run` on a
// bound listener, with the SAME assembly a front process serves: the per-IP rate
// limiter, the timeout layer, and a contributed `LAYER_SLOT` layer (`metrics`).
// ============================================================================

/// The claim, both halves on ONE booted router:
///
/// 1. a WebSocket route mounted through the real `run` path upgrades (`101`) and its
///    socket still exchanges frames FAR past `http_request_timeout` — the timeout
///    bounds response-start, not the upgraded connection;
/// 2. an ordinary slow route on that SAME router still gets its `408` — so the layer
///    is provably present and armed. Without (2) a regression that deleted the timeout
///    layer outright would make (1) pass vacuously.
#[tokio::test(flavor = "multi_thread")]
async fn run_websocket_upgrade_outlives_the_request_timeout_layer() {
    let port = free_port();
    let timeout = std::time::Duration::from_millis(300);
    let mut cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None)
        .without_db()
        // The front-door shape: an always-on per-IP limiter (set high enough that this
        // test never trips it) wraps the surface UNDER the timeout layer.
        .with_rate_limit_default(1000.0, 2000);
    cfg.listen_addr = format!("127.0.0.1:{port}");
    cfg.http_request_timeout = Some(timeout);

    // Driven via `select!` on this task, not `tokio::spawn` — see
    // `run_with_tls_files_serves_https` for why.
    tokio::select! {
        res = run(
            cfg,
            vec![
                // Contributes the recording layer to `httpmw::LAYER_SLOT`, so the
                // upgrade also has to survive `apply_http_layers`, not just the timeout.
                Box::new(metrics::Metrics::new()),
                // Far past the 300ms budget, but short enough that a regression which
                // deleted the layer fails the 408 assertion in seconds, not a minute.
                Box::new(UpgradeAndSlowRoutes { slow_ms: 5_000 }),
            ],
            None,
            None,
        ) => panic!("server exited early: {res:?}"),
        _ = async {
            let client = reqwest::Client::new();
            let up = get_when_up(&client, &format!("http://127.0.0.1:{port}/healthz")).await;
            assert_eq!(up.status(), reqwest::StatusCode::OK);

            let (mut ws, resp) =
                tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/ws-echo"))
                    .await
                    .expect("websocket upgrade through the real run assembly");
            let upgraded_at = std::time::Instant::now();
            assert_eq!(resp.status().as_u16(), 101, "upgrade must be a 101");

            // Alive immediately after the handshake — the baseline the later frame is
            // compared against.
            ws_echo_roundtrip(&mut ws, "before-the-deadline").await;

            // (2) The SAME router, an ordinary request: the layer is armed and trips at
            // 300ms with the deliberate 408 (never 504 — see the layer-site comment in
            // `run`). The handler sleeps 60s, so this can only be the layer answering.
            let slow = client
                .get(format!("http://127.0.0.1:{port}/plain-slow"))
                .send()
                .await
                .expect("slow request");
            assert_eq!(slow.status(), reqwest::StatusCode::REQUEST_TIMEOUT);

            // (1) Hold the socket well past the budget — 4x, and asserted from a real
            // `Instant` rather than assumed, so the frame below is unambiguously sent
            // after the deadline the plain request just died on.
            let past_deadline = timeout * 4;
            if let Some(rest) = past_deadline.checked_sub(upgraded_at.elapsed()) {
                tokio::time::sleep(rest).await;
            }
            assert!(
                upgraded_at.elapsed() > timeout,
                "the socket must outlive the request timeout to prove anything"
            );

            // Still a live, bidirectional socket long after response-start was bounded.
            ws_echo_roundtrip(&mut ws, "after-the-deadline").await;
        } => {}
    }
}

