use super::super::*;
use super::support::*;

// ============================================================================
// `env_rate_pair` (Step 13 / DEFECT 1): the single decision authority resolving a
// `(rps, burst)` pair together, closing the gap where a bare `RATE_LIMIT_BURST=0`
// alongside an always-on gateway `rps>0` silently mounted a capacity-0 bucket.
//
// Each test below sets env vars under UNIQUE names (never the real
// `RATE_LIMIT_*`/`CLIENT_RATE_LIMIT_*` knobs) so tests can run in parallel with the
// rest of the suite without a cross-test lock: `env_rate_pair` takes its var NAMES
// as parameters, so per-test-unique names give isolation by construction — no
// other test ever reads or writes them, which is exactly why no ENV_LOCK is needed
// here (a test that mutates a REAL, fixed var name — see
// `run_fails_startup_when_invalidation_poll_interval_is_zero` — must serialize
// instead).
// ============================================================================

#[test]
fn env_rate_pair_reject_explicit_rps_and_zero_burst_fails_naming_both_vars() {
    with_env_vars(
        [
            ("T13_GW_RPS_A", Some("5")),
            ("T13_GW_BURST_A", Some("0")),
        ],
        || {
            let err = env_rate_pair(
                "T13_GW_RPS_A",
                "T13_GW_BURST_A",
                20.0,
                40,
                RateZeroPolicy::Reject,
            )
            .expect_err("positive rps paired with an explicit zero burst must fail");
            let msg = format!("{err:#}");
            assert!(msg.contains("T13_GW_RPS_A"), "message should name the rps var: {msg}");
            assert!(msg.contains("T13_GW_BURST_A"), "message should name the burst var: {msg}");
        },
    );
}

#[test]
fn env_rate_pair_reject_unset_rps_nonzero_default_and_zero_burst_still_fails() {
    // RPS is left UNSET (so it resolves to the surface's nonzero default, e.g. the
    // gateway's always-on 20.0) while only BURST is explicitly zeroed — the exact
    // shape of DEFECT 1 (a lone `RATE_LIMIT_BURST=0` beside an always-on rps).
    with_env_vars([("T13_GW_BURST_B", Some("0"))], || {
        let err = env_rate_pair(
            "T13_GW_RPS_B",
            "T13_GW_BURST_B",
            20.0,
            40,
            RateZeroPolicy::Reject,
        )
        .expect_err("an effective nonzero rps (from the default) with a zero burst must fail");
        let msg = format!("{err:#}");
        assert!(msg.contains("T13_GW_RPS_B"));
        assert!(msg.contains("T13_GW_BURST_B"));
    });
}

#[test]
fn env_rate_pair_reject_lone_rps_zero_warns_and_defaults_unchanged() {
    // SCOPE PRECISION (i): a LONE `rps=0` under `Reject` keeps today's semantics —
    // warn + fall back to the default rps — and is NOT a pair failure as long as
    // burst is left at its own (nonzero) default. This pins that the new pair check
    // did not change the pre-existing single-value policy.
    with_env_vars([("T13_GW_RPS_C", Some("0"))], || {
        let (rps, burst) = env_rate_pair(
            "T13_GW_RPS_C",
            "T13_GW_BURST_C",
            20.0,
            40,
            RateZeroPolicy::Reject,
        )
        .expect("a lone explicit rps=0 must still warn+default, not fail");
        assert_eq!(rps, 20.0, "explicit zero rps under Reject falls back to the default");
        assert_eq!(burst, 40, "burst is untouched and keeps its own default");
    });
}

#[test]
fn env_rate_pair_reject_explicit_rps_zero_and_burst_zero_still_fails() {
    // The error message's advice must not be circular: `rps=0` under `Reject` cannot
    // disable the limiter (it warns and falls back to the surface default, here 20.0),
    // so an operator who sets BOTH knobs to 0 hoping to turn the front's limiter off
    // still ends up with an effective rps>0 + burst==0 — the capacity-0 bucket — and
    // must get the pair failure, not a silently mounted block-all limiter.
    with_env_vars(
        [
            ("T13_GW_RPS_E", Some("0")),
            ("T13_GW_BURST_E", Some("0")),
        ],
        || {
            let err = env_rate_pair(
                "T13_GW_RPS_E",
                "T13_GW_BURST_E",
                20.0,
                40,
                RateZeroPolicy::Reject,
            )
            .expect_err("rps=0 falls back to the nonzero default, so burst=0 must still fail");
            let msg = format!("{err:#}");
            assert!(msg.contains("T13_GW_RPS_E"));
            assert!(msg.contains("T13_GW_BURST_E"));
        },
    );
}

#[test]
fn env_rate_pair_allow_zero_burst_passes_through_as_disable() {
    // The client plane's own semantics: `burst==0` under `Allow` is that plane's
    // "disable this layer" signal and must pass through unchanged, never rejected.
    with_env_vars(
        [
            ("T13_CLIENT_RPS_D", Some("10")),
            ("T13_CLIENT_BURST_D", Some("0")),
        ],
        || {
            let (rps, burst) = env_rate_pair(
                "T13_CLIENT_RPS_D",
                "T13_CLIENT_BURST_D",
                10.0,
                40,
                RateZeroPolicy::Allow,
            )
            .expect("Allow policy is infallible by construction");
            assert_eq!(rps, 10.0);
            assert_eq!(burst, 0, "burst=0 under Allow stays the client plane's disable signal");
        },
    );
}

/// C20 propagation, proven at the TRUE boot level: `run()` itself — not
/// `InvalidationPlane::new` called in isolation — fails startup on an explicit
/// `INVALIDATION_POLL_INTERVAL_MS=0`, because the plane is constructed inside `run`
/// (DB ⇒ plane) and its `Result` is threaded with `?`. The plane only exists when a
/// pool was opened, so this needs a live Postgres. Awaited directly on this task (not
/// `tokio::spawn` — no `Send` proof of `run`'s future required or wanted, same as the
/// other `run()` tests), with a select! deadline as the safety net: a regression that
/// silently swallows the construction error would otherwise boot a full server here
/// and hang the suite.
#[tokio::test(flavor = "multi_thread")]
// The guard MUST span the `run()` await — `run` reads the var mid-flight, so releasing
// earlier would let a parallel mutator race the read. Safe here: `#[tokio::test]`
// drives this future via `block_on` on one thread (no `Send` requirement), so the
// std MutexGuard is never moved across threads and cannot deadlock the runtime's
// worker pool the way the lint guards against.
#[allow(clippy::await_holding_lock)]
async fn run_fails_startup_when_invalidation_poll_interval_is_zero() {
    let Some(_probe) = testdb::test_pool().await else {
        return;
    };
    let dsn = testdb::dsn();

    // This test mutates the REAL var name `run()` reads, so it must serialize.
    let _guard = RUN_ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let _restore = EnvRestore::set("INVALIDATION_POLL_INTERVAL_MS", "0");

    let mut cfg =
        Config::from_values(Some(dsn), None, None, None, None, None, None, None, None, None);
    cfg.listen_addr = format!("127.0.0.1:{}", free_port());

    tokio::select! {
        res = run(cfg, vec![], None, None) => {
            let err = res
                .expect_err("run() must fail startup when the invalidation poll interval is 0");
            let msg = format!("{err:#}");
            assert!(
                msg.contains("INVALIDATION_POLL_INTERVAL_MS"),
                "startup error should name the var: {msg}"
            );
        }
        _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {
            panic!("run() did not fail startup — the invalidation env error was swallowed");
        }
    }
}

