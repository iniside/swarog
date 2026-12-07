use super::*;

mod config;
mod push;
mod rates;
mod readiness;
mod serve;
mod slots;
mod support;
mod teardown;
mod tls;

use self::support::*;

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
