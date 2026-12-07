use super::*;

mod config;
mod push;
mod rates;
mod readiness;
mod serve;
mod support;
mod teardown;
mod tls;

use self::support::*;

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
