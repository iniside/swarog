use super::super::*;
use super::support::*;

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

