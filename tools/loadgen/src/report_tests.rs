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
    assert_eq!(
        by_key["http_requests_total{method=\"GET\",route=\"/new\",status=\"500\"}"],
        3.0
    );
    assert_eq!(
        by_key["http_requests_total{method=\"POST\",route=\"/b,c\",status=\"200\"}"],
        0.0
    );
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
    assert_eq!(
        delta.gauges["numbackends"],
        Gauge {
            before: 40.0,
            after: 12.0
        }
    );
    assert_eq!(delta.statements.len(), 2);
    assert_eq!(delta.statements[0].query, "INSERT");
    assert_eq!(delta.statements[0].mean_ms, 200.0);
    assert_eq!(delta.statements[1].queryid, "-42");
    assert_eq!(delta.statements[1].calls, 100.0);
    assert_eq!(delta.statements[1].total_ms, 100.0);
    assert_eq!(delta.statements[1].shared_blks_read, 2.0);
    assert_eq!(delta.activity_after, json!({"active": 20, "idle": 80}));
    assert!(pg_delta(&serde_json::Value::Null, &serde_json::Value::Null)
        .statements
        .is_empty());
}

fn statement(calls: f64, rows: f64, hit: f64, read: f64) -> StatementDelta {
    StatementDelta {
        queryid: "1".to_string(),
        query: "SELECT x".to_string(),
        calls,
        total_ms: calls,
        mean_ms: 1.0,
        max_ms: 1.0,
        rows,
        shared_blks_hit: hit,
        shared_blks_read: read,
        blk_read_time_ms: 0.0,
    }
}

#[test]
fn statement_ratios_are_per_call_and_per_row() {
    let s = statement(10.0, 4.0, 60.0, 20.0);
    assert_eq!(s.rows_per_call(), 0.4);
    assert_eq!(s.blocks(), 80.0);
    assert_eq!(s.blocks_per_call(), 8.0);
    assert_eq!(s.blocks_per_row(), Some(20.0));
    assert_eq!(statement(10.0, 0.0, 5.0, 0.0).blocks_per_row(), None);
}

#[test]
fn pg_delta_reads_read_time_tables_and_indexes_as_deltas() {
    let before = json!({
        "statements": [{"queryid": 1, "query": "Q", "calls": 1, "total_exec_time": 1.0, "rows": 1, "shared_blks_hit": 1, "shared_blks_read": 1, "shared_blk_read_time": 2.0}],
        "tables": [
            {"name": "public.a", "seq_scan": 1, "seq_tup_read": 100, "idx_scan": 5, "idx_tup_fetch": 5, "n_tup_ins": 1, "n_tup_upd": 0, "n_tup_del": 0, "n_tup_hot_upd": 0, "n_dead_tup": 9},
            {"name": "public.b", "seq_scan": 0, "seq_tup_read": 0, "idx_scan": 0, "idx_tup_fetch": 0, "n_tup_ins": 0, "n_tup_upd": 0, "n_tup_del": 0, "n_tup_hot_upd": 0, "n_dead_tup": 0}
        ],
        "indexes": [{"name": "public.a_pkey", "tbl": "a", "idx_scan": 5, "idx_tup_read": 5, "idx_tup_fetch": 5}]
    });
    let after = json!({
        "statements": [{"queryid": 1, "query": "Q", "calls": 3, "total_exec_time": 3.0, "rows": 3, "shared_blks_hit": 5, "shared_blks_read": 3, "shared_blk_read_time": 7.5}],
        "tables": [
            {"name": "public.a", "seq_scan": 2, "seq_tup_read": 150, "idx_scan": 8, "idx_tup_fetch": 8, "n_tup_ins": 4, "n_tup_upd": 2, "n_tup_del": 1, "n_tup_hot_upd": 1, "n_dead_tup": 3},
            {"name": "public.b", "seq_scan": 10, "seq_tup_read": 9000, "idx_scan": 0, "idx_tup_fetch": 0, "n_tup_ins": 0, "n_tup_upd": 0, "n_tup_del": 0, "n_tup_hot_upd": 0, "n_dead_tup": 0}
        ],
        "indexes": [
            {"name": "public.a_pkey", "tbl": "a", "idx_scan": 8, "idx_tup_read": 9, "idx_tup_fetch": 8},
            {"name": "public.b_idx", "tbl": "b", "idx_scan": 0, "idx_tup_read": 0, "idx_tup_fetch": 0}
        ]
    });
    let delta = pg_delta(&before, &after);
    assert_eq!(delta.statements[0].blk_read_time_ms, 5.5);
    assert_eq!(delta.tables[0].name, "public.b", "sorted by seq_tup_read");
    assert_eq!(delta.tables[0].seq_tup_read, 9000.0);
    assert_eq!(delta.tables[1].seq_tup_read, 50.0);
    assert_eq!(delta.tables[1].n_tup_ins, 3.0);
    assert_eq!(
        delta.tables[1].n_dead_tup, 3.0,
        "dead tuples are the value after the run"
    );
    assert_eq!(delta.indexes[0].name, "public.a_pkey");
    assert_eq!(delta.indexes[0].idx_scan, 3.0);
    assert_eq!(delta.indexes[1].idx_scan, 0.0);
    assert_eq!(delta.indexes[1].table, "b");
}

#[test]
fn wait_totals_sum_samples_per_state_and_event() {
    let lines = [
        json!({"t": 0.0, "rows": [{"state": "active", "wait_event_type": "IO", "wait_event": "DataFileRead", "n": 2}, {"state": "idle", "wait_event_type": null, "wait_event": null, "n": 7}]}),
        json!({"t": 5.0, "rows": [{"state": "active", "wait_event_type": "IO", "wait_event": "DataFileRead", "n": 3}]}),
        json!({"t": 10.0, "rows": []}),
    ];
    let text = format!(
        "{}\nnot json\n",
        lines.iter().map(|line| line.to_string()).collect::<Vec<_>>().join("\n")
    );
    let (counts, ticks) = wait_totals(&text);
    assert_eq!(ticks, 3);
    assert_eq!(counts.len(), 2);
    assert_eq!(
        counts[0],
        WaitCount {
            state: "idle".to_string(),
            wait_event_type: "-".to_string(),
            wait_event: "-".to_string(),
            count: 7
        }
    );
    assert_eq!(counts[1].count, 5);
    assert_eq!(wait_totals(""), (Vec::new(), 0));
}

#[test]
fn plan_entry_records_the_plan_or_the_error() {
    let s = statement(4.0, 0.0, 0.0, 0.0);
    let ok = plan_entry(1, &s, &Ok("Index Scan using x\n".to_string()));
    assert!(
        ok.starts_with("-- #1: 4.0 ms over 4 calls\n-- SELECT x\nIndex Scan using x\n"),
        "{ok}"
    );
    let failed = plan_entry(2, &s, &Err("ERROR: syntax error\n".to_string()));
    assert!(failed.contains("EXPLAIN failed: ERROR: syntax error\n"), "{failed}");
}

#[test]
fn markdown_ranks_statements_and_lists_the_diagnostic_sections() {
    let dir = std::env::temp_dir().join(format!("loadgen-report-{}-{}", std::process::id(), line!()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, text: String| std::fs::write(dir.join(name), text).unwrap();
    let row = |id: u64, query: &str, calls: u64, rows: u64, hit: u64, ms: f64| json!({"queryid": id, "query": query, "calls": calls, "total_exec_time": ms, "rows": rows, "shared_blks_hit": hit, "shared_blks_read": 0, "max_exec_time": 1.0, "shared_blk_read_time": 0.0});
    write(
        "pg-after.json",
        json!({
            "track_io_timing": "on",
            "statements": [row(1, "SELECT busy", 1000, 1000, 10, 900.0), row(2, "SELECT empty", 5000, 0, 90000, 50.0), row(3, "SELECT few", 50, 0, 1, 1.0), row(4, "BEGIN", 49000, 0, 0, 5.0), row(5, "  set local lock_timeout = 1", 49000, 0, 0, 5.0)],
            "tables": [{"name": "public.t", "seq_scan": 3, "seq_tup_read": 77, "idx_scan": 0, "idx_tup_fetch": 0, "n_tup_ins": 0, "n_tup_upd": 0, "n_tup_del": 0, "n_tup_hot_upd": 0, "n_dead_tup": 12}],
            "indexes": [{"name": "public.t_unused", "tbl": "t", "idx_scan": 0, "idx_tup_read": 0, "idx_tup_fetch": 0}]
        })
        .to_string(),
    );
    write(
        "wait-samples.jsonl",
        json!({"t": 0.0, "rows": [{"state": "active", "wait_event_type": "IO", "wait_event": "DataFileRead", "n": 4}]})
            .to_string(),
    );
    write(PLANS_FILE, "plans".to_string());
    let report = load(&dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(report.plans_file.as_deref(), Some("pg-plans.txt"));
    let markdown = markdown("test", &report);
    let blocks = markdown
        .split("## Top statements by total shared blocks")
        .nth(1)
        .expect("the blocks ranking");
    assert!(
        blocks.find("SELECT empty").unwrap() < blocks.find("SELECT busy").unwrap(),
        "ranked by blocks: {markdown}"
    );
    let empty = markdown
        .split("## Mostly empty statements")
        .nth(1)
        .expect("the mostly empty listing");
    let empty = empty.split("\n## ").next().unwrap();
    assert!(empty.contains("SELECT empty"), "{markdown}");
    assert!(
        !empty.contains("SELECT busy") && !empty.contains("SELECT few"),
        "{markdown}"
    );
    assert!(
        !empty.contains("BEGIN") && !empty.contains("lock_timeout"),
        "utility statements are not listed: {markdown}"
    );
    assert!(markdown.contains("`track_io_timing` = on"), "{markdown}");
    assert!(markdown.contains("| public.t | 3 | 77 |"), "{markdown}");
    assert!(markdown.contains("- public.t_unused"), "{markdown}");
    assert!(markdown.contains("| active | IO | DataFileRead | 4 |"), "{markdown}");
    assert!(markdown.contains("A 5 s sample under-counts short waits"), "{markdown}");
    assert!(markdown.contains("[pg-plans.txt](pg-plans.txt)"), "{markdown}");
    assert!(markdown.contains("track_io_timing"), "{markdown}");
}

#[test]
fn utility_statements_are_recognised_by_their_first_word() {
    for query in [
        "BEGIN",
        "begin;",
        "COMMIT",
        "ROLLBACK",
        "SAVEPOINT a",
        "RELEASE a",
        "SET LOCAL x = 1",
        " \n SET search_path = a",
        "START TRANSACTION",
        "DEALLOCATE ALL",
    ] {
        assert!(is_utility_statement(query), "{query}");
    }
    for query in [
        "SELECT 1",
        "SETTLE",
        "INSERT INTO t VALUES (1)",
        "WITH s AS (SELECT 1) SELECT * FROM s",
        "UPDATE t SET a = 1",
        "",
    ] {
        assert!(!is_utility_statement(query), "{query}");
    }
}

#[test]
fn an_old_run_directory_reports_track_io_timing_as_unknown() {
    let dir = std::env::temp_dir().join(format!("loadgen-report-{}-{}", std::process::id(), line!()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("pg-after.json"), json!({"statements": []}).to_string()).unwrap();
    let report = load(&dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(report.pg.track_io_timing, None);
    let markdown = markdown("test", &report);
    assert!(markdown.contains("`track_io_timing` = unknown"), "{markdown}");
    assert!(!markdown.contains("`track_io_timing` = on"), "{markdown}");
}

#[test]
fn statement_deltas_pair_rows_by_queryid_toplevel_and_userid() {
    let row = |toplevel: bool, userid: u64, calls: u64| json!({"queryid": 5, "userid": userid, "toplevel": toplevel, "query": "Q", "calls": calls, "total_exec_time": calls as f64, "rows": 0, "shared_blks_hit": 0, "shared_blks_read": 0, "max_exec_time": 1.0});
    let before = json!({"statements": [row(true, 10, 100), row(false, 10, 1000), row(true, 11, 7)]});
    let after = json!({"statements": [row(true, 10, 150), row(false, 10, 1010), row(true, 11, 7), row(true, 12, 4)]});
    let mut calls: Vec<f64> = pg_delta(&before, &after).statements.iter().map(|s| s.calls).collect();
    calls.sort_by(f64::total_cmp);
    assert_eq!(calls, vec![4.0, 10.0, 50.0]);
    // A directory recorded before those columns existed still pairs by queryid.
    let old = |calls: u64| json!({"queryid": 5, "query": "Q", "calls": calls, "total_exec_time": 1.0, "rows": 0, "shared_blks_hit": 0, "shared_blks_read": 0, "max_exec_time": 1.0});
    let delta = pg_delta(&json!({"statements": [old(3)]}), &json!({"statements": [old(10)]}));
    assert_eq!(delta.statements[0].calls, 7.0);
}

#[test]
fn a_recorded_plans_failure_shows_in_the_report() {
    let dir = std::env::temp_dir().join(format!("loadgen-report-{}-{}", std::process::id(), line!()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(PLANS_ERROR_FILE),
        "loadgen run: write pg-plans.txt: disk full\n",
    )
    .unwrap();
    let report = load(&dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(report.plans_file, None);
    let markdown = markdown("test", &report);
    assert!(
        markdown.contains("the explain pass failed") && markdown.contains("disk full"),
        "{markdown}"
    );
}

#[test]
fn a_plans_failure_shows_even_when_a_partial_plans_file_exists() {
    let dir = std::env::temp_dir().join(format!("loadgen-report-{}-{}", std::process::id(), line!()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(PLANS_FILE), "partial").unwrap();
    std::fs::write(
        dir.join(PLANS_ERROR_FILE),
        "loadgen run: write pg-plans.txt: disk full\n",
    )
    .unwrap();
    let report = load(&dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(report.plans_file.as_deref(), Some("pg-plans.txt"));
    let markdown = markdown("test", &report);
    assert!(
        markdown.contains("the explain pass failed")
            && markdown.contains("disk full")
            && markdown.contains("partial or incomplete"),
        "{markdown}"
    );
}

#[test]
fn process_usage_sums_generators_per_tick_inside_the_window() {
    let every = crate::run::SAMPLE_EVERY.as_millis() as u64;
    // The window is ticks 1 to 4. The tick-1 rows cover 0 to tick 1, so they start before it; the tick-2 rows
    // cover tick 1 to tick 2, which is the first interval wholly inside it. Tick 5 ends after it.
    let window = Some((every, 4 * every));
    let rows = [
        json!({"t_ms": every, "role": "server", "pid": 10, "cpu_pct": 50.0}),
        json!({"t_ms": every, "role": "generator", "pid": 11, "cpu_pct": 5.0}),
        json!({"t_ms": every + 1, "role": "server", "pid": 10, "cpu_pct": 77.0}),
        json!({"t_ms": 2 * every, "role": "server", "pid": 10, "cpu_pct": 90.0}),
        json!({"t_ms": 2 * every, "role": "generator", "pid": 11, "cpu_pct": 20.0}),
        json!({"t_ms": 2 * every, "role": "generator", "pid": 12, "cpu_pct": 30.0}),
        json!({"t_ms": 4 * every, "role": "server", "pid": 10, "cpu_pct": 100.0}),
        json!({"t_ms": 4 * every, "role": "generator", "pid": 11, "cpu_pct": 10.0}),
        json!({"t_ms": 4 * every, "role": "smoke", "pid": 13, "cpu_pct": 99.0}),
        json!({"t_ms": 5 * every, "role": "server", "pid": 10, "cpu_pct": 10.0}),
    ];
    let jsonl: String = rows.iter().map(|row| format!("{row}\n")).collect::<String>() + "not json\n";
    let steady = process_usage(&jsonl, window);
    assert_eq!(
        steady.server,
        Some(CpuUsage {
            processes: 1,
            samples: 2,
            cpu_mean_pct: 95.0,
            cpu_max_pct: 100.0
        })
    );
    assert_eq!(
        steady.generators,
        Some(CpuUsage {
            processes: 2,
            samples: 2,
            cpu_mean_pct: 30.0,
            cpu_max_pct: 50.0
        })
    );
    let whole = process_usage(&jsonl, None);
    assert_eq!(whole.server.unwrap().samples, 5);
    assert_eq!(whole.generators.unwrap().samples, 3);
    assert_eq!(process_usage("", None), ProcessUsage::default());
}

#[test]
fn the_steady_window_runs_from_the_ramp_end_to_the_deadline() {
    let config = |users: u64, ramp: u64, duration: u64| json!({"args": {"users_per_generator": users, "ramp_per_generator": ramp, "duration_secs": duration}});
    assert_eq!(steady_window_ms(&config(1000, 300, 60)), Some((4000, 60_000)));
    assert_eq!(
        steady_window_ms(&config(1000, 10, 60)),
        None,
        "a ramp past the deadline leaves no steady window"
    );
    assert_eq!(steady_window_ms(&config(1000, 0, 60)), None);
    assert_eq!(steady_window_ms(&json!({})), None);
}

fn op(front: Front, name: &str, micros: &[u64], outcomes: &[(&str, u64)]) -> OpReport {
    let mut histogram = new_histogram();
    for value in micros {
        histogram.record(*value).unwrap();
    }
    OpReport::new(
        front,
        name,
        &histogram,
        outcomes
            .iter()
            .map(|(label, count)| (label.to_string(), *count))
            .collect(),
    )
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
        users_stopped_by_close: stopped.iter().map(|(code, count)| (code.to_string(), *count)).collect(),
    }
}

fn generator(host: &str, ws_stopped: &[(&str, u64)], quic_micros: &[u64]) -> GenReport {
    GenReport {
        host: host.to_string(),
        users_planned: 10,
        users_started: 9,
        users_setup: 8,
        fronts: vec![front(Front::Quic, 4, &[]), front(Front::Ws, 3, ws_stopped)],
        ops: vec![
            op(Front::Http, "wallet.get", &[1000, 2000], &[("ok", 2)]),
            op(
                Front::Quic,
                "storage.put",
                quic_micros,
                &[("ok", quic_micros.len() as u64 - 1), ("http_429", 1)],
            ),
            op(Front::Ws, "setup.createGuest", &[500], &[("ok", 1)]),
        ],
        refresh: vec![RefreshReport {
            retries: 1,
            calls: op(
                Front::Ws,
                "accounts.refresh",
                &[700, 900],
                &[("ok", 1), ("rate_limited", 1)],
            ),
        }],
        windows: vec![
            window(WINDOW_START, Front::Quic, 10, 1, 50_000),
            window(WINDOW_START + WINDOW_MS, Front::Ws, 4, 0, 8_000),
        ],
    }
}

// 22:13:20 UTC.
const WINDOW_START: u64 = 1_700_000_000_000;

fn window(start_unix_ms: u64, front: Front, calls: u64, failures: u64, latency_us_sum: u64) -> WindowReport {
    WindowReport {
        start_unix_ms,
        front,
        calls,
        failures,
        latency_us_sum,
    }
}

#[test]
fn windows_merge_by_start_and_front_across_generators() {
    let mut b = generator("b", &[], &[1]);
    b.windows.push(window(WINDOW_START, Front::Http, 3, 3, 9_000));
    b.windows
        .push(window(WINDOW_START + 2 * WINDOW_MS, Front::Quic, 1, 0, 100));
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
    assert_eq!(
        (merged.users_planned, merged.users_started, merged.users_setup),
        (20, 18, 16)
    );
    assert_eq!(merged.fronts.len(), 2);
    let ws = merged.fronts.iter().find(|front| front.front == Front::Ws).unwrap();
    assert_eq!(ws.connections, 6);
    assert_eq!(ws.redials, 6);
    assert_eq!(ws.push_messages, 10);
    assert_eq!(
        ws.users_stopped_by_close,
        BTreeMap::from([("1011".to_string(), 1), ("4001".to_string(), 3)])
    );
    let quic = merged.ops.iter().find(|op| op.front == Front::Quic).unwrap();
    assert_eq!(quic.count, 5);
    assert_eq!(
        quic.outcomes,
        BTreeMap::from([("http_429".to_string(), 2), ("ok".to_string(), 3)])
    );
    assert!(quic.max_us >= 50_000);
    assert_eq!(quic.decode_histogram().unwrap().len(), 5);
    assert_eq!(merged.ops.iter().find(|op| op.front == Front::Http).unwrap().count, 4);
    assert_eq!(merged.refresh.len(), 1);
    assert_eq!((merged.refresh[0].calls.count, merged.refresh[0].retries), (4, 2));
    assert_eq!(
        merged.refresh[0].calls.outcomes,
        BTreeMap::from([("ok".to_string(), 2), ("rate_limited".to_string(), 2)])
    );
}

#[test]
fn load_builds_the_report_from_a_run_directory() {
    let dir = std::env::temp_dir().join(format!("loadgen-report-{}-{}", std::process::id(), line!()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("smoke")).unwrap();
    let write = |name: &str, text: String| std::fs::write(dir.join(name), text).unwrap();
    write(
        "gen-a.json",
        serde_json::to_string(&generator("a", &[], &[100, 200])).unwrap(),
    );
    write(
        "gen-b.json",
        serde_json::to_string(&generator("b", &[], &[300])).unwrap(),
    );
    write(
        "smoke/gen-c.json",
        serde_json::to_string(&generator("c", &[], &[1])).unwrap(),
    );
    write("metrics-before.txt", BEFORE.to_string());
    write("metrics-after.txt", AFTER.to_string());
    // 2026-12-02 12:00:00 and 12:00:05 UTC.
    write("metrics-samples.jsonl", "{\"unix_ms\":1764676800000,\"http_requests_total\":15}\n{\"unix_ms\":1764676805000,\"http_requests_total\":65}\n".to_string());
    write(
        "generators.json",
        serde_json::to_string(&vec![GenExit {
            name: "gen-0".to_string(),
            state: "exited".to_string(),
            exit_code: Some(0),
        }])
        .unwrap(),
    );
    // The shape `run::config_json` writes.
    write(
        "config.json",
        json!({
            "args": {"users": 20, "users_per_generator": 10, "ramp_per_generator": 5, "duration_secs": 10},
            "stack": {"os": "windows", "server_cpu": 15, "server_siblings": "14-15", "generator_cpus": "0-13"},
            "ports": {"http": 18080, "quic": "127.0.0.1:19100"},
            "udp_buffers": "n/a",
        })
        .to_string(),
    );
    // Steady window 2 s to 10 s: the 1 s row is the ramp, the 5 s rows' interval starts in the ramp, and only
    // the 10 s rows count.
    assert_eq!(
        crate::run::SAMPLE_EVERY.as_millis(),
        5000,
        "the rows below are one sample interval apart"
    );
    write(
        PROCESS_STATS_FILE,
        [
            json!({"t_ms": 1000, "role": "server", "pid": 10, "cpu_pct": 20.0}),
            json!({"t_ms": 5000, "role": "server", "pid": 10, "cpu_pct": 60.0}),
            json!({"t_ms": 10_000, "role": "server", "pid": 10, "cpu_pct": 97.5}),
            json!({"t_ms": 10_000, "role": "generator", "pid": 11, "cpu_pct": 40.0}),
            json!({"t_ms": 10_000, "role": "generator", "pid": 12, "cpu_pct": 60.0}),
        ]
        .iter()
        .map(|row| format!("{row}\n"))
        .collect(),
    );
    let report = load(&dir).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(report.load.generators, vec!["a", "b"]);
    assert_eq!(report.http_throughput.len(), 1);
    assert_eq!(report.http_throughput[0].per_sec, 10.0);
    assert_eq!(report.http_server_duration.requests, 100.0);
    assert_eq!(
        report.counters_delta["http_requests_total{method=\"GET\",route=\"/a\",status=\"200\"}"],
        100.0
    );
    assert!(!report
        .counters_delta
        .contains_key("http_requests_total{method=\"POST\",route=\"/b,c\",status=\"200\"}"));
    assert_eq!(report.generator_exits.len(), 1);
    assert_eq!(report.config["args"]["users"], 20);
    assert!(report.pg.statements.is_empty());
    assert_eq!(report.processes.window_ms, Some((2000, 10_000)));
    let markdown = markdown("test", &report);
    assert!(
        markdown.contains("| quic | storage.put | 3 | http_429=2 ok=1 |"),
        "{markdown}"
    );
    assert!(markdown.contains("| from (UTC) | to (UTC) | requests | per s |\n| --- | --- | --- | --- |\n| 12:00:00 | 12:00:05 | 50 | 10.0 |\n"), "{markdown}");
    assert!(
        markdown.contains("Server: pinned to CPU 15 (its core's CPUs: 14-15); generators on CPUs 0-13; OS windows."),
        "{markdown}"
    );
    assert!(
        markdown.contains("Postgres and other host processes are not kept off CPU 15."),
        "{markdown}"
    );
    assert!(
        markdown.contains("Ports: http 18080, quic 127.0.0.1:19100. UDP buffer caps: n/a."),
        "{markdown}"
    );
    assert!(
        markdown.contains("## Processes (process-stats.jsonl, the steady window, 2 s to 10 s after the drive started)"),
        "{markdown}"
    );
    assert!(
        markdown.contains("| server | 1 | 1 | 97.5 | 97.5 |\n| generators | 2 | 1 | 100.0 | 100.0 |\n"),
        "{markdown}"
    );
    assert!(markdown.contains("| gen-0 | exited | 0 |"), "{markdown}");
    for gone in [
        "docker",
        "Containers",
        "perf",
        "CPU profile",
        "Server CPU limit",
        "Network:",
    ] {
        assert!(!markdown.contains(gone), "{gone} is gone: {markdown}");
    }
    assert!(markdown.contains("| ws | setup.createGuest | 2 | ok=2 |"), "{markdown}");
    assert!(markdown.contains("A `setup.*` op is a user's setup call"), "{markdown}");
    assert!(markdown.contains("## Session refresh (client-side ms)"), "{markdown}");
    assert!(markdown.contains("| ws | 4 | 2 | ok=2 rate_limited=2 |"), "{markdown}");
    assert!(
        !markdown.contains("| ws | accounts.refresh |"),
        "a refresh is not an op row: {markdown}"
    );
    assert!(
        markdown.contains("## Throughput per 5 s window and front (client-side, loop ops only)"),
        "{markdown}"
    );
    assert!(
        markdown.contains("| 22:13:20 | quic | 20 | 4.0 | 10.0 | 5.0 |"),
        "{markdown}"
    );
    assert!(
        markdown.contains("| 22:13:25 | ws | 8 | 1.6 | 0.0 | 2.0 |"),
        "{markdown}"
    );
    assert!(
        markdown.contains("## HTTP throughput per 5 s window (server-side http_requests_total)"),
        "the server-side table stays: {markdown}"
    );
}
