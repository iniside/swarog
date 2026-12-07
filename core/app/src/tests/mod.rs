use super::*;

mod config;
mod planes;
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
