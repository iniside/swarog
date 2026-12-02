use std::collections::BTreeMap;

use serde_json::json;

use super::*;
use crate::stats::new_histogram;

const BEFORE: &str = "# HELP http_requests_total Requests.
# TYPE http_requests_total counter
http_requests_total{method=\"GET\",route=\"/a\",status=\"200\"} 10
http_requests_total{method=\"POST\",route=\"/b,c\",status=\"200\"} 5
http_request_duration_seconds_bucket{route=\"/a\",le=\"0.005\"} 4
http_request_duration_seconds_bucket{route=\"/a\",le=\"0.05\"} 9
http_request_duration_seconds_bucket{route=\"/a\",le=\"+Inf\"} 10
http_request_duration_seconds_sum{route=\"/a\"} 0.1
http_request_duration_seconds_count{route=\"/a\"} 10
process_open_fds 12
";

const AFTER: &str = "http_requests_total{method=\"GET\",route=\"/a\",status=\"200\"} 110
http_requests_total{method=\"POST\",route=\"/b,c\",status=\"200\"} 5
http_requests_total{method=\"GET\",route=\"/new\",status=\"500\"} 3
http_request_duration_seconds_bucket{route=\"/a\",le=\"0.005\"} 54
http_request_duration_seconds_bucket{route=\"/a\",le=\"0.05\"} 104
http_request_duration_seconds_bucket{route=\"/a\",le=\"+Inf\"} 110
http_request_duration_seconds_sum{route=\"/a\"} 2.1
http_request_duration_seconds_count{route=\"/a\"} 110
process_open_fds 40 1700000000000
";

#[test]
fn parses_prometheus_labels_with_commas_and_timestamps() {
    let series = parse_prometheus(AFTER);
    assert_eq!(series.len(), 9);
    assert_eq!(series[1].labels.get("route").map(String::as_str), Some("/b,c"));
    assert_eq!(series[1].value, 5.0);
    assert_eq!(series[5].labels.get("le").map(String::as_str), Some("+Inf"));
    assert_eq!(series[8].name, "process_open_fds");
    assert_eq!(series[8].value, 40.0);
    assert!(parse_prometheus("# only a comment\n\n").is_empty());
}

#[test]
fn prometheus_delta_subtracts_by_series_and_keeps_new_series() {
    let delta = prometheus_delta(&parse_prometheus(BEFORE), &parse_prometheus(AFTER));
    assert_eq!(counter_sum(&delta, HTTP_REQUESTS), 103.0);
    let by_key: BTreeMap<String, f64> = delta.iter().map(|series| (series.key(), series.value)).collect();
    assert_eq!(by_key["http_requests_total{method=\"GET\",route=\"/new\",status=\"500\"}"], 3.0);
    assert_eq!(by_key["http_requests_total{method=\"POST\",route=\"/b,c\",status=\"200\"}"], 0.0);
}

#[test]
fn http_duration_reads_mean_and_bucket_bounds_from_the_delta() {
    let delta = prometheus_delta(&parse_prometheus(BEFORE), &parse_prometheus(AFTER));
    let duration = http_duration(&delta);
    assert_eq!(duration.requests, 100.0);
    assert!((duration.mean_ms.unwrap() - 20.0).abs() < 1e-9);
    assert_eq!(duration.p50_ms_at_most, Some(5.0));
    assert_eq!(duration.p95_ms_at_most, Some(50.0));
    assert_eq!(duration.p99_ms_at_most, None);
    assert_eq!(http_duration(&[]).mean_ms, None);
}

#[test]
fn throughput_is_the_counter_delta_per_window() {
    let windows = throughput(&[(0, 100.0), (5_000, 600.0), (10_000, 600.0)]);
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].requests, 500.0);
    assert_eq!(windows[0].per_sec, 100.0);
    assert_eq!(windows[1].per_sec, 0.0);
}

#[test]
fn pg_delta_subtracts_statements_by_queryid_and_sorts_by_time() {
    let before = json!({
        "database": {"xact_commit": 100, "blks_hit": 1000, "numbackends": 40, "datname": "gamebackend"},
        "statements": [
            {"queryid": -42, "query": "SELECT 1", "calls": 10, "total_exec_time": 5.0, "rows": 10, "shared_blks_hit": 1, "shared_blks_read": 0, "max_exec_time": 1.0},
            {"queryid": 7, "query": "UPDATE t", "calls": 3, "total_exec_time": 30.0, "rows": 3, "shared_blks_hit": 0, "shared_blks_read": 0, "max_exec_time": 9.0}
        ],
        "activity": {"idle": 3}
    });
    let after = json!({
        "database": {"xact_commit": 350, "blks_hit": 1500, "numbackends": 12, "datname": "gamebackend"},
        "statements": [
            {"queryid": -42, "query": "SELECT 1", "calls": 110, "total_exec_time": 105.0, "rows": 110, "shared_blks_hit": 11, "shared_blks_read": 2, "max_exec_time": 4.0},
            {"queryid": 7, "query": "UPDATE t", "calls": 3, "total_exec_time": 30.0, "rows": 3, "shared_blks_hit": 0, "shared_blks_read": 0, "max_exec_time": 9.0},
            {"queryid": 9, "query": "INSERT", "calls": 2, "total_exec_time": 400.0, "rows": 2, "shared_blks_hit": 5, "shared_blks_read": 1, "max_exec_time": 300.0}
        ],
        "activity": {"active": 20, "idle": 80}
    });
    let delta = pg_delta(&before, &after);
    assert_eq!(delta.database["xact_commit"], 250.0);
    assert_eq!(delta.database["blks_hit"], 500.0);
    assert!(!delta.database.contains_key("datname"));
    assert!(!delta.database.contains_key("numbackends"), "a gauge is not a delta");
    assert_eq!(delta.gauges["numbackends"], Gauge { before: 40.0, after: 12.0 });
    assert_eq!(delta.statements.len(), 2);
    assert_eq!(delta.statements[0].query, "INSERT");
    assert_eq!(delta.statements[0].mean_ms, 200.0);
    assert_eq!(delta.statements[1].queryid, "-42");
    assert_eq!(delta.statements[1].calls, 100.0);
    assert_eq!(delta.statements[1].total_ms, 100.0);
    assert_eq!(delta.statements[1].shared_blks_read, 2.0);
    assert_eq!(delta.activity_after, json!({"active": 20, "idle": 80}));
    assert!(pg_delta(&serde_json::Value::Null, &serde_json::Value::Null).statements.is_empty());
}

#[test]
fn docker_usage_groups_by_role_and_sums_generators_per_sample() {
    let lines = [
        json!({"t": 0.0, "Name": "swarog-loadgen-server-1", "CPUPerc": "100.00%", "MemUsage": "1GiB / 8GiB"}),
        json!({"t": 0.0, "Name": "swarog-loadgen-postgres-1", "CPUPerc": "50.00%", "MemUsage": "512MiB / 31GiB"}),
        json!({"t": 0.0, "Name": "swarog-loadgen-loadgen-1", "CPUPerc": "10.00%", "MemUsage": "100MB / 31GiB"}),
        json!({"t": 0.0, "Name": "swarog-loadgen-loadgen-2", "CPUPerc": "30.00%", "MemUsage": "300MB / 31GiB"}),
        json!({"t": 5.0, "Name": "swarog-loadgen-server-1", "CPUPerc": "300.00%", "MemUsage": "3GiB / 8GiB"}),
        json!({"t": 5.0, "Name": "swarog-loadgen-loadgen-1", "CPUPerc": "20.00%", "MemUsage": "200MB / 31GiB"}),
        json!({"t": 5.0, "Name": "unrelated", "CPUPerc": "99.00%", "MemUsage": "1GiB / 8GiB"}),
    ];
    let jsonl: String = lines.iter().map(|line| format!("{line}\n")).collect::<String>() + "not json\n";
    let usage = docker_usage(&jsonl);
    let gib = 1024.0 * 1024.0 * 1024.0;
    let server = usage.server.unwrap();
    assert_eq!(server.samples, 2);
    assert_eq!(server.cpu_peak_pct, 300.0);
    assert_eq!(server.cpu_mean_pct, 200.0);
    assert_eq!(server.mem_peak_bytes, 3.0 * gib);
    assert_eq!(server.mem_mean_bytes, 2.0 * gib);
    assert_eq!(usage.postgres.unwrap().mem_peak_bytes, 512.0 * 1024.0 * 1024.0);
    let generators = usage.generators.unwrap();
    assert_eq!(generators.samples, 2);
    assert_eq!(generators.cpu_peak_pct, 40.0);
    assert_eq!(generators.cpu_mean_pct, 30.0);
    assert_eq!(generators.mem_peak_bytes, 400e6);
    assert_eq!(parse_bytes("1.5kB"), Some(1500.0));
    assert_eq!(parse_bytes("12 furlongs"), None);
}

fn op(front: Front, name: &str, micros: &[u64], outcomes: &[(&str, u64)]) -> OpReport {
    let mut histogram = new_histogram();
    for value in micros {
        histogram.record(*value).unwrap();
    }
    OpReport::new(front, name, &histogram, outcomes.iter().map(|(label, count)| (label.to_string(), *count)).collect())
}

fn front(front: Front, connections: u64, stopped: &[(&str, u64)]) -> FrontReport {
    FrontReport {
        front,
        connections,
        connect_failures_outside_calls: 1,
        reconnects_after_close: 2,
        redials: 3,
        session_rebinds: 4,
        push_messages: 5,
        players_stopped_by_close: stopped.iter().map(|(code, count)| (code.to_string(), *count)).collect(),
    }
}

fn generator(host: &str, ws_stopped: &[(&str, u64)], quic_micros: &[u64]) -> GenReport {
    GenReport {
        host: host.to_string(),
        players_planned: 10,
        players_started: 9,
        players_setup: 8,
        fronts: vec![front(Front::Quic, 4, &[]), front(Front::Ws, 3, ws_stopped)],
        ops: vec![
            op(Front::Http, "wallet.get", &[1000, 2000], &[("ok", 2)]),
            op(Front::Quic, "storage.put", quic_micros, &[("ok", quic_micros.len() as u64 - 1), ("http_429", 1)]),
            op(Front::Ws, "setup.createGuest", &[500], &[("ok", 1)]),
        ],
        refresh: vec![RefreshReport { retries: 1, calls: op(Front::Ws, "accounts.refresh", &[700, 900], &[("ok", 1), ("rate_limited", 1)]) }],
        windows: vec![window(WINDOW_START, Front::Quic, 10, 1, 50_000), window(WINDOW_START + WINDOW_MS, Front::Ws, 4, 0, 8_000)],
    }
}

// 22:13:20 UTC.
const WINDOW_START: u64 = 1_700_000_000_000;

fn window(start_unix_ms: u64, front: Front, calls: u64, failures: u64, latency_us_sum: u64) -> WindowReport {
    WindowReport { start_unix_ms, front, calls, failures, latency_us_sum }
}

#[test]
fn windows_merge_by_start_and_front_across_generators() {
    let mut b = generator("b", &[], &[1]);
    b.windows.push(window(WINDOW_START, Front::Http, 3, 3, 9_000));
    b.windows.push(window(WINDOW_START + 2 * WINDOW_MS, Front::Quic, 1, 0, 100));
    let merged = merge_generators(&[generator("a", &[], &[1]), b]).unwrap();
    assert_eq!(
        merged.windows,
        vec![
            window(WINDOW_START, Front::Http, 3, 3, 9_000),
            window(WINDOW_START, Front::Quic, 20, 2, 100_000),
            window(WINDOW_START + WINDOW_MS, Front::Ws, 8, 0, 16_000),
            window(WINDOW_START + 2 * WINDOW_MS, Front::Quic, 1, 0, 100),
        ]
    );
}

#[test]
fn merge_generators_sums_counts_and_merges_histograms() {
    let merged = merge_generators(&[
        generator("a", &[("4001", 1)], &[100, 200]),
        generator("b", &[("4001", 2), ("1011", 1)], &[300, 400, 50_000]),
    ])
    .unwrap();
    assert_eq!(merged.generators, vec!["a", "b"]);
    assert_eq!((merged.players_planned, merged.players_started, merged.players_setup), (20, 18, 16));
    assert_eq!(merged.fronts.len(), 2);
    let ws = merged.fronts.iter().find(|front| front.front == Front::Ws).unwrap();
    assert_eq!(ws.connections, 6);
    assert_eq!(ws.redials, 6);
    assert_eq!(ws.push_messages, 10);
    assert_eq!(ws.players_stopped_by_close, BTreeMap::from([("1011".to_string(), 1), ("4001".to_string(), 3)]));
    let quic = merged.ops.iter().find(|op| op.front == Front::Quic).unwrap();
    assert_eq!(quic.count, 5);
    assert_eq!(quic.outcomes, BTreeMap::from([("http_429".to_string(), 2), ("ok".to_string(), 3)]));
    assert!(quic.max_us >= 50_000);
    assert_eq!(quic.decode_histogram().unwrap().len(), 5);
    assert_eq!(merged.ops.iter().find(|op| op.front == Front::Http).unwrap().count, 4);
    assert_eq!(merged.refresh.len(), 1);
    assert_eq!((merged.refresh[0].calls.count, merged.refresh[0].retries), (4, 2));
    assert_eq!(merged.refresh[0].calls.outcomes, BTreeMap::from([("ok".to_string(), 2), ("rate_limited".to_string(), 2)]));
}

#[test]
fn load_builds_the_report_from_a_run_directory() {
    let dir = std::env::temp_dir().join(format!("loadgen-report-{}-{}", std::process::id(), line!()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("smoke")).unwrap();
    let write = |name: &str, text: String| std::fs::write(dir.join(name), text).unwrap();
    write("gen-a.json", serde_json::to_string(&generator("a", &[], &[100, 200])).unwrap());
    write("gen-b.json", serde_json::to_string(&generator("b", &[], &[300])).unwrap());
    write("smoke/gen-c.json", serde_json::to_string(&generator("c", &[], &[1])).unwrap());
    write("metrics-before.txt", BEFORE.to_string());
    write("metrics-after.txt", AFTER.to_string());
    // 2026-12-02 12:00:00 and 12:00:05 UTC.
    write("metrics-samples.jsonl", "{\"unix_ms\":1764676800000,\"http_requests_total\":15}\n{\"unix_ms\":1764676805000,\"http_requests_total\":65}\n".to_string());
    write("generators.json", serde_json::to_string(&vec![GenExit { name: "swarog-loadgen-loadgen-1".to_string(), state: "exited".to_string(), exit_code: Some(0) }]).unwrap());
    write("config.json", json!({"args": {"players": 20}, "server_cpus": 1.0}).to_string());
    let report = load(&dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(report.load.generators, vec!["a", "b"]);
    assert_eq!(report.http_throughput.len(), 1);
    assert_eq!(report.http_throughput[0].per_sec, 10.0);
    assert_eq!(report.http_server_duration.requests, 100.0);
    assert_eq!(report.counters_delta["http_requests_total{method=\"GET\",route=\"/a\",status=\"200\"}"], 100.0);
    assert!(!report.counters_delta.contains_key("http_requests_total{method=\"POST\",route=\"/b,c\",status=\"200\"}"));
    assert_eq!(report.generator_exits.len(), 1);
    assert_eq!(report.config["args"]["players"], 20);
    assert!(report.pg.statements.is_empty());
    assert_eq!(report.docker.server, None);
    let markdown = markdown("test", &report);
    assert!(markdown.contains("| quic | storage.put | 3 | http_429=2 ok=1 |"), "{markdown}");
    assert!(markdown.contains("| from (UTC) | to (UTC) | requests | per s |\n| --- | --- | --- | --- |\n| 12:00:00 | 12:00:05 | 50 | 10.0 |\n"), "{markdown}");
    assert!(markdown.contains("Server CPU limit: 1.0."), "{markdown}");
    assert!(markdown.contains("| ws | setup.createGuest | 2 | ok=2 |"), "{markdown}");
    assert!(markdown.contains("A `setup.*` op is a player's setup call"), "{markdown}");
    assert!(markdown.contains("## Session refresh (client-side ms)"), "{markdown}");
    assert!(markdown.contains("| ws | 4 | 2 | ok=2 rate_limited=2 |"), "{markdown}");
    assert!(!markdown.contains("| ws | accounts.refresh |"), "a refresh is not an op row: {markdown}");
    assert!(markdown.contains("## Throughput per 5 s window and front (client-side, loop ops only)"), "{markdown}");
    assert!(markdown.contains("| 22:13:20 | quic | 20 | 4.0 | 10.0 | 5.0 |"), "{markdown}");
    assert!(markdown.contains("| 22:13:25 | ws | 8 | 1.6 | 0.0 | 2.0 |"), "{markdown}");
    assert!(markdown.contains("## HTTP throughput per 5 s window (server-side http_requests_total)"), "the server-side table stays: {markdown}");
}
