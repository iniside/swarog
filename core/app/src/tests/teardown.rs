use super::super::*;
use super::support::*;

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
    ordered_teardown(
        None,
        None,
        std::time::Duration::from_millis(100),
        &mut None,
        &mut None,
        &ctx,
        None,
    )
    .await;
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
    ordered_teardown(
        None,
        None,
        std::time::Duration::from_millis(100),
        &mut None,
        &mut None,
        &ctx,
        Some(&app),
    )
    .await;
    assert_eq!(*log.lock().unwrap(), vec!["stop:stoprec"]);
}

// ============================================================================
// Boot-sequence hardening: the panic-capable, non-I/O finalization (edge/client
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
    let cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None).without_db();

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
