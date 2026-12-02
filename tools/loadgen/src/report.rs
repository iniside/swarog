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
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PgDelta {
    pub database: BTreeMap<String, f64>,
    pub gauges: BTreeMap<String, Gauge>,
    pub statements: Vec<StatementDelta>,
    pub activity_before: Value,
    pub activity_after: Value,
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
    let base: HashMap<String, Value> = statements_of(before).into_iter().map(|row| (row.get("queryid").map(Value::to_string).unwrap_or_default(), row)).collect();
    let mut statements: Vec<StatementDelta> = statements_of(after)
        .iter()
        .map(|row| {
            let queryid = row.get("queryid").map(Value::to_string).unwrap_or_default();
            let prior = base.get(&queryid).cloned().unwrap_or(Value::Null);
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
            }
        })
        .filter(|statement| statement.calls > 0.0)
        .collect();
    statements.sort_by(|a, b| b.total_ms.total_cmp(&a.total_ms));
    PgDelta {
        database,
        gauges,
        statements,
        activity_before: before.get("activity").cloned().unwrap_or(Value::Null),
        activity_after: after.get("activity").cloned().unwrap_or(Value::Null),
    }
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
    Ok(Report {
        config: json_or_null(&read_optional(dir, "config.json")?, "config.json")?,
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

pub fn markdown(title: &str, report: &Report) -> String {
    let mut out = format!("# Load run {title}\n\n");
    let load = &report.load;
    out.push_str(&format!(
        "Generators: {}. Players planned {}, started {}, set up {}. Server CPU limit: {}.\n\n",
        load.generators.len(),
        load.players_planned,
        load.players_started,
        load.players_setup,
        server_cpus(&report.config)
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
    out.push_str("\n## Top statements by total time delta\n\n| calls | total ms | mean ms | max ms | rows | blks hit | blks read | query |\n| --- | --- | --- | --- | --- | --- | --- | --- |\n");
    for statement in report.pg.statements.iter().take(20) {
        let query: String = statement.query.split_whitespace().collect::<Vec<_>>().join(" ").replace('|', "\\|").chars().take(160).collect();
        out.push_str(&format!(
            "| {} | {:.1} | {:.3} | {:.1} | {} | {} | {} | {} |\n",
            statement.calls,
            statement.total_ms,
            statement.mean_ms,
            statement.max_ms,
            statement.rows,
            statement.shared_blks_hit,
            statement.shared_blks_read,
            query
        ));
    }
    out
}

#[cfg(test)]
#[path = "report_tests.rs"]
mod tests;
