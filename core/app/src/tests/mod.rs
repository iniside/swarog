use super::*;

mod config;
mod rates;
mod support;

use self::support::*;

// ============================================================================
// `select_push_sink` (push hub, Step 2): the ONE authority deciding which sink a
// process installs on `ctx.push()`. Zero/one/two are three different startup
// outcomes and the two-sink arm is otherwise reachable only by booting a fleet
// mis-wired with both a front-door sink and a backplane sender.
// ============================================================================

#[test]
fn no_contributed_push_sink_is_legal_and_installs_nothing() {
    // The common split process: it hosts neither the front door's local sink nor a
    // backplane sender, so `ctx.push().send` answers `NoSink` rather than failing boot.
    assert!(select_push_sink(Vec::new()).unwrap().is_none());
}

#[test]
fn one_contributed_push_sink_is_the_one_installed() {
    let sink = counting_sink();
    let picked = select_push_sink(vec![sink.clone()])
        .unwrap()
        .expect("a single contribution installs");
    assert!(
        Arc::ptr_eq(&picked, &sink),
        "the contributed sink itself is installed, not a substitute"
    );
}

#[test]
fn two_contributed_push_sinks_fail_startup_naming_the_count() {
    // A process resolving a target two ways has no right answer; silently picking one
    // would make the losing wiring invisible. The count is in the message so an
    // operator can tell a double-contribution from a missing one.
    let Err(err) = select_push_sink(vec![counting_sink(), counting_sink()]) else {
        panic!("two sinks must fail startup");
    };
    let msg = err.to_string();
    assert!(msg.contains('2'), "the failure names how many were contributed: {msg}");
    assert!(msg.contains("push::SINK_SLOT"), "{msg}");
}



// ============================================================================
// /readyz fold-in (Step 13): baseline DB ping + contributed ReadyChecks, 503 with a
// per-failed-check JSON body. Exercised without a DB by passing `None` for the pool.
// ============================================================================

#[tokio::test]
async fn readyz_all_green_is_200() {
    // No pool (nothing to ping) + a passing check → 200 "ok".
    let checks = vec![httpmw::ReadyCheck::new("cache", || async { Ok(()) })];
    let (status, body) =
        read_response(readyz_response(None, checks, READY_CHECK_TIMEOUT).await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "ok");
}

#[tokio::test]
async fn readyz_failure_is_503_with_named_json_body() {
    let checks = vec![
        httpmw::ReadyCheck::new("cache", || async { Ok(()) }),
        httpmw::ReadyCheck::new("downstream", || async {
            Err("peer unreachable".to_string())
        }),
    ];
    let (status, body) =
        read_response(readyz_response(None, checks, READY_CHECK_TIMEOUT).await).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    // The body maps the FAILED check's name to its error; the passing one is absent.
    assert_eq!(body, r#"{"downstream":"peer unreachable"}"#);
}

#[tokio::test]
async fn readyz_hung_check_times_out_fast_as_503() {
    // A check that never resolves must not hang /readyz forever — a short bound (instead
    // of the real 2s READY_CHECK_TIMEOUT) keeps this test fast while still exercising the
    // Elapsed → named-failure path.
    let bound = std::time::Duration::from_millis(50);
    let checks = vec![httpmw::ReadyCheck::new("hang", || {
        std::future::pending::<Result<(), String>>()
    })];
    let (status, body) = read_response(readyz_response(None, checks, bound).await).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body, format!(r#"{{"hang":"timed out after {bound:?}"}}"#));
}

#[tokio::test]
async fn readiness_snapshot_freezes_membership_but_keeps_checks_live() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let ctx = Context::new();
    let healthy = Arc::new(AtomicBool::new(false));
    let observed = healthy.clone();
    ctx.contribute(
        httpmw::READINESS_SLOT,
        httpmw::ReadyCheck::new("live", move || {
            let observed = observed.clone();
            async move {
                observed
                    .load(Ordering::SeqCst)
                    .then_some(())
                    .ok_or_else(|| "not ready".to_string())
            }
        }),
    );

    let snapshot = snapshot_readiness_checks(&ctx);
    ctx.contribute(
        httpmw::READINESS_SLOT,
        httpmw::ReadyCheck::new("late", || async { Ok(()) }),
    );
    assert_eq!(snapshot.len(), 1, "snapshot membership must stay fixed");
    assert_eq!(snapshot[0].name(), "live");

    assert_eq!(snapshot[0].run().await.unwrap_err(), "not ready");
    healthy.store(true, Ordering::SeqCst);
    snapshot[0].run().await.unwrap();
}

// ============================================================================
// The startup unwind (security-review hardening Step 3): `ordered_teardown` is the
// ONE teardown sequence for graceful shutdown and every startup-failure path. The
// double-stop rule: `app` is passed only when `App::start` succeeded — after an
// `App::start` failure the started prefix was already stopped inside `App::start`,
// so the unwind must NOT call `App::stop` (it would stop never-started modules).
// ============================================================================

#[tokio::test]
async fn ordered_teardown_skips_module_stop_when_modules_never_started() {
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut app = App::new(std::sync::Arc::new(Context::new()));
    app.add(Box::new(StopRec { log: log.clone() }));
    app.build().unwrap();
    let ctx = app.context().clone();

    // No listeners, no planes, modules never started (`app` omitted) — e.g. a
    // migrate failure or an `App::start` Err: bus close still runs, module stop
    // does NOT.
    ordered_teardown(None, None, std::time::Duration::from_millis(100), &mut None, &mut None, &ctx, None).await;
    assert!(log.lock().unwrap().is_empty(), "stop must not run: {log:?}");
}

#[tokio::test]
async fn ordered_teardown_stops_modules_after_a_successful_start() {
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut app = App::new(std::sync::Arc::new(Context::new()));
    app.add(Box::new(StopRec { log: log.clone() }));
    app.build().unwrap();
    app.start().await.unwrap();
    let ctx = app.context().clone();

    // Modules started → `app` is passed → `App::stop` runs (last, after bus close).
    ordered_teardown(None, None, std::time::Duration::from_millis(100), &mut None, &mut None, &ctx, Some(&app)).await;
    assert_eq!(*log.lock().unwrap(), vec!["stop:stoprec"]);
}

// ============================================================================
// Boot-sequence hardening: the panic-capable, non-I/O finalization (edge/player
// registration application + the `/healthz`+`/readyz` router build) runs BEFORE
// migrate/start, so a duplicate-registration PANIC — the documented loud boot
// failure (`edge::Server::handle` / axum `route`) — fires with NOTHING started.
// A panic UNWINDS the stack and never reaches `ordered_teardown` (that runs only
// on the `outcome` Err path), so applying these registrations post-start would let
// a collision skip graceful teardown after modules/planes were already running.
// This test pins the REORDER, not merely that a panic happens: the probe's `start`
// flips `started`, and the collision must fire with it STILL false — before the
// reorder `app.start()` ran first, so it would be `true`.
// ============================================================================

/// DB-less boot: the `/readyz` collision must PANIC during finalization BEFORE the
/// probe's `start` runs, proving the finalization was reordered ahead of start.
#[tokio::test]
async fn finalization_panics_before_module_start_on_route_collision() {
    use futures::FutureExt;
    use std::sync::atomic::Ordering;

    let started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None)
        .without_db();

    // The panic is EXPECTED — silence the default hook's stderr noise for this test.
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let outcome = std::panic::AssertUnwindSafe(run(
        cfg,
        vec![Box::new(ReadyzCollider {
            started: started.clone(),
        })],
        None,
        None,
    ))
    .catch_unwind()
    .await;
    std::panic::set_hook(prev);

    // The `/readyz` collision PANICS (the loud boot-failure convention) …
    assert!(
        outcome.is_err(),
        "expected a panic on the /readyz route collision, got: {outcome:?}"
    );
    // … and it fires with `modules_started == false`: the probe's `start` never ran.
    // Before the reorder, `app.start()` ran first and this flag would be `true`.
    assert!(
        !started.load(Ordering::SeqCst),
        "finalization panic must fire BEFORE module start (start ran → reorder regressed)"
    );
}

#[test]
fn to_bind_addr_expands_colon_port() {
    assert_eq!(to_bind_addr(":9000"), "0.0.0.0:9000");
    assert_eq!(to_bind_addr("127.0.0.1:9000"), "127.0.0.1:9000");
}

#[test]
fn normalize_addr_passes_host_port_through_and_prefixes_bare_port() {
    assert_eq!(normalize_addr("127.0.0.1:9000"), "127.0.0.1:9000");
    assert_eq!(normalize_addr("[::1]:9000"), "[::1]:9000");
    assert_eq!(normalize_addr(":9000"), ":9000");
    assert_eq!(normalize_addr("9000"), ":9000");
    assert_eq!(normalize_addr("  "), DEFAULT_LISTEN_ADDR);
    assert_eq!(normalize_addr(" 127.0.0.1:9000 "), "127.0.0.1:9000");
    let bind = to_bind_addr(&normalize_addr("127.0.0.1:9000"));
    assert!(
        bind.parse::<std::net::SocketAddr>().is_ok(),
        "normalized host:port must be a bindable SocketAddr, got {bind:?}"
    );
}

// ============================================================================
// Native TLS front (admin hardening Step 4): `Config::with_tls` plumbing + the
// files-mode TLS branch served for real — rcgen-minted localhost cert, reqwest
// (rustls/ring, the same provider stack) trusting it, and the SAME watch-signal
// graceful shutdown contract as the plain branch. ACME is not E2E-testable locally
// (needs a public domain); its config parsing is unit-tested in cmd/gateway-svc.
// ============================================================================

#[test]
fn with_tls_sets_the_front_and_default_is_off() {
    let cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None);
    assert_eq!(cfg.tls, TlsFronts::default(), "TLS is opt-in; every existing process stays plain");

    let front = TlsFront::Files {
        cert: std::path::PathBuf::from("c.pem"),
        key: std::path::PathBuf::from("k.pem"),
    };
    let cfg = cfg.without_db().with_tls(TlsFronts { https: Some(front.clone()), player_files: None });
    assert_eq!(cfg.tls.https, Some(front));
    // The other builder opt-outs survive alongside it.
    assert_eq!(cfg.database_url, None);
    assert_eq!(cfg.with_tls(TlsFronts::default()).tls, TlsFronts::default());
}

/// The TLS serve path end-to-end: `serve_https` (the exact branch `run` dispatches
/// to) serves the router over HTTPS from PEM files, and flipping the SAME watch
/// signal `run` wires drains and returns `Ok` within the grace bound.
#[tokio::test(flavor = "multi_thread")]
async fn serve_https_files_serves_router_and_drains_on_signal() {
    // Mirror production: the front-door main pins the ring provider (idempotent).
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (cert, key, cert_pem) = mint_localhost_cert("direct");
    let port = free_port();
    let bind = format!("127.0.0.1:{port}");

    let router = axum::Router::new().route("/hello", get(|| async { "tls ok" }));
    let (sig_tx, sig_rx) = tokio::sync::watch::channel(false);
    let (front, _) = resolve_https_tls(Some(&TlsFront::Files { cert, key })).unwrap();
    let front = front.expect("files mode resolves an HTTPS front");
    let server = tokio::spawn(async move {
        serve_https(
            front,
            &bind,
            router,
            std::time::Duration::from_secs(2),
            sig_rx,
        )
        .await
    });

    let client = tls_client(&cert_pem);
    let resp = get_when_up(&client, &format!("https://127.0.0.1:{port}/hello")).await;
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    assert_eq!(resp.text().await.unwrap(), "tls ok");
    drop(client); // close the pooled keep-alive connection so the drain is instant

    // Graceful shutdown: the same signal `run` sends on Ctrl-C/SIGTERM.
    sig_tx.send(true).unwrap();
    let served = tokio::time::timeout(std::time::Duration::from_secs(10), server)
        .await
        .expect("drain-bounded shutdown must not hang")
        .expect("serve task panicked");
    served.expect("serve_https returned an error");
}

/// The wiring through the REAL boot path: `app::run` with `with_tls(Files)` on an
/// ephemeral port serves `/healthz` over HTTPS — proving `run` dispatches the TLS
/// branch off `Config.tls` (DB-less, empty module set; `run` only returns on a
/// process signal, so it is DRIVEN via `select!` on this test's own task — never
/// `tokio::spawn`ed, which would demand a generally-`Send` proof of `run`'s giant
/// generator that rustc cannot make and production never needs (every `cmd/*`
/// main just `.await`s it). The `select!` arm dropping `run`'s future when the
/// probe body finishes replaces the old task-`abort()`.)
#[tokio::test(flavor = "multi_thread")]
async fn run_with_tls_files_serves_https() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (cert, key, cert_pem) = mint_localhost_cert("run");
    let port = free_port();

    let mut cfg =
        Config::from_values(None, None, None, None, None, None, None, None, None, None).without_db();
    cfg.listen_addr = format!("127.0.0.1:{port}");
    let cfg = cfg.with_tls(TlsFronts { https: Some(TlsFront::Files { cert, key }), player_files: None });

    tokio::select! {
        res = run(cfg, Vec::new(), None, None) => panic!("server exited early: {res:?}"),
        _ = async {
            let client = tls_client(&cert_pem);
            let resp = get_when_up(&client, &format!("https://127.0.0.1:{port}/healthz")).await;
            assert_eq!(resp.status(), reqwest::StatusCode::OK);
            assert_eq!(resp.text().await.unwrap(), "ok");
        } => {}
    }
}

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
// The EDGE_SLOT drain (Step 3): modules contribute EdgeReg unconditionally in
// init; `run` applies them only when the process has an internal edge server.
// ============================================================================

/// The edge-hosting path: everything contributed to EDGE_SLOT is applied to the
/// process's edge server, in contribution order.
#[test]
fn contributed_edge_registrations_are_applied_when_an_edge_server_exists() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let ctx = Context::new();
    let calls = Arc::new(AtomicUsize::new(0));
    for _ in 0..2 {
        let counted = calls.clone();
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |_s: &mut edge::Server| {
                counted.fetch_add(1, Ordering::SeqCst);
            }),
        );
    }

    let mut server = edge::Server::new();
    let applied = apply_edge_registrations(&ctx, &mut server);
    assert_eq!(applied, 2);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // A hypothetical re-drain double-registers nothing: each EdgeReg is one-shot.
    let applied_again = apply_edge_registrations(&ctx, &mut server);
    assert_eq!(applied_again, 2, "the slot still holds the (spent) contributions");
    assert_eq!(calls.load(Ordering::SeqCst), 2, "but no closure runs twice");
}

// ============================================================================
// The DESCRIBE_SLOT drain (routing-as-data SERVE side, D1.5b): each `#[http]` module
// contributes its own DescribeManifest; `run` registers the ONE reserved `__describe`
// op serving their CONCAT — ONCE per edge-serving process, so a process co-hosting ≥2
// `#[http]` modules never double-registers `__describe` and panics.
// ============================================================================

/// Two `#[http]` modules each contribute their manifest to `DESCRIBE_SLOT`;
/// `register_process_describe` registers the reserved `__describe` op EXACTLY ONCE (no
/// duplicate-method panic — the whole reason app aggregates DATA and registers once
/// rather than each module calling `register_describe`) and the served manifest is the
/// CONCAT of both (the whole process's HTTP surface, what a managed gateway fetches).
#[test]
fn describe_slot_registers_reserved_op_once_with_the_concat_of_all_modules() {
    let ctx = Context::new();
    // Module A (e.g. characters): two ops. Module B (e.g. match): one op.
    ctx.contribute(
        opsapi::DESCRIBE_SLOT,
        opsapi::DescribeManifest {
            ops: vec![describe_op("characters.create"), describe_op("characters.delete")],
        },
    );
    ctx.contribute(
        opsapi::DESCRIBE_SLOT,
        opsapi::DescribeManifest { ops: vec![describe_op("match.report")] },
    );

    let mut server = edge::Server::new();
    let registered = register_process_describe(&ctx, &mut server);

    // Registered EXACTLY ONCE: `__describe` appears a single time in the served set and
    // the call did not panic on a duplicate (a per-module registration WOULD panic here).
    let describe_count = server
        .methods()
        .iter()
        .filter(|m| *m == opsapi::DESCRIBE_METHOD)
        .count();
    assert_eq!(describe_count, 1, "the reserved describe op is registered exactly once");

    // The served manifest AGGREGATES both modules' ops (concat, order-preserving).
    let served: Vec<String> = registered.ops.iter().map(|o| o.method.clone()).collect();
    assert_eq!(
        served,
        vec![
            "characters.create".to_string(),
            "characters.delete".to_string(),
            "match.report".to_string()
        ],
        "the reserved op serves the WHOLE process's #[http] surface"
    );
}

/// An edge-serving process with NO `#[http]` module (a wire-only svc) still registers
/// `__describe` — once, with an empty manifest — so a managed gateway can dial it
/// uniformly and get an authoritative empty route set instead of `UnknownMethod`.
#[test]
fn describe_slot_registers_an_empty_manifest_for_a_wire_only_process() {
    let ctx = Context::new();
    let mut server = edge::Server::new();
    let registered = register_process_describe(&ctx, &mut server);
    assert!(registered.ops.is_empty(), "no #[http] contributions → empty manifest");
    assert!(
        server.methods().iter().any(|m| m == opsapi::DESCRIBE_METHOD),
        "the reserved op is still served (uniform edge surface)"
    );
}

// ============================================================================
// The LAYER_SLOT drain: modules contribute httpmw::HttpLayer in init; `run` applies
// them AFTER rate limiting so the last-contributed layer is the OUTERMOST — the metrics
// recorder wraps the limiter and records its 429s.
// ============================================================================

/// Contributions apply in CONTRIBUTION ORDER. Since `run` adds the rate-limit `.layer`
/// BEFORE this drain, and axum nests a later `.layer` OUTSIDE earlier ones, the (last)
/// contributed metrics layer ends up outermost — so a 429 the limiter issues still flows
/// through it and is recorded. This test pins the order the outer-most guarantee rests on.
#[test]
fn contributed_http_layers_apply_in_contribution_order() {
    use std::sync::{Arc, Mutex as StdMutex};

    let ctx = Context::new();
    let order = Arc::new(StdMutex::new(Vec::<u8>::new()));
    for id in [1u8, 2, 3] {
        let sink = order.clone();
        ctx.contribute(
            httpmw::LAYER_SLOT,
            httpmw::HttpLayer::new(move |r: axum::Router| {
                sink.lock().unwrap().push(id);
                r
            }),
        );
    }

    let _ = apply_http_layers(&ctx, axum::Router::new());
    assert_eq!(*order.lock().unwrap(), vec![1, 2, 3]);

    // A re-drain re-runs nothing: each HttpLayer is one-shot (the closure was taken).
    let _ = apply_http_layers(&ctx, axum::Router::new());
    assert_eq!(*order.lock().unwrap(), vec![1, 2, 3], "spent layers never re-run");
}

// ============================================================================
// Startup order (event-plane hardening Step 2.1): the invalidation plane's
// synchronous first refresh completes BEFORE durable delivery starts — a durable
// handler reading a replica-local cache must never run against a cold cache.
// Live-Postgres test through the REAL boot path (`run`).
// ============================================================================

#[tokio::test(flavor = "multi_thread")]
// Holds `RUN_ENV_LOCK` across the `run()` await: this DB-backed boot READS the real
// `INVALIDATION_*` env vars mid-flight, so it must not overlap the test that mutates
// them (`run_fails_startup_when_invalidation_poll_interval_is_zero`). Safe for the
// same reason as there: `#[tokio::test]` drives this future via `block_on` on one
// thread, so the std MutexGuard never crosses threads.
#[allow(clippy::await_holding_lock)]
async fn durable_delivery_starts_only_after_invalidation_first_refresh() {
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
    use std::sync::Arc;

    let _env_guard = RUN_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dsn = testdb::dsn();
    let Some(pool) = testdb::test_pool().await else {
        return;
    };

    fn leak(s: String) -> &'static str {
        Box::leak(s.into_boxed_str())
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let pid = std::process::id();
    let topic = leak(format!("app.startorder.{pid}-{nanos}"));
    let sub_id = leak(format!("app.startorder-sub.{pid}-{nanos}"));
    let channel = leak(format!("app_startorder_{pid}_{nanos}"));

    let refreshes = Arc::new(AtomicU32::new(0));
    let at_delivery = Arc::new(AtomicI32::new(-1));

    let mut cfg =
        Config::from_values(Some(dsn.clone()), None, None, None, None, None, None, None, None, None);
    cfg.listen_addr = format!("127.0.0.1:{}", free_port());

    let probe = OrderProbe {
        topic,
        sub_id,
        channel,
        refreshes: refreshes.clone(),
        refreshes_at_delivery: at_delivery.clone(),
    };
    // Driven via `select!` on this task, not `tokio::spawn` — see
    // `run_with_tls_files_serves_https` for why. The polling arm completing
    // drops `run`'s future (the old `abort()`), and the assertions + DB
    // cleanup below run after the server is gone, exactly as before.
    let delivered = tokio::select! {
        res = run(cfg, vec![Box::new(probe)], None, None) => {
            panic!("server exited early: {res:?}")
        }
        delivered = async {
            // First refresh sleeps 2s, delivery polls at a 1s floor and frontier
            // eligibility can lag behind unrelated transactions — poll generously.
            for _ in 0..300 {
                if at_delivery.load(Ordering::SeqCst) >= 0 {
                    return true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            false
        } => delivered,
    };
    assert!(delivered, "the probe event was never delivered");
    assert!(
        at_delivery.load(Ordering::SeqCst) >= 1,
        "durable delivery ran before the invalidation plane's first refresh completed"
    );

    let _ = sqlx::query("DELETE FROM asyncevents.events WHERE topic = $1")
        .bind(topic)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM asyncevents.subscriptions WHERE subscription_id = $1")
        .bind(sub_id)
        .execute(&pool)
        .await;
}

/// The monolith path: `run` never drains the slot (no edge server), so a
/// contributed registration is silently skipped — no effect, no error.
#[test]
fn contributed_edge_registrations_are_silently_skipped_without_an_edge_server() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let ctx = Context::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    ctx.contribute(
        edge::EDGE_SLOT,
        edge::EdgeReg::new(move |_s: &mut edge::Server| {
            counted.fetch_add(1, Ordering::SeqCst);
        }),
    );

    // The monolith simply never calls apply_edge_registrations. Dropping the
    // context (and with it the unapplied closure) is the whole story.
    drop(ctx);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn retention_readiness_message_preserves_plane_threshold_precision() {
    assert_eq!(
        retention_stall_message(std::time::Duration::from_millis(1500)),
        "asyncevents retention sweep has not succeeded in >1.5s"
    );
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

// ============================================================================
// The control-plane face: `run` registers `cp.*` on every edge-serving process, over
// whatever `controlplane::PROVIDER_SLOT` holds, so a portal can ask any peer.
// ============================================================================

/// An edge process with one contributed provider serves that provider's manifest.
#[tokio::test(flavor = "multi_thread")]
async fn run_serves_cp_manifests_of_the_contributed_provider() {
    let manifests = manifests_served_by_run(vec![Box::new(ContributesCpProvider)]).await;
    assert_eq!(manifests, vec![cp_fixture_manifest()]);
}

/// An edge process with an empty provider slot still answers `cp.manifests`, with an
/// empty `Vec` rather than an unknown method.
#[tokio::test(flavor = "multi_thread")]
async fn run_serves_empty_cp_manifests_without_a_provider() {
    let manifests = manifests_served_by_run(Vec::new()).await;
    assert!(manifests.is_empty(), "no provider contributed, so no manifest: {manifests:?}");
}

#[test]
fn pool_options_skip_acquire_ping_and_use_configured_max() {
    let mut cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None);
    cfg.db_pool_max = 7;
    let options = pool_options(&cfg);
    assert!(!options.get_test_before_acquire());
    assert_eq!(options.get_max_connections(), 7);
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::await_holding_lock)]
async fn a_db_backed_process_hands_modules_a_live_pipe() {
    use std::sync::atomic::{AtomicI32, Ordering};
    let _env_guard = RUN_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let Some(_pool) = testdb::test_pool().await else { return };
    let mut cfg = Config::from_values(
        Some(testdb::dsn()), None, None, None, None, None, None, None, None, None,
    );
    cfg.listen_addr = format!("127.0.0.1:{}", free_port());
    let answer = std::sync::Arc::new(AtomicI32::new(0));
    let probe = PipeProbe { answer: answer.clone() };
    let answered = tokio::select! {
        res = run(cfg, vec![Box::new(probe)], None, None) => panic!("server exited early: {res:?}"),
        answered = async {
            for _ in 0..100 {
                if answer.load(Ordering::SeqCst) != 0 {
                    return true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            false
        } => answered,
    };
    assert!(answered, "the probe never answered through the pipe");
    assert_eq!(answer.load(Ordering::SeqCst), 42);
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::await_holding_lock)]
async fn run_fails_startup_on_an_invalid_pipe_config() {
    let _env_guard = RUN_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let Some(_pool) = testdb::test_pool().await else { return };
    let mut cfg = Config::from_values(
        Some(testdb::dsn()), None, None, None, None, None, None, None, None, None,
    );
    cfg.listen_addr = format!("127.0.0.1:{}", free_port());
    cfg.pipe.clients = 0;
    let err = run(cfg, vec![], None, None).await.expect_err("zero pipe clients must fail startup");
    assert!(format!("{err:#}").contains("pgpipe"), "{err:#}");
}
