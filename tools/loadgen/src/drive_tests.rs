use std::collections::HashMap;

use serde_json::json;

use super::*;
use crate::fronts::Failure;

fn args(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let vars: HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    move |name| vars.get(name).cloned()
}

#[test]
fn flags_parse_and_win_over_env() {
    let parsed = parse(
        &args("--http-base http://server:8080 --players 7 --think-ms 10 --fronts 100,0,0 --out-dir /out --smoke"),
        &env(&[("LOADGEN_PLAYERS", "99"), ("LOADGEN_DURATION_SECS", "30"), ("HOSTNAME", "abc123")]),
    )
    .expect("parse");
    assert_eq!(parsed.http_base, "http://server:8080");
    assert_eq!(parsed.players, 7);
    assert_eq!(parsed.duration_secs, 30);
    assert_eq!(parsed.ramp_per_sec, 50);
    assert_eq!(parsed.think_ms, 10);
    assert_eq!(parsed.fronts, FrontRatio { http: 100, quic: 0, ws: 0 });
    assert_eq!(parsed.out_dir, PathBuf::from("/out"));
    assert!(parsed.smoke);
    assert_eq!(parsed.host, "abc123");
}

#[test]
fn defaults_are_the_plan_defaults() {
    let parsed = parse(&[], &env(&[])).expect("parse");
    assert_eq!(parsed.fronts, FrontRatio { http: 40, quic: 30, ws: 30 });
    assert_eq!(parsed.think_ms, 2000);
    assert_eq!(parsed.host, "local");
}

#[test]
fn bad_flags_are_refused() {
    assert!(parse(&args("--players"), &env(&[])).is_err());
    assert!(parse(&args("--players 0"), &env(&[])).is_err());
    assert!(parse(&args("--bogus 1"), &env(&[])).is_err());
    assert!(parse(&[], &env(&[("LOADGEN_RAMP_PER_SEC", "fast")])).is_err());
    assert!(FrontRatio::parse("40,30").is_err());
    assert!(FrontRatio::parse("0,0,0").is_err());
}

#[test]
fn assignment_keeps_the_ratio_on_every_prefix() {
    let ratio = FrontRatio { http: 40, quic: 30, ws: 30 };
    let fronts = ratio.assign(10);
    let count = |front| fronts.iter().filter(|f| **f == front).count();
    assert_eq!((count(Front::Http), count(Front::Quic), count(Front::Ws)), (4, 3, 3));
    assert_eq!(&fronts[..3], &[Front::Http, Front::Quic, Front::Ws]);
    assert!(FrontRatio { http: 1, quic: 0, ws: 0 }.assign(5).iter().all(|front| *front == Front::Http));
    assert_eq!(ratio.used(), Front::ALL.to_vec());
}

#[test]
fn players_pair_up_two_by_two() {
    let partners = partners(5);
    assert!(matches!(partners[0], Partner::Requester { .. }));
    assert!(matches!(partners[1], Partner::Accepter { .. }));
    assert!(matches!(partners[3], Partner::Accepter { .. }));
    assert!(matches!(partners[4], Partner::Alone));
}

#[test]
fn think_time_is_jittered_around_its_mean() {
    let think = Duration::from_millis(2000);
    assert_eq!(jittered(think, 0), Duration::from_millis(1000));
    assert_eq!(jittered(think, 1999), Duration::from_millis(2999));
    assert_eq!(jittered(Duration::ZERO, 5), Duration::ZERO);
}

#[test]
fn a_ramp_that_cannot_start_every_player_in_the_duration_is_refused() {
    let err = parse(&args("--players 100 --ramp-per-sec 10 --duration-secs 10"), &env(&[])).expect_err("refused");
    assert!(err.contains("--duration-secs 10"), "{err}");
    assert!(parse(&args("--players 99 --ramp-per-sec 10 --duration-secs 10"), &env(&[])).is_ok());
    assert!(parse(&args("--players 100 --ramp-per-sec 10 --duration-secs 10 --smoke"), &env(&[])).is_ok());
}

#[test]
fn a_successful_storage_read_resyncs_the_expected_version() {
    let read = Outcome::Ok(json!({"collection": "loadgen", "key": "save", "version": 7}));
    assert_eq!(storage_version_after("storage.get", &read, 3), 7);
    assert_eq!(storage_version_after("storage.put", &Outcome::Ok(json!({"version": 4})), 3), 4);
    assert_eq!(storage_version_after("storage.get", &Outcome::Failed(Failure::Timeout), 3), 3);
    assert_eq!(storage_version_after("storage.list", &Outcome::Ok(json!({"version": 9})), 3), 3);
}

#[test]
fn smoke_fails_on_an_op_that_never_ran() {
    let ops = mix::all_ops();
    let stats = Stats::new(&[Front::Http], &ops);
    let ok = Outcome::Ok(Value::Null);
    for op in ops.iter().filter(|op| **op != "notifications.markRead") {
        stats.record(Front::Http, op, &ok, Duration::from_micros(1));
    }
    assert_eq!(stats.uncalled(), vec![(Front::Http, "notifications.markRead")]);
    assert!(!smoke_passed(&stats));
    stats.record(Front::Http, "notifications.markRead", &ok, Duration::from_micros(1));
    assert!(smoke_passed(&stats));
    stats.record(Front::Http, "friends.accept", &Outcome::Failed(Failure::Http(409)), Duration::from_micros(1));
    assert!(!smoke_passed(&stats));
}

#[tokio::test]
async fn the_report_counts_planned_started_and_set_up_players() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", closed.local_addr().expect("addr"));
    drop(closed);
    let out_dir = std::env::temp_dir().join(format!("loadgen-drive-test-{}", std::process::id()));
    let parsed = parse(
        &args(&format!("--http-base {base} --players 3 --ramp-per-sec 100 --duration-secs 5 --think-ms 0 --fronts 100,0,0 --out-dir {}", out_dir.display())),
        &env(&[("HOSTNAME", "counts")]),
    )
    .expect("parse");
    assert!(run(parsed).await.expect("run"));
    let path = out_dir.join("gen-counts.json");
    let report: GenReport = serde_json::from_slice(&std::fs::read(&path).expect("read report")).expect("decode report");
    let _ = std::fs::remove_dir_all(&out_dir);
    assert_eq!((report.players_planned, report.players_started, report.players_setup), (3, 3, 0));
}
