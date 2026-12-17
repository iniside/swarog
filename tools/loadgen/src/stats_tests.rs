use std::collections::BTreeMap;

use serde_json::Value;

use super::*;
use crate::mix;

fn histogram(values: &[u64]) -> Histogram<u64> {
    let mut histogram = new_histogram();
    for value in values {
        histogram.record(*value).expect("in bounds");
    }
    histogram
}

#[test]
fn a_report_survives_json_and_merges_like_one_histogram() {
    let first = [120, 450, 900, 15_000, 2_000_000];
    let second = [80, 300, 300, 40_000];
    let a = OpReport::new(
        Front::Http,
        "accounts.me",
        &histogram(&first),
        BTreeMap::from([("ok".to_string(), 5)]),
    );
    let b = OpReport::new(
        Front::Http,
        "accounts.me",
        &histogram(&second),
        BTreeMap::from([("ok".to_string(), 3), ("http_503".to_string(), 1)]),
    );
    let mut a: OpReport = serde_json::from_str(&serde_json::to_string(&a).expect("encode")).expect("decode");
    let b: OpReport = serde_json::from_str(&serde_json::to_string(&b).expect("encode")).expect("decode");
    a.merge(&b).expect("merge");
    let all: Vec<u64> = first.iter().chain(second.iter()).copied().collect();
    let expected = OpReport::new(
        Front::Http,
        "accounts.me",
        &histogram(&all),
        BTreeMap::from([("ok".to_string(), 8), ("http_503".to_string(), 1)]),
    );
    assert_eq!(a, expected);
    assert_eq!(a.count, 9);
    assert_eq!(a.decode_histogram().expect("decode"), histogram(&all));
}

#[test]
fn merge_refuses_another_front_or_op() {
    let mut a = OpReport::new(Front::Http, "accounts.me", &histogram(&[1]), BTreeMap::new());
    let b = OpReport::new(Front::Quic, "accounts.me", &histogram(&[1]), BTreeMap::new());
    assert!(a.merge(&b).is_err());
}

#[test]
fn stats_tally_every_outcome_and_saturate_past_the_bound() {
    let stats = Stats::with_cells(mix::cells(&[Front::Http]));
    let ok = Outcome::Ok(Value::Null);
    let refused = Outcome::Failed(Failure::Http(409));
    stats.record(Front::Http, "accounts.me", &ok, Duration::from_micros(250));
    stats.record(Front::Http, "accounts.me", &refused, Duration::from_micros(500));
    stats.record(Front::Http, "accounts.me", &refused, Duration::from_secs(120));
    assert_eq!(stats.failures(), 2);
    stats.users_started.fetch_add(2, Ordering::Relaxed);
    stats.users_setup.fetch_add(1, Ordering::Relaxed);
    let report = stats.report("gen-a", 5);
    assert_eq!(report.host, "gen-a");
    assert_eq!(
        (report.users_planned, report.users_started, report.users_setup),
        (5, 2, 1)
    );
    assert_eq!(report.ops.len(), 1);
    let op = &report.ops[0];
    assert_eq!(op.count, 3);
    assert_eq!(
        op.outcomes,
        BTreeMap::from([("ok".to_string(), 1), ("http_409".to_string(), 2)])
    );
    assert!(
        op.max_us >= HIST_MAX_US * 999 / 1000 && op.max_us <= HIST_MAX_US * 1001 / 1000,
        "{}",
        op.max_us
    );
}

#[test]
fn each_connect_failure_counts_once_and_counters_stay_per_front() {
    let stats = Stats::with_cells(mix::cells(&[Front::Quic, Front::Ws]));
    stats
        .front(Front::Ws)
        .connect_failures_outside_calls
        .fetch_add(1, Ordering::Relaxed);
    stats.record(
        Front::Quic,
        "accounts.me",
        &Outcome::Failed(Failure::ConnectFailed),
        Duration::from_micros(300),
    );
    stats.front(Front::Quic).redials.fetch_add(1, Ordering::Relaxed);
    stats
        .front(Front::Ws)
        .reconnects_after_close
        .fetch_add(1, Ordering::Relaxed);
    assert_eq!(stats.failures(), 2);
    stats.user_stopped(Front::Ws, "unauthorized");
    stats.user_stopped(Front::Ws, "unauthorized");
    assert_eq!((stats.failures(), stats.users_stopped()), (2, 2));
    let report = stats.report("gen-a", 2);
    let fronts: Vec<Front> = report.fronts.iter().map(|front| front.front).collect();
    assert_eq!(fronts, [Front::Quic, Front::Ws]);
    let (quic, ws) = (&report.fronts[0], &report.fronts[1]);
    assert_eq!(
        (
            quic.redials,
            quic.reconnects_after_close,
            quic.connect_failures_outside_calls
        ),
        (1, 0, 0)
    );
    assert_eq!(
        (ws.redials, ws.reconnects_after_close, ws.connect_failures_outside_calls),
        (0, 1, 1)
    );
    assert_eq!(
        ws.users_stopped_by_close,
        BTreeMap::from([("unauthorized".to_string(), 2)])
    );
    assert!(quic.users_stopped_by_close.is_empty());
}

#[test]
fn http_has_no_connection_counters_to_report() {
    let report = Stats::with_cells(mix::cells(&Front::ALL)).report("gen-a", 1);
    let fronts: Vec<Front> = report.fronts.iter().map(|front| front.front).collect();
    assert_eq!(fronts, [Front::Quic, Front::Ws]);
}

#[test]
fn refreshes_are_reported_apart_from_the_op_cells() {
    let stats = Stats::with_cells(mix::cells(&[Front::Http]));
    stats.record(
        Front::Http,
        mix::REFRESH_OP,
        &Outcome::Failed(Failure::RateLimited),
        Duration::from_micros(10),
    );
    stats.refresh_retried(Front::Http);
    stats.record(
        Front::Http,
        mix::REFRESH_OP,
        &Outcome::Ok(Value::Null),
        Duration::from_micros(10),
    );
    stats.record(
        Front::Http,
        "accounts.me",
        &Outcome::Ok(Value::Null),
        Duration::from_micros(10),
    );
    let report = stats.report("gen-a", 1);
    let ops: Vec<&str> = report.ops.iter().map(|op| op.op.as_str()).collect();
    assert_eq!(ops, ["accounts.me"]);
    assert_eq!(report.refresh.len(), 1);
    let refresh = &report.refresh[0];
    assert_eq!(
        (refresh.calls.front, refresh.calls.count, refresh.retries),
        (Front::Http, 2, 1)
    );
    assert_eq!(
        refresh.calls.outcomes,
        BTreeMap::from([("ok".to_string(), 1), ("rate_limited".to_string(), 1)])
    );
    assert_eq!(
        stats.failures(),
        1,
        "a failed refresh still fails the run's failure total"
    );
}

#[test]
#[should_panic(expected = "no stats cell for (ws, accounts.createGuest)")]
fn recording_an_op_without_a_cell_is_a_programming_error() {
    let stats = Stats::with_cells(mix::cells(&[Front::Ws]));
    stats.record(
        Front::Ws,
        "accounts.createGuest",
        &Outcome::Ok(Value::Null),
        Duration::from_micros(1),
    );
}

#[test]
fn loop_calls_count_in_the_wall_clock_window_they_end_in() {
    let stats = Stats::with_cells(mix::cells(&[Front::Http, Front::Ws]));
    let ok = Outcome::Ok(Value::Null);
    let failed = Outcome::Failed(Failure::Timeout);
    // 1_700_000_000_000 is a window start; 4_999 ms later is still inside it.
    stats.record_window(Front::Http, &ok, Duration::from_micros(1_000), 1_700_000_000_000);
    stats.record_window(Front::Http, &failed, Duration::from_micros(3_000), 1_700_000_004_999);
    stats.record_window(Front::Http, &ok, Duration::from_micros(500), 1_700_000_005_000);
    stats.record_window(Front::Ws, &failed, Duration::from_micros(7), 1_700_000_001_234);
    stats.record(Front::Ws, "party.get", &ok, Duration::from_micros(7));
    let report = stats.report("gen-a", 1);
    let window = |start_unix_ms, front, calls, failures, latency_us_sum| WindowReport {
        start_unix_ms,
        front,
        calls,
        failures,
        latency_us_sum,
    };
    assert_eq!(
        report.windows,
        vec![
            window(1_700_000_000_000, Front::Http, 2, 1, 4_000),
            window(1_700_000_000_000, Front::Ws, 1, 1, 7),
            window(1_700_000_005_000, Front::Http, 1, 0, 500),
        ],
        "a cell record alone adds no window"
    );
    let decoded: GenReport = serde_json::from_str(&serde_json::to_string(&report).expect("encode")).expect("decode");
    assert_eq!(decoded.windows, report.windows, "gen-*.json carries the windows");
}
