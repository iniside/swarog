//! The pure half of `loadgen run`: it reads a finished run directory and builds the report from its files.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::fronts::Front;
use crate::stats::{FrontReport, GenReport, OpReport, RefreshReport, WindowReport, WINDOW_MS};

pub const PROJECT: &str = "swarog-loadgen";
pub const HTTP_REQUESTS: &str = "http_requests_total";
const HTTP_DURATION: &str = "http_request_duration_seconds";

#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub name: String,
    pub labels: BTreeMap<String, String>,
    pub value: f64,
}

impl Series {
    pub fn key(&self) -> String {
        if self.labels.is_empty() {
            return self.name.clone();
        }
        let labels: Vec<String> = self.labels.iter().map(|(key, value)| format!("{key}={value:?}")).collect();
        format!("{}{{{}}}", self.name, labels.join(","))
    }
}

pub fn parse_prometheus(text: &str) -> Vec<Series> {
    text.lines().filter_map(parse_sample).collect()
}

fn parse_sample(line: &str) -> Option<Series> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let space = line.find(char::is_whitespace)?;
    let (name, labels, rest) = match line.find('{') {
        Some(open) if open < space => {
            let (labels, consumed) = parse_labels(&line[open + 1..])?;
            (&line[..open], labels, &line[open + 1 + consumed..])
        }
        _ => (&line[..space], BTreeMap::new(), &line[space..]),
    };
    let value = rest.split_whitespace().next()?.parse::<f64>().ok()?;
    Some(Series { name: name.to_string(), labels, value })
}

fn parse_labels(text: &str) -> Option<(BTreeMap<String, String>, usize)> {
    let mut labels = BTreeMap::new();
    let mut chars = text.char_indices().peekable();
    loop {
        while chars.peek().is_some_and(|(_, c)| *c == ',' || c.is_whitespace()) {
            chars.next();
        }
        let (index, first) = chars.next()?;
        if first == '}' {
            return Some((labels, index + 1));
        }
        let mut key = String::from(first);
        loop {
            let (_, c) = chars.next()?;
            if c == '=' {
                break;
            }
            key.push(c);
        }
        if chars.next()?.1 != '"' {
            return None;
        }
        let mut value = String::new();
        loop {
            match chars.next()?.1 {
                '\\' => match chars.next()?.1 {
                    'n' => value.push('\n'),
                    other => value.push(other),
                },
                '"' => break,
                other => value.push(other),
            }
        }
        labels.insert(key.trim().to_string(), value);
    }
}

pub fn prometheus_delta(before: &[Series], after: &[Series]) -> Vec<Series> {
    let base: HashMap<String, f64> = before.iter().map(|series| (series.key(), series.value)).collect();
    after
        .iter()
        .map(|series| Series { value: series.value - base.get(&series.key()).copied().unwrap_or(0.0), ..series.clone() })
        .collect()
}

pub fn counter_sum(series: &[Series], name: &str) -> f64 {
    series.iter().filter(|series| series.name == name).map(|series| series.value).sum()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HttpDuration {
    pub requests: f64,
    pub mean_ms: Option<f64>,
    pub p50_ms_at_most: Option<f64>,
    pub p95_ms_at_most: Option<f64>,
    pub p99_ms_at_most: Option<f64>,
}

pub fn http_duration(delta: &[Series]) -> HttpDuration {
    let count = counter_sum(delta, &format!("{HTTP_DURATION}_count"));
    let sum = counter_sum(delta, &format!("{HTTP_DURATION}_sum"));
    let bucket_name = format!("{HTTP_DURATION}_bucket");
    let mut by_le: BTreeMap<String, f64> = BTreeMap::new();
    for series in delta.iter().filter(|series| series.name == bucket_name) {
        if let Some(le) = series.labels.get("le") {
            *by_le.entry(le.clone()).or_insert(0.0) += series.value;
        }
    }
    let mut buckets: Vec<(f64, f64)> = by_le.into_iter().filter_map(|(le, total)| le.parse::<f64>().ok().map(|le| (le, total))).collect();
    buckets.sort_by(|a, b| a.0.total_cmp(&b.0));
    let quantile = |q: f64| -> Option<f64> {
        if count <= 0.0 {
            return None;
        }
        buckets.iter().find(|(_, total)| *total >= q * count).map(|(le, _)| *le).filter(|le| le.is_finite()).map(|le| le * 1000.0)
    };
    HttpDuration {
        requests: count,
        mean_ms: (count > 0.0).then(|| sum / count * 1000.0),
        p50_ms_at_most: quantile(0.50),
        p95_ms_at_most: quantile(0.95),
        p99_ms_at_most: quantile(0.99),
    }
}

/// The key of a metrics sample's read time, in Unix ms.
pub const SAMPLE_UNIX_MS: &str = "unix_ms";

/// The server-side request count between two consecutive metrics samples, bounded by their Unix ms
/// read times.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub start_unix_ms: u64,
    pub end_unix_ms: u64,
    pub requests: f64,
    pub per_sec: f64,
}

/// One window per consecutive pair of `(unix ms, request counter)` samples.
pub fn throughput(samples: &[(u64, f64)]) -> Vec<Window> {
    samples
        .windows(2)
        .filter(|pair| pair[1].0 > pair[0].0)
        .map(|pair| {
            let requests = pair[1].1 - pair[0].1;
            let secs = (pair[1].0 - pair[0].0) as f64 / 1000.0;
            Window { start_unix_ms: pair[0].0, end_unix_ms: pair[1].0, requests, per_sec: requests / secs }
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StatementDelta {
    pub queryid: String,
    pub query: String,
    pub calls: f64,
    pub total_ms: f64,
    pub mean_ms: f64,
    pub max_ms: f64,
    pub rows: f64,
    pub shared_blks_hit: f64,
    pub shared_blks_read: f64,
    /// `shared_blk_read_time` (the PG17 name) delta in ms; zero unless `track_io_timing` is on.
    #[serde(default)]
    pub blk_read_time_ms: f64,
}

impl StatementDelta {
    pub fn rows_per_call(&self) -> f64 {
        if self.calls > 0.0 { self.rows / self.calls } else { 0.0 }
    }

    /// Shared blocks touched: hit plus read.
    pub fn blocks(&self) -> f64 {
        self.shared_blks_hit + self.shared_blks_read
    }

    pub fn blocks_per_call(&self) -> f64 {
        if self.calls > 0.0 { self.blocks() / self.calls } else { 0.0 }
    }

    /// Blocks per returned row; `None` when the statement returned no rows, where the ratio is undefined.
    pub fn blocks_per_row(&self) -> Option<f64> {
        (self.rows > 0.0).then(|| self.blocks() / self.rows)
    }
}

/// One table's `pg_stat_user_tables` counters as a delta over the drive window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TableDelta {
    pub name: String,
    pub seq_scan: f64,
    pub seq_tup_read: f64,
    pub idx_scan: f64,
    pub idx_tup_fetch: f64,
    pub n_tup_ins: f64,
    pub n_tup_upd: f64,
    pub n_tup_del: f64,
    pub n_tup_hot_upd: f64,
    /// A gauge: the value after the run, not a delta.
    pub n_dead_tup: f64,
}

/// One index's `pg_stat_user_indexes` counters as a delta over the drive window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IndexDelta {
    pub name: String,
    pub table: String,
    pub idx_scan: f64,
    pub idx_tup_read: f64,
    pub idx_tup_fetch: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PgDelta {
    pub database: BTreeMap<String, f64>,
    pub gauges: BTreeMap<String, Gauge>,
    pub statements: Vec<StatementDelta>,
    /// Sorted by `seq_tup_read`, largest first.
    #[serde(default)]
    pub tables: Vec<TableDelta>,
    /// Sorted by `idx_scan`, largest first.
    #[serde(default)]
    pub indexes: Vec<IndexDelta>,
    pub activity_before: Value,
    pub activity_after: Value,
    /// `current_setting('track_io_timing')` as the run recorded it; `None` for a run directory from before that.
    #[serde(default)]
    pub track_io_timing: Option<String>,
}

/// A `pg_stat_database` field read at both snapshots rather than subtracted.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Gauge {
    pub before: f64,
    pub after: f64,
}

/// The `pg_stat_database` fields that hold a current value, not a running count.
const PG_GAUGES: &[&str] = &["numbackends"];

fn number(value: &Value, field: &str) -> f64 {
    value.get(field).and_then(Value::as_f64).unwrap_or(0.0)
}

/// What identifies one `pg_stat_statements` row: with `pg_stat_statements.track = all` one queryid has a row per
/// `toplevel` and per `userid`. A snapshot from before those columns were recorded lacks them; the missing parts
/// are empty in the key, so such a directory still pairs its rows by queryid.
fn statement_key(row: &Value) -> (String, String, String) {
    let part = |field: &str| row.get(field).map(Value::to_string).unwrap_or_default();
    (part("queryid"), part("toplevel"), part("userid"))
}

/// Whether `query` is a utility statement (transaction control, `SET`, ...) that carries no workload of its own.
pub fn is_utility_statement(query: &str) -> bool {
    const UTILITY: &[&str] = &["BEGIN", "START", "COMMIT", "END", "ROLLBACK", "ABORT", "SAVEPOINT", "RELEASE", "SET", "RESET", "SHOW", "DISCARD", "DEALLOCATE", "PREPARE"];
    let word = query.trim_start().split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or_default();
    UTILITY.iter().any(|keyword| word.eq_ignore_ascii_case(keyword))
}

pub fn pg_delta(before: &Value, after: &Value) -> PgDelta {
    let mut database = BTreeMap::new();
    let mut gauges = BTreeMap::new();
    if let Some(fields) = after.get("database").and_then(Value::as_object) {
        let base = before.get("database").cloned().unwrap_or(Value::Null);
        for (field, value) in fields {
            let Some(value) = value.as_f64() else { continue };
            if PG_GAUGES.contains(&field.as_str()) {
                gauges.insert(field.clone(), Gauge { before: number(&base, field), after: value });
            } else {
                database.insert(field.clone(), value - number(&base, field));
            }
        }
    }
    let statements_of = |snapshot: &Value| -> Vec<Value> { snapshot.get("statements").and_then(Value::as_array).cloned().unwrap_or_default() };
    let base: HashMap<(String, String, String), Value> = statements_of(before).into_iter().map(|row| (statement_key(&row), row)).collect();
    let mut statements: Vec<StatementDelta> = statements_of(after)
        .iter()
        .map(|row| {
            let queryid = row.get("queryid").map(Value::to_string).unwrap_or_default();
            let prior = base.get(&statement_key(row)).cloned().unwrap_or(Value::Null);
            let delta = |field: &str| number(row, field) - number(&prior, field);
            let calls = delta("calls");
            let total_ms = delta("total_exec_time");
            StatementDelta {
                query: row.get("query").and_then(Value::as_str).unwrap_or_default().to_string(),
                queryid,
                calls,
                total_ms,
                mean_ms: if calls > 0.0 { total_ms / calls } else { 0.0 },
                max_ms: number(row, "max_exec_time"),
                rows: delta("rows"),
                shared_blks_hit: delta("shared_blks_hit"),
                shared_blks_read: delta("shared_blks_read"),
                blk_read_time_ms: delta("shared_blk_read_time"),
            }
        })
        .filter(|statement| statement.calls > 0.0)
        .collect();
    statements.sort_by(|a, b| b.total_ms.total_cmp(&a.total_ms));
    let (tables, indexes) = table_and_index_deltas(before, after);
    PgDelta {
        track_io_timing: after.get("track_io_timing").and_then(Value::as_str).map(str::to_string),
        database,
        gauges,
        statements,
        tables,
        indexes,
        activity_before: before.get("activity").cloned().unwrap_or(Value::Null),
        activity_after: after.get("activity").cloned().unwrap_or(Value::Null),
    }
}

fn rows_of(snapshot: &Value, key: &str) -> Vec<Value> {
    snapshot.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn name_of(row: &Value, field: &str) -> String {
    row.get(field).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn table_and_index_deltas(before: &Value, after: &Value) -> (Vec<TableDelta>, Vec<IndexDelta>) {
    let base_tables: HashMap<String, Value> = rows_of(before, "tables").into_iter().map(|row| (name_of(&row, "name"), row)).collect();
    let mut tables: Vec<TableDelta> = rows_of(after, "tables")
        .iter()
        .map(|row| {
            let name = name_of(row, "name");
            let prior = base_tables.get(&name).cloned().unwrap_or(Value::Null);
            let delta = |field: &str| number(row, field) - number(&prior, field);
            TableDelta {
                seq_scan: delta("seq_scan"),
                seq_tup_read: delta("seq_tup_read"),
                idx_scan: delta("idx_scan"),
                idx_tup_fetch: delta("idx_tup_fetch"),
                n_tup_ins: delta("n_tup_ins"),
                n_tup_upd: delta("n_tup_upd"),
                n_tup_del: delta("n_tup_del"),
                n_tup_hot_upd: delta("n_tup_hot_upd"),
                n_dead_tup: number(row, "n_dead_tup"),
                name,
            }
        })
        .collect();
    tables.sort_by(|a, b| b.seq_tup_read.total_cmp(&a.seq_tup_read).then_with(|| a.name.cmp(&b.name)));
    let base_indexes: HashMap<String, Value> = rows_of(before, "indexes").into_iter().map(|row| (name_of(&row, "name"), row)).collect();
    let mut indexes: Vec<IndexDelta> = rows_of(after, "indexes")
        .iter()
        .map(|row| {
            let name = name_of(row, "name");
            let prior = base_indexes.get(&name).cloned().unwrap_or(Value::Null);
            let delta = |field: &str| number(row, field) - number(&prior, field);
            IndexDelta { table: name_of(row, "tbl"), idx_scan: delta("idx_scan"), idx_tup_read: delta("idx_tup_read"), idx_tup_fetch: delta("idx_tup_fetch"), name }
        })
        .collect();
    indexes.sort_by(|a, b| b.idx_scan.total_cmp(&a.idx_scan).then_with(|| a.name.cmp(&b.name)));
    (tables, indexes)
}

/// How many backends sat in one (state, wait event) over every wait sample.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WaitCount {
    pub state: String,
    pub wait_event_type: String,
    pub wait_event: String,
    pub count: u64,
}

/// What `wait-samples.jsonl` holds: one line per tick, `{"t": secs, "rows": [{state, wait_event_type, wait_event, n}]}`.
/// Returns the counts summed per (state, wait_event_type, wait_event), largest first, and the number of ticks read.
pub fn wait_totals(jsonl: &str) -> (Vec<WaitCount>, u64) {
    let mut totals: BTreeMap<(String, String, String), u64> = BTreeMap::new();
    let mut ticks = 0;
    for line in jsonl.lines().filter(|line| !line.trim().is_empty()) {
        let Ok(sample) = serde_json::from_str::<Value>(line) else { continue };
        ticks += 1;
        for row in sample.get("rows").and_then(Value::as_array).into_iter().flatten() {
            let part = |field: &str| row.get(field).and_then(Value::as_str).unwrap_or("-").to_string();
            let count = row.get("n").and_then(Value::as_u64).unwrap_or(0);
            *totals.entry((part("state"), part("wait_event_type"), part("wait_event"))).or_insert(0) += count;
        }
    }
    let mut counts: Vec<WaitCount> = totals
        .into_iter()
        .map(|((state, wait_event_type, wait_event), count)| WaitCount { state, wait_event_type, wait_event, count })
        .collect();
    counts.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| (&a.state, &a.wait_event_type, &a.wait_event).cmp(&(&b.state, &b.wait_event_type, &b.wait_event))));
    (counts, ticks)
}

/// One statement's entry in `pg-plans.txt`: its plan, or the error that kept it from being explained.
pub fn plan_entry(rank: usize, statement: &StatementDelta, plan: &Result<String, String>) -> String {
    let query = statement.query.split_whitespace().collect::<Vec<_>>().join(" ");
    let body = match plan {
        Ok(plan) => plan.trim_end().to_string(),
        Err(err) => format!("EXPLAIN failed: {}", err.trim()),
    };
    format!("-- #{rank}: {:.1} ms over {} calls\n-- {query}\n{body}\n\n", statement.total_ms, statement.calls)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub samples: u64,
    pub cpu_peak_pct: f64,
    pub cpu_mean_pct: f64,
    pub mem_peak_bytes: f64,
    pub mem_mean_bytes: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DockerUsage {
    pub server: Option<Usage>,
    pub postgres: Option<Usage>,
    pub generators: Option<Usage>,
}

pub fn parse_bytes(text: &str) -> Option<f64> {
    let text = text.trim();
    let split = text.find(|c: char| c.is_ascii_alphabetic())?;
    let (number, unit) = text.split_at(split);
    let scale = match unit.trim() {
        "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    number.trim().parse::<f64>().ok().map(|number| number * scale)
}

fn role(name: &str) -> Option<&'static str> {
    let service = name.strip_prefix(PROJECT).and_then(|rest| rest.strip_prefix('-')).unwrap_or(name);
    if service.starts_with("server-") {
        Some("server")
    } else if service.starts_with("postgres-") {
        Some("postgres")
    } else if service.starts_with("loadgen-") {
        Some("generators")
    } else {
        None
    }
}

pub fn docker_usage(jsonl: &str) -> DockerUsage {
    let mut per_role: BTreeMap<&'static str, BTreeMap<u64, (f64, f64)>> = BTreeMap::new();
    for line in jsonl.lines().filter(|line| !line.trim().is_empty()) {
        let Ok(sample) = serde_json::from_str::<Value>(line) else { continue };
        let Some(role) = sample.get("Name").and_then(Value::as_str).and_then(role) else { continue };
        let at = (number(&sample, "t") * 1000.0) as u64;
        let cpu = sample.get("CPUPerc").and_then(Value::as_str).and_then(|text| text.trim().trim_end_matches('%').parse::<f64>().ok()).unwrap_or(0.0);
        let mem = sample
            .get("MemUsage")
            .and_then(Value::as_str)
            .and_then(|text| text.split('/').next())
            .and_then(parse_bytes)
            .unwrap_or(0.0);
        let slot = per_role.entry(role).or_default().entry(at).or_insert((0.0, 0.0));
        slot.0 += cpu;
        slot.1 += mem;
    }
    let usage = |role: &str| -> Option<Usage> {
        let points = per_role.get(role)?;
        let samples = points.len() as f64;
        Some(Usage {
            samples: points.len() as u64,
            cpu_peak_pct: points.values().map(|point| point.0).fold(0.0, f64::max),
            cpu_mean_pct: points.values().map(|point| point.0).sum::<f64>() / samples,
            mem_peak_bytes: points.values().map(|point| point.1).fold(0.0, f64::max),
            mem_mean_bytes: points.values().map(|point| point.1).sum::<f64>() / samples,
        })
    };
    DockerUsage { server: usage("server"), postgres: usage("postgres"), generators: usage("generators") }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Merged {
    pub generators: Vec<String>,
    pub players_planned: u64,
    pub players_started: u64,
    pub players_setup: u64,
    pub fronts: Vec<FrontReport>,
    pub ops: Vec<OpReport>,
    pub refresh: Vec<RefreshReport>,
    /// Every generator's windows summed by (window start, front), in that order.
    pub windows: Vec<WindowReport>,
}

pub fn merge_generators(reports: &[GenReport]) -> Result<Merged, String> {
    let mut merged = Merged {
        generators: Vec::new(),
        players_planned: 0,
        players_started: 0,
        players_setup: 0,
        fronts: Vec::new(),
        ops: Vec::new(),
        refresh: Vec::new(),
        windows: Vec::new(),
    };
    let mut fronts: BTreeMap<Front, FrontReport> = BTreeMap::new();
    let mut windows: BTreeMap<(u64, Front), WindowReport> = BTreeMap::new();
    let mut ops: BTreeMap<(Front, String), OpReport> = BTreeMap::new();
    let mut refresh: BTreeMap<Front, RefreshReport> = BTreeMap::new();
    for report in reports {
        merged.generators.push(report.host.clone());
        merged.players_planned += report.players_planned;
        merged.players_started += report.players_started;
        merged.players_setup += report.players_setup;
        for front in &report.fronts {
            let Some(total) = fronts.get_mut(&front.front) else {
                fronts.insert(front.front, front.clone());
                continue;
            };
            total.connections += front.connections;
            total.connect_failures_outside_calls += front.connect_failures_outside_calls;
            total.reconnects_after_close += front.reconnects_after_close;
            total.redials += front.redials;
            total.session_rebinds += front.session_rebinds;
            total.push_messages += front.push_messages;
            for (code, count) in &front.players_stopped_by_close {
                *total.players_stopped_by_close.entry(code.clone()).or_insert(0) += count;
            }
        }
        for op in &report.ops {
            match ops.get_mut(&(op.front, op.op.clone())) {
                Some(total) => total.merge(op)?,
                None => {
                    ops.insert((op.front, op.op.clone()), op.clone());
                }
            }
        }
        for front in &report.refresh {
            match refresh.get_mut(&front.calls.front) {
                Some(total) => {
                    total.calls.merge(&front.calls)?;
                    total.retries += front.retries;
                }
                None => {
                    refresh.insert(front.calls.front, front.clone());
                }
            }
        }
        for window in &report.windows {
            match windows.get_mut(&(window.start_unix_ms, window.front)) {
                Some(total) => total.add(window),
                None => {
                    windows.insert((window.start_unix_ms, window.front), *window);
                }
            }
        }
    }
    merged.fronts = fronts.into_values().collect();
    merged.ops = ops.into_values().collect();
    merged.refresh = refresh.into_values().collect();
    merged.windows = windows.into_values().collect();
    Ok(merged)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GenExit {
    pub name: String,
    pub state: String,
    pub exit_code: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub config: Value,
    pub load: Merged,
    pub generator_exits: Vec<GenExit>,
    pub http_throughput: Vec<Window>,
    pub http_server_duration: HttpDuration,
    pub counters_delta: BTreeMap<String, f64>,
    pub pg: PgDelta,
    pub docker: DockerUsage,
    /// Backend wait samples summed over the run (see `wait_totals`).
    #[serde(default)]
    pub waits: Vec<WaitCount>,
    #[serde(default)]
    pub wait_ticks: u64,
    /// The file name of the generic plans in the run directory, when the explain pass wrote one (a partial file can exist beside `plans_error`).
    #[serde(default)]
    pub plans_file: Option<String>,
    /// Why the explain pass failed, when the runner recorded it; `plans_file` may still name the plans written before the failure.
    #[serde(default)]
    pub plans_error: Option<String>,
    /// The server CPU profile, when the run was started with `--profile-cpu`.
    #[serde(default)]
    pub cpu_profile: Option<CpuProfile>,
}

pub const PLANS_FILE: &str = "pg-plans.txt";
/// The runner's record of an explain pass that could not write `PLANS_FILE`.
pub const PLANS_ERROR_FILE: &str = "pg-plans-error.txt";
/// The perf sidecar's outputs (compose.loadgen.yaml `perf`) and the runner's record of a perf failure.
pub const PERF_SVG_FILE: &str = "perf-cpu.svg";
pub const PERF_FOLDED_FILE: &str = "perf-folded.txt";
pub const PERF_LOG_FILE: &str = "perf.log";
pub const PERF_ERROR_FILE: &str = "perf-error.txt";
/// Rows of the "Top self time" table.
pub const PERF_TOP: usize = 25;
/// Seconds after the ramp at which a perf window opened.
const PROFILE_AFTER_RAMP_SECS: u64 = 10;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SelfTime {
    pub frame: String,
    pub samples: u64,
    pub pct: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CpuProfile {
    pub window_secs: u64,
    /// Every sample in the collapsed stacks, so a near-empty profile shows.
    pub total_samples: u64,
    pub top_self: Vec<SelfTime>,
    pub svg_file: Option<String>,
    /// Why there is no profile: the runner's `PERF_ERROR_FILE`, or a missing output.
    pub error: Option<String>,
}

/// Sums the collapsed stacks (`frame;frame;leaf count` per line) by their leaf frame: the samples each frame was
/// on CPU itself. Returns the total and the `top` frames by self samples.
pub fn self_time(folded: &str, top: usize) -> (u64, Vec<SelfTime>) {
    let mut by_leaf: HashMap<&str, u64> = HashMap::new();
    let mut total = 0;
    for line in folded.lines() {
        let Some((stack, count)) = line.trim_end().rsplit_once(' ') else { continue };
        let Ok(count) = count.parse::<u64>() else { continue };
        total += count;
        *by_leaf.entry(stack.rsplit(';').next().unwrap_or(stack)).or_default() += count;
    }
    let mut frames: Vec<(&str, u64)> = by_leaf.into_iter().collect();
    frames.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let rows = frames
        .into_iter()
        .take(top)
        .map(|(frame, samples)| SelfTime { frame: frame.to_string(), samples, pct: if total == 0 { 0.0 } else { samples as f64 * 100.0 / total as f64 } })
        .collect();
    (total, rows)
}

fn cpu_profile(dir: &Path, config: &Value) -> Result<Option<CpuProfile>, String> {
    let Some(window_secs) = config.pointer("/args/profile_cpu_secs").and_then(Value::as_u64) else { return Ok(None) };
    let failure = read_optional(dir, PERF_ERROR_FILE)?;
    let folded = read_optional(dir, PERF_FOLDED_FILE)?;
    let (total_samples, top_self) = self_time(&folded, PERF_TOP);
    let svg_file = dir.join(PERF_SVG_FILE).is_file().then(|| PERF_SVG_FILE.to_string());
    let error = if !failure.trim().is_empty() {
        Some(failure.trim_end().to_string())
    } else if svg_file.is_none() || !dir.join(PERF_FOLDED_FILE).is_file() {
        Some(format!("the perf sidecar wrote no {PERF_SVG_FILE} or {PERF_FOLDED_FILE}; see {PERF_LOG_FILE}"))
    } else {
        None
    };
    Ok(Some(CpuProfile { window_secs, total_samples, top_self, svg_file, error }))
}

fn read_optional(dir: &Path, name: &str) -> Result<String, String> {
    match std::fs::read_to_string(dir.join(name)) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(format!("loadgen report: read {}: {err}", dir.join(name).display())),
    }
}

fn json_or_null(text: &str, name: &str) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(text).map_err(|err| format!("loadgen report: {name} is not JSON: {err}"))
}

pub fn load(dir: &Path) -> Result<Report, String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map_err(|err| format!("loadgen report: list {}: {err}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.file_name().to_string_lossy().into_owned()))
        .filter(|name| name.starts_with("gen-") && name.ends_with(".json"))
        .collect();
    names.sort();
    let mut generators = Vec::new();
    for name in &names {
        let text = read_optional(dir, name)?;
        generators.push(serde_json::from_str::<GenReport>(&text).map_err(|err| format!("loadgen report: {name}: {err}"))?);
    }
    let exits = read_optional(dir, "generators.json")?;
    let generator_exits: Vec<GenExit> = if exits.trim().is_empty() {
        Vec::new()
    } else {
        serde_json::from_str(&exits).map_err(|err| format!("loadgen report: generators.json: {err}"))?
    };
    let samples: Vec<(u64, f64)> = read_optional(dir, "metrics-samples.jsonl")?
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|sample| Some((sample.get(SAMPLE_UNIX_MS)?.as_u64()?, number(&sample, HTTP_REQUESTS))))
        .collect();
    let delta = prometheus_delta(&parse_prometheus(&read_optional(dir, "metrics-before.txt")?), &parse_prometheus(&read_optional(dir, "metrics-after.txt")?));
    let counters_delta = delta
        .iter()
        .filter(|series| series.name.ends_with("_total") && series.value != 0.0)
        .map(|series| (series.key(), series.value))
        .collect();
    let (waits, wait_ticks) = wait_totals(&read_optional(dir, "wait-samples.jsonl")?);
    let config = json_or_null(&read_optional(dir, "config.json")?, "config.json")?;
    Ok(Report {
        waits,
        wait_ticks,
        plans_file: dir.join(PLANS_FILE).is_file().then(|| PLANS_FILE.to_string()),
        plans_error: Some(read_optional(dir, PLANS_ERROR_FILE)?.trim_end().to_string()).filter(|text| !text.is_empty()),
        cpu_profile: cpu_profile(dir, &config)?,
        config,
        load: merge_generators(&generators)?,
        generator_exits,
        http_throughput: throughput(&samples),
        http_server_duration: http_duration(&delta),
        counters_delta,
        pg: pg_delta(
            &json_or_null(&read_optional(dir, "pg-before.json")?, "pg-before.json")?,
            &json_or_null(&read_optional(dir, "pg-after.json")?, "pg-after.json")?,
        ),
        docker: docker_usage(&read_optional(dir, "docker-stats.jsonl")?),
    })
}

fn ms(value: Option<f64>) -> String {
    value.map(|value| format!("{value:.1}")).unwrap_or_else(|| "-".to_string())
}

fn us(value: u64) -> String {
    format!("{:.1}", value as f64 / 1000.0)
}

/// The server container's CPU limit as `docker compose config` resolved it into config.json.
fn server_cpus(config: &Value) -> String {
    match config.get("server_cpus") {
        Some(Value::String(cpus)) => cpus.clone(),
        Some(Value::Number(cpus)) => cpus.to_string(),
        _ => "-".to_string(),
    }
}

/// The network the stack ran on, its ports, the UDP buffer caps and the generators' ephemeral port range, as config.json recorded them.
fn network_line(config: &Value) -> String {
    let text = |pointer: &str| match config.pointer(pointer) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => "-".to_string(),
    };
    format!(
        "Network: {}; generators: {} (dial {} and {}); ports: postgres {}, http {}, quic {}; UDP buffer caps: rmem_max {}, wmem_max {}; generators' ip_local_port_range {}.",
        text("/network_mode"),
        text("/generators/network_mode"),
        text("/generators/http_base"),
        text("/generators/quic_addr"),
        text("/ports/postgres"),
        text("/ports/http"),
        text("/ports/quic"),
        text("/udp_buffers/rmem_max"),
        text("/udp_buffers/wmem_max"),
        text("/generators/ip_local_port_range")
    )
}

/// The UTC time of day of `unix_ms`, as `hh:mm:ss`: the one axis both throughput tables share.
fn utc_clock(unix_ms: u64) -> String {
    let secs = unix_ms / 1000 % 86_400;
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

fn mib(bytes: f64) -> String {
    format!("{:.0} MiB", bytes / (1024.0 * 1024.0))
}

/// The per-front client-side windows. A window's rate is its calls over the full window width, so the
/// first and last windows of a run, which the ramp and the deadline cut short, read low.
fn windows_table(out: &mut String, windows: &[WindowReport]) {
    out.push_str(&format!(
        "\n## Throughput per {} s window and front (client-side, loop ops only)\n\n| window start (UTC) | front | calls | calls/s | failure % | mean ms |\n| --- | --- | --- | --- | --- | --- |\n",
        WINDOW_MS / 1000
    ));
    for window in windows {
        let (failure_pct, mean_ms) = if window.calls == 0 {
            ("-".to_string(), "-".to_string())
        } else {
            let calls = window.calls as f64;
            (format!("{:.1}", window.failures as f64 * 100.0 / calls), format!("{:.1}", window.latency_us_sum as f64 / calls / 1000.0))
        };
        out.push_str(&format!(
            "| {} | {} | {} | {:.1} | {} | {} |\n",
            utc_clock(window.start_unix_ms),
            window.front.name(),
            window.calls,
            window.calls as f64 * 1000.0 / WINDOW_MS as f64,
            failure_pct,
            mean_ms
        ));
    }
}

/// Statements with at least this many calls and fewer than `EMPTY_ROWS_PER_CALL` rows per call are "mostly empty".
const EMPTY_MIN_CALLS: f64 = 100.0;
const EMPTY_ROWS_PER_CALL: f64 = 0.1;
/// How many statements get a generic plan in `pg-plans.txt`.
pub const PLAN_TOP: usize = 10;

fn statement_table(out: &mut String, title: &str, statements: &[&StatementDelta]) {
    out.push_str(&format!(
        "\n## {title}\n\n| calls | total ms | mean ms | max ms | rows | rows/call | blks hit | blks read | blks/call | blks/row | read ms | query |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n"
    ));
    for statement in statements {
        let query: String = statement.query.split_whitespace().collect::<Vec<_>>().join(" ").replace('|', "\\|").chars().take(160).collect();
        out.push_str(&format!(
            "| {} | {:.1} | {:.3} | {:.1} | {} | {:.2} | {} | {} | {:.1} | {} | {:.1} | {} |\n",
            statement.calls,
            statement.total_ms,
            statement.mean_ms,
            statement.max_ms,
            statement.rows,
            statement.rows_per_call(),
            statement.shared_blks_hit,
            statement.shared_blks_read,
            statement.blocks_per_call(),
            statement.blocks_per_row().map(|blocks| format!("{blocks:.1}")).unwrap_or_else(|| "-".to_string()),
            statement.blk_read_time_ms,
            query
        ));
    }
}

pub fn markdown(title: &str, report: &Report) -> String {
    let mut out = format!("# Load run {title}\n\n");
    let load = &report.load;
    out.push_str(&format!(
        "Generators: {}. Players planned {}, started {}, set up {}. Server CPU limit: {}. {}\n\n",
        load.generators.len(),
        load.players_planned,
        load.players_started,
        load.players_setup,
        server_cpus(&report.config),
        network_line(&report.config)
    ));
    if !report.generator_exits.is_empty() {
        out.push_str("## Generator exits\n\n| container | state | exit code |\n| --- | --- | --- |\n");
        for exit in &report.generator_exits {
            out.push_str(&format!("| {} | {} | {} |\n", exit.name, exit.state, exit.exit_code.map(|code| code.to_string()).unwrap_or_else(|| "-".to_string())));
        }
        out.push('\n');
    }
    out.push_str("## Fronts\n\n| front | connections | connect failures outside calls | reconnects after close | redials | session rebinds | push messages | players stopped by close |\n| --- | --- | --- | --- | --- | --- | --- | --- |\n");
    for front in &load.fronts {
        let stopped: Vec<String> = front.players_stopped_by_close.iter().map(|(code, count)| format!("{code}={count}")).collect();
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
            front.front.name(),
            front.connections,
            front.connect_failures_outside_calls,
            front.reconnects_after_close,
            front.redials,
            front.session_rebinds,
            front.push_messages,
            stopped.join(" ")
        ));
    }
    out.push_str("\n## Ops (client-side ms)\n\n| front | op | count | outcomes | p50 | p90 | p95 | p99 | max |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
    for op in &load.ops {
        let outcomes: Vec<String> = op.outcomes.iter().map(|(label, count)| format!("{label}={count}")).collect();
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            op.front.name(),
            op.op,
            op.count,
            outcomes.join(" "),
            us(op.p50_us),
            us(op.p90_us),
            us(op.p95_us),
            us(op.p99_us),
            us(op.max_us)
        ));
    }
    if load.ops.iter().any(|op| op.op.starts_with("setup.")) {
        out.push_str("\nA `setup.*` op is a player's setup call recorded apart from the front it went over: a WS player's guest goes over HTTP.\n");
    }
    out.push_str("\n## Session refresh (client-side ms)\n\n| front | attempts | retries | outcomes | p50 | p90 | p95 | p99 | max |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
    for front in &load.refresh {
        let calls = &front.calls;
        let outcomes: Vec<String> = calls.outcomes.iter().map(|(label, count)| format!("{label}={count}")).collect();
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            calls.front.name(),
            calls.count,
            front.retries,
            outcomes.join(" "),
            us(calls.p50_us),
            us(calls.p90_us),
            us(calls.p95_us),
            us(calls.p99_us),
            us(calls.max_us)
        ));
    }
    windows_table(&mut out, &load.windows);
    let http = &report.http_server_duration;
    out.push_str(&format!(
        "\n## HTTP server-side duration (/metrics delta)\n\nRequests {}, mean {} ms, p50 <= {} ms, p95 <= {} ms, p99 <= {} ms.\n",
        http.requests,
        ms(http.mean_ms),
        ms(http.p50_ms_at_most),
        ms(http.p95_ms_at_most),
        ms(http.p99_ms_at_most)
    ));
    out.push_str("\n## HTTP throughput per 5 s window (server-side http_requests_total)\n\n| from (UTC) | to (UTC) | requests | per s |\n| --- | --- | --- | --- |\n");
    for window in &report.http_throughput {
        out.push_str(&format!(
            "| {} | {} | {:.0} | {:.1} |\n",
            utc_clock(window.start_unix_ms),
            utc_clock(window.end_unix_ms),
            window.requests,
            window.per_sec
        ));
    }
    out.push_str("\n## Containers (docker stats)\n\n| role | samples | CPU peak % | CPU mean % | memory peak | memory mean |\n| --- | --- | --- | --- | --- | --- |\n");
    for (role, usage) in [("server", &report.docker.server), ("postgres", &report.docker.postgres), ("generators", &report.docker.generators)] {
        if let Some(usage) = usage {
            out.push_str(&format!(
                "| {role} | {} | {:.1} | {:.1} | {} | {} |\n",
                usage.samples,
                usage.cpu_peak_pct,
                usage.cpu_mean_pct,
                mib(usage.mem_peak_bytes),
                mib(usage.mem_mean_bytes)
            ));
        }
    }
    out.push_str("\n## Postgres database delta\n\n| field | delta |\n| --- | --- |\n");
    for (field, delta) in &report.pg.database {
        out.push_str(&format!("| {field} | {delta} |\n"));
    }
    out.push_str("\n## Postgres database gauges\n\n| field | before | after |\n| --- | --- | --- |\n");
    for (field, gauge) in &report.pg.gauges {
        out.push_str(&format!("| {field} | {} | {} |\n", gauge.before, gauge.after));
    }
    out.push_str(&format!("\nThe database recorded `track_io_timing` = {}. `read ms` is real I/O time only when it is `on`.\n", track_io_label(&report.pg)));
    let statements = &report.pg.statements;
    statement_table(&mut out, "Top statements by total time delta", &statements.iter().take(20).collect::<Vec<_>>());
    let mut by_blocks: Vec<&StatementDelta> = statements.iter().collect();
    by_blocks.sort_by(|a, b| b.blocks().total_cmp(&a.blocks()));
    statement_table(&mut out, "Top statements by total shared blocks (hit + read)", &by_blocks[..by_blocks.len().min(20)]);
    let mut empty: Vec<&StatementDelta> = statements.iter().filter(|s| is_mostly_empty(s)).collect();
    empty.sort_by(|a, b| b.calls.total_cmp(&a.calls));
    statement_table(
        &mut out,
        &format!("Mostly empty statements ({EMPTY_MIN_CALLS}+ calls, under {EMPTY_ROWS_PER_CALL} rows per call, by calls)"),
        &empty[..empty.len().min(20)],
    );
    // A failed write can leave a partial plans file, so the error is shown whether or not the file exists.
    match (&report.plans_file, &report.plans_error) {
        (_, Some(error)) => {
            out.push_str("\nGeneric plans: the explain pass failed");
            match &report.plans_file {
                Some(file) => out.push_str(&format!("; [{file}]({file}) is partial or incomplete.")),
                None => out.push_str(", so no plans were written for this run."),
            }
            out.push_str(&format!("\n\n```\n{error}\n```\n"));
        }
        (Some(file), None) => out.push_str(&format!("\nGeneric plans of the top {PLAN_TOP} statements by total time: [{file}]({file}). `EXPLAIN (GENERIC_PLAN)`, never executed.\n")),
        (None, None) => out.push_str("\nNo generic plans were written for this run.\n"),
    }
    out.push_str("\n## Tables by seq_tup_read delta\n\n| table | seq scans | seq tup read | idx scans | idx tup fetch | ins | upd | del | hot upd | dead tup after |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
    for table in report.pg.tables.iter().take(20) {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            table.name, table.seq_scan, table.seq_tup_read, table.idx_scan, table.idx_tup_fetch, table.n_tup_ins, table.n_tup_upd, table.n_tup_del, table.n_tup_hot_upd, table.n_dead_tup
        ));
    }
    out.push_str("\n## Indexes by scan delta\n\n| index | table | idx scans | idx tup read | idx tup fetch |\n| --- | --- | --- | --- | --- |\n");
    for index in report.pg.indexes.iter().take(20) {
        out.push_str(&format!("| {} | {} | {} | {} | {} |\n", index.name, index.table, index.idx_scan, index.idx_tup_read, index.idx_tup_fetch));
    }
    let unused: Vec<&str> = report.pg.indexes.iter().filter(|index| index.idx_scan == 0.0).map(|index| index.name.as_str()).collect();
    out.push_str(&format!("\nIndexes with zero scans during the run (information only): {}.\n", unused.len()));
    for name in unused.iter().take(40) {
        out.push_str(&format!("- {name}\n"));
    }
    out.push_str(&format!(
        "\n## Backend waits ({} samples, one every 5 s)\n\nEach sample counts the backends of this database by state and wait event, excluding the sampler. A 5 s sample under-counts short waits. `track_io_timing` = {}.\n\n| state | wait event type | wait event | count |\n| --- | --- | --- | --- |\n",
        report.wait_ticks,
        track_io_label(&report.pg)
    ));
    for wait in &report.waits {
        out.push_str(&format!("| {} | {} | {} | {} |\n", wait.state, wait.wait_event_type, wait.wait_event, wait.count));
    }
    if let Some(profile) = &report.cpu_profile {
        cpu_profile_section(&mut out, profile);
    }
    out
}

fn track_io_label(pg: &PgDelta) -> &str {
    pg.track_io_timing.as_deref().unwrap_or("unknown")
}

/// A statement worth listing as "mostly empty": many calls, almost no rows, and not a utility statement.
fn is_mostly_empty(statement: &StatementDelta) -> bool {
    statement.calls >= EMPTY_MIN_CALLS && statement.rows_per_call() < EMPTY_ROWS_PER_CALL && !is_utility_statement(&statement.query)
}

fn cpu_profile_section(out: &mut String, profile: &CpuProfile) {
    out.push_str(&format!(
        "\n## Server CPU profile (perf, a {} s window from {} s after the ramp)\n\n`perf record -F 99 --call-graph dwarf` on the server from a sidecar. Dwarf \
unwinding copies each sampled stack on the server's CPU, so do not compare this run's latency or throughput with an \
unprofiled run.\n\n",
        profile.window_secs,
        PROFILE_AFTER_RAMP_SECS
    ));
    if let Some(error) = &profile.error {
        out.push_str(&format!("No usable profile: {}\n", error.replace('\n', "\n    ")));
    }
    if let Some(svg) = &profile.svg_file {
        out.push_str(&format!("\nFlamegraph: [{svg}]({svg}). Collapsed stacks: [{PERF_FOLDED_FILE}]({PERF_FOLDED_FILE}).\n"));
    }
    out.push_str(&format!(
        "\nTotal samples: {}.\n\n### Top self time\n\n| frame | self samples | self % |\n| --- | --- | --- |\n",
        profile.total_samples
    ));
    for row in &profile.top_self {
        out.push_str(&format!("| `{}` | {} | {:.1} |\n", row.frame.replace('|', "\\|"), row.samples, row.pct));
    }
}

#[cfg(test)]
#[path = "report_tests.rs"]
mod tests;
