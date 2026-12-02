use std::collections::HashMap;

use super::*;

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
