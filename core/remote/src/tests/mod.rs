mod boot;
mod pool;
mod probe;
mod redial;
mod stub;
mod support;

use self::support::*;
use super::*;

// ===========================================================================
// The push fan-out (Step 3): `Pool::deliver_all` and `Pool::fanout_state`.
//
// Both are best-effort-sender seams with no `Err` to observe, so every property here
// is proven by construction with fake instances: WHICH instances were attempted
// (per-instance call counters), WHICH answers were counted (the returned number), and
// WHICH bound each attempt got (a paused clock plus a per-call delay parked between
// `FANOUT_UNHEALTHY_TIMEOUT` and `FANOUT_CALL_TIMEOUT`).
// ===========================================================================

/// Health picks the DEADLINE, never the target (the round-2 reversal). With every
/// instance taking 4s — between [`FANOUT_UNHEALTHY_TIMEOUT`] (2s) and
/// [`FANOUT_CALL_TIMEOUT`] (8s) — the condemned instance is still ATTEMPTED (its call
/// counter moves) but times out on the short bound, while the healthy and the
/// never-probed instance are both counted on the long one.
///
/// Restoring the health GATE turns this into `hits(B) == 0`: the condemned front is
/// never dialled, which is the condemned-slow-front bug this shape closed.
#[tokio::test(start_paused = true)]
async fn deliver_all_gives_a_condemned_instance_the_short_bound_and_still_attempts_it() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(
        list_of(&["A", "B", "C"]),
        fanout_factory(
            recorder.clone(),
            Duration::from_secs(4),
            true,
            health_map(&[
                ("A", FakeHealth::Healthy),
                ("B", FakeHealth::Condemned),
                ("C", FakeHealth::NeverProbed),
            ]),
        ),
    );

    let delivered = pool.deliver_all("push.deliver", b"[]").await;

    assert_eq!(recorder.hits("B"), 1, "a condemned instance is still attempted");
    assert_eq!(recorder.hits("A"), 1);
    assert_eq!(recorder.hits("C"), 1);
    assert_eq!(
        delivered, 2,
        "the healthy and never-probed instances get the long bound; the condemned one \
         is cut at the short bound"
    );
}

/// The other half of the same knob: at 1s every instance answers INSIDE the short
/// bound, so the condemned one is counted too. Without this the test above would also
/// pass with a gate that skipped B outright.
#[tokio::test(start_paused = true)]
async fn deliver_all_counts_a_condemned_instance_that_answers_within_the_short_bound() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(
        list_of(&["A", "B", "C"]),
        fanout_factory(
            recorder.clone(),
            Duration::from_secs(1),
            true,
            health_map(&[
                ("A", FakeHealth::Healthy),
                ("B", FakeHealth::Condemned),
                ("C", FakeHealth::NeverProbed),
            ]),
        ),
    );

    assert_eq!(
        pool.deliver_all("push.deliver", b"[]").await,
        3,
        "a condemned front that still serves the method delivers"
    );
    assert_eq!(recorder.hits("B"), 1);
}

/// No resolved instance is `0`, not a panic and not an error — the sender treats it as
/// "nobody accepted" and drops the batch.
#[tokio::test]
async fn deliver_all_on_an_empty_instance_set_is_zero() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(
        list_of(&[]),
        fanout_factory(recorder.clone(), Duration::ZERO, true, health_map(&[])),
    );

    assert_eq!(pool.deliver_all("push.deliver", b"[]").await, 0);
}

/// Every instance unreachable is still `0` rather than an error surfacing at the
/// producer: a server→client message has no durable copy to redeliver, so a dead front
/// must never become a caller-visible failure. Both instances ARE attempted.
#[tokio::test]
async fn deliver_all_never_fails_when_no_instance_accepts() {
    let recorder = Recorder::default();
    let pool = Pool::with_factory(
        list_of(&["A", "B"]),
        fanout_factory(recorder.clone(), Duration::ZERO, false, health_map(&[])),
    );

    assert_eq!(pool.deliver_all("push.deliver", b"[]").await, 0);
    assert_eq!(recorder.hits("A"), 1);
    assert_eq!(recorder.hits("B"), 1);
}

/// `Unresolved` (never looked up) and `Empty` (looked up, nothing there) are different
/// answers, and the trap is between them: a resolver ERROR returns from `refresh_once`
/// BEFORE stamping `applied_gen`, so a pool whose agent is down stays `Unresolved` —
/// which is what keeps the sender waiting once rather than discarding messages, and
/// what makes the drain's one-shot wait latch necessary.
#[tokio::test]
async fn fanout_state_separates_never_resolved_from_resolved_to_nothing() {
    let recorder = Recorder::default();
    let attempts = Arc::new(AtomicUsize::new(0));
    let a = attempts.clone();
    // Resolve #1 errors, #2 answers [], #3 answers [A].
    let list: PeerListResolver = Arc::new(move || {
        let n = a.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            match n {
                0 => Err("agent unreachable".to_string()),
                1 => Ok(Vec::new()),
                _ => Ok(vec!["A".to_string()]),
            }
        })
    });
    let pool = Pool::with_factory(
        list,
        fanout_factory(recorder, Duration::ZERO, true, health_map(&[])),
    );

    assert_eq!(pool.fanout_state(), FanoutState::Unresolved, "before any resolve");

    pool.refresh_once().await;
    assert_eq!(
        pool.fanout_state(),
        FanoutState::Unresolved,
        "a resolver error must NOT count as a resolve: the set is unknown, not empty"
    );

    pool.refresh_once().await;
    assert_eq!(
        pool.fanout_state(),
        FanoutState::Empty,
        "a resolve returning no addresses is the one state a sender may short-circuit on"
    );

    pool.refresh_once().await;
    assert_eq!(pool.fanout_state(), FanoutState::Ready(1));
}
