//! `loadgen run`: the host-side orchestrator. It runs the server and the generators as native child processes, each
//! pinned to its own CPUs and all in one kill group, against a freshly created `loadgen_native` database on the host
//! Postgres: one smoke generator, then the scaled generators, sampling their CPU, `/metrics` and the Postgres waits,
//! and writes the run directory.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};

use crate::drive::FrontRatio;
use crate::fronts::DEFAULT_API_KEY;
use crate::native::{
    self, CpuSet, DriveTarget, DriveTiming, Fleet, GeneratorLoad, PgConn, PgSettings, Psql, Role, ServerEnvInputs,
};
use crate::report;
use crate::stats::unix_ms_now;

pub const USAGE: &str = "loadgen run --users <n> --duration-secs <d> [--generators <g>] [--ramp-per-sec <r>] \
[--fronts <http,quic,ws>] [--api-key <key>] [--party-hold-secs <h>] [--smoke-only] [--server-cpu <n>] \
[--generator-cpus <cpu-list>] [--server-bin <path>] [--psql <path>]";

pub const USERS_PER_GENERATOR: u64 = 25_000;
pub const QUIC_PER_GENERATOR: u64 = 10_000;
pub const MAX_QUIC_PER_GENERATOR: u64 = 20_000;

const BLOCKERS: [&str; 4] = ["cargo", "rustc", "devctl", "verifyctl"];
/// How often the drive samples each child's CPU: every `process-stats.jsonl` row covers the interval before its `t_ms`.
pub const SAMPLE_EVERY: Duration = Duration::from_secs(5);
const READY_TIMEOUT: Duration = Duration::from_secs(300);
/// How long generators may run past `--duration-secs` before they are killed.
const DRAIN_GRACE: Duration = Duration::from_secs(600);
/// The env variable naming the server's HTTP port, and its default.
const HTTP_PORT_VAR: &str = "LOADGEN_HTTP_PORT";
const DEFAULT_HTTP_PORT: u16 = 18080;
/// The server's stdout and stderr, in the run directory.
const SERVER_LOG: &str = "server.log";
const PG_SNAPSHOT_SQL: &str = "SELECT json_build_object(\
'track_io_timing', current_setting('track_io_timing'), \
'database', (SELECT row_to_json(d) FROM (SELECT numbackends, xact_commit, xact_rollback, blks_read, blks_hit, \
tup_returned, tup_fetched, tup_inserted, tup_updated, tup_deleted, conflicts, temp_files, temp_bytes, deadlocks, \
blk_read_time, blk_write_time FROM pg_stat_database WHERE datname = current_database()) d), \
'statements', (SELECT coalesce(json_agg(s), '[]'::json) FROM (SELECT queryid, userid, toplevel, query, calls, total_exec_time, \
mean_exec_time, max_exec_time, rows, shared_blks_hit, shared_blks_read, shared_blk_read_time FROM pg_stat_statements \
WHERE dbid = (SELECT oid FROM pg_database WHERE datname = current_database())) s), \
'tables', (SELECT coalesce(json_agg(t), '[]'::json) FROM (SELECT schemaname || '.' || relname AS name, seq_scan, seq_tup_read, \
idx_scan, idx_tup_fetch, n_tup_ins, n_tup_upd, n_tup_del, n_tup_hot_upd, n_dead_tup FROM pg_stat_user_tables) t), \
'indexes', (SELECT coalesce(json_agg(i), '[]'::json) FROM (SELECT schemaname || '.' || indexrelname AS name, relname AS tbl, \
idx_scan, idx_tup_read, idx_tup_fetch FROM pg_stat_user_indexes) i), \
'activity', (SELECT coalesce(json_object_agg(state, n), '{}'::json) FROM (SELECT coalesce(state, 'none') AS state, \
count(*) AS n FROM pg_stat_activity WHERE datname = current_database() GROUP BY 1) a))";
/// One wait sample: this database's backends by state and wait event, without the sampling backend itself.
const PG_WAIT_SQL: &str = "SELECT coalesce(json_agg(w), '[]'::json) FROM (SELECT coalesce(state, 'none') AS state, wait_event_type, wait_event, \
count(*) AS n FROM pg_stat_activity WHERE datname = current_database() AND pid <> pg_backend_pid() GROUP BY 1, 2, 3) w";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunArgs {
    pub users: u64,
    pub generators: u64,
    pub duration_secs: u64,
    pub ramp_per_sec: u64,
    pub fronts: String,
    /// The client API key every generator presents.
    pub api_key: String,
    pub smoke_only: bool,
    /// `--party-hold-secs`: how long each generator user holds a party; 0 keeps the mix's cycle.
    pub party_hold_secs: u64,
    pub users_per_generator: u64,
    pub ramp_per_generator: u64,
    pub quic_users_per_generator: u64,
    /// `--server-cpu`: the one CPU the server is pinned to; unset, the highest logical CPU.
    pub server_cpu: Option<usize>,
    /// `--generator-cpus` as a canonical CPU list: the CPUs every generator and the smoke run are pinned to; unset,
    /// every logical CPU off the server's core.
    pub generator_cpus: Option<String>,
    /// `--server-bin`: the prebuilt server; unset, `target/release/server`.
    pub server_bin: Option<PathBuf>,
    /// `--psql`: the host psql; unset, the one `native::find_psql` finds.
    pub psql: Option<PathBuf>,
}

pub fn parse(args: &[String]) -> Result<RunArgs, String> {
    let (mut users, mut generators, mut duration, mut ramp) = (None, None, None, None);
    let mut party_hold_secs = 0;
    let mut fronts = "40,30,30".to_string();
    let mut api_key = DEFAULT_API_KEY.to_string();
    let mut smoke_only = false;
    let (mut server_cpu, mut generator_cpus, mut server_bin, mut psql) = (None, None, None, None);
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "--smoke-only" => smoke_only = true,
            "--users" | "--generators" | "--duration-secs" | "--ramp-per-sec" | "--fronts" | "--api-key"
            | "--party-hold-secs" | "--server-cpu" | "--generator-cpus" | "--server-bin" | "--psql" => {
                let value = rest
                    .next()
                    .ok_or_else(|| format!("loadgen: {flag} needs a value\nusage: {USAGE}"))?;
                match flag.as_str() {
                    "--users" => users = Some(number(flag, value)?),
                    "--generators" => generators = Some(number(flag, value)?),
                    "--duration-secs" => duration = Some(number(flag, value)?),
                    "--ramp-per-sec" => ramp = Some(number(flag, value)?),
                    "--party-hold-secs" => party_hold_secs = number(flag, value)?,
                    "--api-key" => api_key = value.clone(),
                    "--server-cpu" => {
                        server_cpu = Some(
                            value
                                .trim()
                                .parse::<usize>()
                                .map_err(|_| format!("loadgen: --server-cpu {value:?} is not a CPU index"))?,
                        )
                    }
                    "--generator-cpus" => {
                        let cpus = CpuSet::parse(value)
                            .map_err(|err| format!("loadgen: --generator-cpus {value:?}: {err}"))?;
                        if cpus.is_empty() {
                            return Err("loadgen: --generator-cpus names no CPU".to_string());
                        }
                        generator_cpus = Some(cpus.to_string());
                    }
                    "--server-bin" => server_bin = Some(PathBuf::from(value)),
                    "--psql" => psql = Some(PathBuf::from(value)),
                    _ => fronts = value.clone(),
                }
            }
            other => return Err(format!("loadgen: unknown flag {other:?}\nusage: {USAGE}")),
        }
    }
    let ratio = FrontRatio::parse(&fronts)?;
    let mut run = RunArgs {
        users: 0,
        generators: 0,
        duration_secs: 0,
        ramp_per_sec: 0,
        fronts,
        api_key,
        smoke_only,
        party_hold_secs,
        users_per_generator: 0,
        ramp_per_generator: 0,
        quic_users_per_generator: 0,
        server_cpu,
        generator_cpus,
        server_bin,
        psql,
    };
    if smoke_only {
        if party_hold_secs > 0 {
            return Err("loadgen: --party-hold-secs shapes the drive, and --smoke-only has none".to_string());
        }
        return Ok(run);
    }
    run.users = positive("--users", users)?;
    run.duration_secs = positive("--duration-secs", duration)?;
    run.generators = match generators {
        Some(count) => positive("--generators", Some(count))?,
        None => default_generators(run.users, ratio),
    };
    if run.generators > run.users {
        return Err(format!(
            "loadgen: --generators {} is more than --users {}",
            run.generators, run.users
        ));
    }
    run.ramp_per_sec = match ramp {
        Some(rate) => positive("--ramp-per-sec", Some(rate))?,
        None => run.users.saturating_mul(2).div_ceil(run.duration_secs).max(1),
    };
    run.users_per_generator = run.users.div_ceil(run.generators);
    run.ramp_per_generator = run.ramp_per_sec.div_ceil(run.generators);
    run.quic_users_per_generator = quic_users(run.users_per_generator, ratio);
    if run.quic_users_per_generator > MAX_QUIC_PER_GENERATOR {
        return Err(format!(
            "loadgen: {} QUIC users per generator is above {MAX_QUIC_PER_GENERATOR}, and each holds its own UDP socket; \
raise --generators",
            run.quic_users_per_generator
        ));
    }
    if run.users_per_generator > run.ramp_per_generator.saturating_mul(run.duration_secs) {
        return Err(format!(
            "loadgen: {} users per generator at {} per second do not all start within --duration-secs {}; \
raise --ramp-per-sec or --duration-secs",
            run.users_per_generator, run.ramp_per_generator, run.duration_secs
        ));
    }
    Ok(run)
}

fn number(flag: &str, value: &str) -> Result<u64, String> {
    value
        .trim()
        .parse()
        .map_err(|_| format!("loadgen: {flag} {value:?} is not a whole number"))
}

fn positive(flag: &str, value: Option<u64>) -> Result<u64, String> {
    match value {
        Some(value) if value > 0 => Ok(value),
        Some(_) => Err(format!("loadgen: {flag} must be positive")),
        None => Err(format!(
            "loadgen: {flag} is required without --smoke-only\nusage: {USAGE}"
        )),
    }
}

pub fn quic_users(users: u64, ratio: FrontRatio) -> u64 {
    let total = u64::from(ratio.http) + u64::from(ratio.quic) + u64::from(ratio.ws);
    (users * u64::from(ratio.quic)).div_ceil(total.max(1))
}

pub fn default_generators(users: u64, ratio: FrontRatio) -> u64 {
    let mut generators = users.div_ceil(USERS_PER_GENERATOR).max(1);
    while quic_users(users.div_ceil(generators), ratio) > QUIC_PER_GENERATOR {
        generators += 1;
    }
    generators
}

pub fn live_blockers(listing: &str, windows: bool) -> Vec<String> {
    let mut live: Vec<String> = listing
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let image = if windows {
                line.trim_start_matches('"').split('"').next()?
            } else {
                line.rsplit('/').next()?
            };
            let image = image.trim().to_ascii_lowercase();
            let image = image.strip_suffix(".exe").unwrap_or(&image).to_string();
            BLOCKERS.contains(&image.as_str()).then_some(image)
        })
        .collect();
    live.sort();
    live.dedup();
    live
}

pub fn utc_stamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// One phase before the load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setup {
    /// The smoke generator.
    Smoke,
    /// `pg_stat_statements_reset()` and the before-snapshots.
    Baseline,
}

/// A normal run takes the baseline after the smoke, so smoke traffic and its cold-cache calls (`max_ms` is not a
/// delta) stay out of the report. With --smoke-only the smoke is the measured traffic, so the baseline comes first.
pub fn setup_order(smoke_only: bool) -> [Setup; 2] {
    if smoke_only {
        [Setup::Baseline, Setup::Smoke]
    } else {
        [Setup::Smoke, Setup::Baseline]
    }
}

pub fn redact(environment: &Value) -> Value {
    let Some(entries) = environment.as_object() else {
        return environment.clone();
    };
    let redacted = entries
        .iter()
        .map(|(key, value)| {
            let secret = ["PASSWORD", "SECRET", "KEK", "DATABASE_URL"]
                .iter()
                .any(|marker| key.contains(marker));
            (
                key.clone(),
                if secret && !value.is_null() {
                    Value::String("<redacted>".to_string())
                } else {
                    value.clone()
                },
            )
        })
        .collect();
    Value::Object(redacted)
}

/// Where the run's children run: the server alone on `server`, the generators and the smoke run on `generators`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpuPlan {
    pub server: usize,
    /// The server CPU's core as the OS reports it (the CPU and its SMT siblings).
    pub server_siblings: CpuSet,
    pub generators: CpuSet,
}

/// The CPU layout of a run on a host whose loadgen may use `logical`: `--server-cpu` or the highest logical CPU, and
/// `--generator-cpus` or every logical CPU off the server's core. The sets are disjoint and inside `logical`.
pub fn plan_cpus(
    args: &RunArgs,
    logical: &CpuSet,
    siblings: impl Fn(usize) -> std::io::Result<CpuSet>,
) -> Result<CpuPlan, String> {
    let server = match args.server_cpu {
        Some(cpu) => cpu,
        None => logical
            .iter()
            .last()
            .ok_or_else(|| "loadgen run: loadgen may run on no CPU".to_string())?,
    };
    if !logical.contains(server) {
        return Err(format!(
            "loadgen run: --server-cpu {server} is not one of loadgen's CPUs {logical}"
        ));
    }
    let server_siblings =
        siblings(server).map_err(|err| format!("loadgen run: read the SMT siblings of CPU {server}: {err}"))?;
    let generators = match &args.generator_cpus {
        Some(list) => CpuSet::parse(list).map_err(|err| format!("loadgen run: --generator-cpus {list:?}: {err}"))?,
        None => logical.difference(&server_siblings),
    };
    if generators.is_empty() {
        return Err(format!("loadgen run: no CPU is left for the generators off the server's core {server_siblings}; name them with --generator-cpus"));
    }
    if !generators.is_subset(logical) {
        return Err(format!(
            "loadgen run: --generator-cpus {generators} is not inside loadgen's CPUs {logical}"
        ));
    }
    if generators.contains(server) {
        return Err(format!(
            "loadgen run: --generator-cpus {generators} includes the server CPU {server}"
        ));
    }
    Ok(CpuPlan {
        server,
        server_siblings,
        generators,
    })
}

/// The server's HTTP port: `LOADGEN_HTTP_PORT`, else 18080.
pub fn http_port(value: Option<&str>) -> Result<u16, String> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(DEFAULT_HTTP_PORT),
        Some(value) => match value.parse::<u16>() {
            Ok(port) if port > 0 => Ok(port),
            _ => Err(format!("loadgen run: {HTTP_PORT_VAR} {value:?} is not a port number")),
        },
    }
}

/// The port of `native::NATIVE_QUIC_ADDR`.
fn quic_port() -> Result<u16, String> {
    native::NATIVE_QUIC_ADDR
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse().ok())
        .ok_or_else(|| format!("loadgen run: {} has no port", native::NATIVE_QUIC_ADDR))
}

/// Refuses the run when the server's loopback HTTP (TCP) or QUIC (UDP) port is already taken, naming the port, so the
/// run never measures a server it did not start. A TCP listener is found by connecting to it and by binding the port.
pub fn port_guard(http_port: u16, quic_port: u16) -> Result<(), String> {
    let taken = |protocol: &str, port: u16, why: String| {
        format!("loadgen run: 127.0.0.1:{port} ({protocol}) is already in use ({why}); stop what holds it before a run")
    };
    let http = SocketAddr::from((Ipv4Addr::LOCALHOST, http_port));
    if TcpStream::connect_timeout(&http, Duration::from_secs(1)).is_ok() {
        return Err(taken(
            "TCP",
            http_port,
            "something accepts connections on it".to_string(),
        ));
    }
    TcpListener::bind(http).map_err(|err| taken("TCP", http_port, err.to_string()))?;
    UdpSocket::bind((Ipv4Addr::LOCALHOST, quic_port)).map_err(|err| taken("UDP", quic_port, err.to_string()))?;
    Ok(())
}

struct Http {
    runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
    base: String,
}

impl Http {
    fn new(port: u16) -> Result<Http, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("loadgen run: start the runtime: {err}"))?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|err| format!("loadgen run: build the HTTP client: {err}"))?;
        Ok(Http {
            runtime,
            client,
            base: format!("http://127.0.0.1:{port}"),
        })
    }

    fn get(&self, path: &str) -> Result<(u16, String), String> {
        let url = format!("{}{path}", self.base);
        self.runtime.block_on(async {
            let response = self
                .client
                .get(&url)
                .send()
                .await
                .map_err(|err| format!("GET {url}: {err}"))?;
            let status = response.status().as_u16();
            let body = response
                .text()
                .await
                .map_err(|err| format!("GET {url}: read the body: {err}"))?;
            Ok((status, body))
        })
    }

    fn metrics(&self) -> Result<String, String> {
        match self.get("/metrics")? {
            (200, body) => Ok(body),
            (status, _) => Err(format!("loadgen run: GET /metrics answered {status}")),
        }
    }

    /// Polls `/readyz` until it answers 200; `alive` is asked every poll and its error ends the wait.
    fn wait_ready(&self, mut alive: impl FnMut() -> Result<(), String>) -> Result<(), String> {
        let start = Instant::now();
        loop {
            let last = match self.get("/readyz") {
                Ok((200, _)) => return Ok(()),
                Ok((status, body)) => format!("{status} {}", body.trim()),
                Err(err) => err,
            };
            alive()?;
            if start.elapsed() >= READY_TIMEOUT {
                return Err(format!(
                    "loadgen run: /readyz did not answer 200 within {}s; last: {last}",
                    READY_TIMEOUT.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

struct RunLock(PathBuf);

impl RunLock {
    fn acquire(path: &Path) -> Result<RunLock, String> {
        match OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(mut file) => {
                let _ = writeln!(file, "{}", std::process::id());
                Ok(RunLock(path.to_path_buf()))
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
                "loadgen run: {} exists, so another run holds it; delete it only when no loadgen run is live",
                path.display()
            )),
            Err(err) => Err(format!("loadgen run: create {}: {err}", path.display())),
        }
    }
}

impl Drop for RunLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn refuse_live_toolchain() -> Result<(), String> {
    let windows = cfg!(windows);
    let output = if windows {
        Command::new("tasklist").args(["/FO", "CSV", "/NH"]).output()
    } else {
        Command::new("ps").args(["-e", "-o", "comm="]).output()
    }
    .map_err(|err| format!("loadgen run: read the process list: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "loadgen run: the process list command exited with {}",
            output.status
        ));
    }
    let live = live_blockers(&String::from_utf8_lossy(&output.stdout), windows);
    if live.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "loadgen run: {} is running; one rollout at a time, so wait until it ends",
            live.join(", ")
        ))
    }
}

fn ensure_ca(dir: &Path) -> Result<(), String> {
    let cert = dir.join("edge-ca.crt");
    let key = dir.join("edge-ca.key");
    if cert.is_file() && key.is_file() {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|err| format!("loadgen run: create {}: {err}", dir.display()))?;
    let path = |path: &Path| {
        path.to_str()
            .map(str::to_string)
            .ok_or_else(|| format!("loadgen run: {} is not UTF-8", path.display()))
    };
    let ca = edge::DevCA::generate().map_err(|err| format!("loadgen run: mint the dev CA: {err}"))?;
    ca.write_pem(&path(&cert)?, &path(&key)?)
        .map_err(|err| format!("loadgen run: write the dev CA in {}: {err}", dir.display()))
}

fn now_stamp() -> String {
    utc_stamp(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or_default(),
    )
}

fn rename_free(from: &Path, parent: &Path, name: &str) -> Result<PathBuf, String> {
    let mut target = parent.join(name);
    let mut attempt = 1;
    while target.exists() {
        target = parent.join(format!("{name}-{attempt}"));
        attempt += 1;
    }
    std::fs::rename(from, &target)
        .map_err(|err| format!("loadgen run: move {} to {}: {err}", from.display(), target.display()))?;
    Ok(target)
}

fn prepare_current(current: &Path, out_root: &Path) -> Result<(), String> {
    if current.exists() {
        let kept = rename_free(current, out_root, &format!("incomplete-{}", now_stamp()))?;
        eprintln!("loadgen run: moved an unfinished run directory to {}", kept.display());
    }
    let smoke = current.join("smoke");
    std::fs::create_dir_all(&smoke).map_err(|err| format!("loadgen run: create {}: {err}", smoke.display()))
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let text =
        serde_json::to_string_pretty(value).map_err(|err| format!("loadgen run: encode {}: {err}", path.display()))?;
    std::fs::write(path, text).map_err(|err| format!("loadgen run: write {}: {err}", path.display()))
}

fn snapshot(pg: &Psql, http: &Http, dir: &Path, phase: &str) -> Result<Value, String> {
    let metrics = http.metrics()?;
    std::fs::write(dir.join(format!("metrics-{phase}.txt")), metrics)
        .map_err(|err| format!("loadgen run: write metrics-{phase}.txt: {err}"))?;
    let snapshot = pg.query(PG_SNAPSHOT_SQL)?;
    let snapshot: Value = serde_json::from_str(snapshot.trim())
        .map_err(|err| format!("loadgen run: the pg snapshot is not JSON: {err}"))?;
    write_json(&dir.join(format!("pg-{phase}.json")), &snapshot)?;
    Ok(snapshot)
}

/// Appends this tick's backend wait counts, stamped with the seconds since the drive started.
fn sample_waits(pg: &Psql, at: f64, out: &mut File) -> Result<(), String> {
    let rows: Value = serde_json::from_str(pg.query(PG_WAIT_SQL)?.trim())
        .map_err(|err| format!("loadgen run: the wait sample is not JSON: {err}"))?;
    append_line(out, &json!({"t": at, "rows": rows}))
}

/// Writes `pg-plans.txt`: `EXPLAIN (GENERIC_PLAN)` of the top statements by total time over the drive window. Never
/// `ANALYZE`, so no captured statement runs, and the session is read-only. A statement that cannot be explained gets
/// its error in the file. A failure to write the file is recorded in `PLANS_ERROR_FILE` for the report (I5); the run
/// goes on.
fn explain_top(pg: &Psql, dir: &Path, before: &Value, after: &Value) -> Result<(), String> {
    let delta = report::pg_delta(before, after);
    let mut text = String::new();
    for (index, statement) in delta.statements.iter().take(report::PLAN_TOP).enumerate() {
        let plan = pg.query_read_only(&format!("EXPLAIN (GENERIC_PLAN) {}", statement.query));
        text.push_str(&report::plan_entry(index + 1, statement, &plan));
    }
    let path = dir.join(report::PLANS_FILE);
    std::fs::write(&path, text).map_err(|err| format!("loadgen run: write {}: {err}", path.display()))
}

/// Records a failed `explain_top` where the report finds it.
fn plans_failed(dir: &Path, error: &str) {
    eprintln!("{error}");
    if let Err(err) = std::fs::write(dir.join(report::PLANS_ERROR_FILE), error) {
        eprintln!("loadgen run: write {}: {err}", report::PLANS_ERROR_FILE);
    }
}

fn append_line(file: &mut std::fs::File, value: &Value) -> Result<(), String> {
    writeln!(file, "{value}").map_err(|err| format!("loadgen run: append a sample: {err}"))
}

fn sample_metrics(http: &Http, out: &mut std::fs::File) -> Result<(), String> {
    let requests = report::counter_sum(&report::parse_prometheus(&http.metrics()?), report::HTTP_REQUESTS);
    let mut sample = serde_json::Map::new();
    sample.insert(report::SAMPLE_UNIX_MS.to_string(), json!(unix_ms_now()));
    sample.insert(report::HTTP_REQUESTS.to_string(), json!(requests));
    append_line(out, &Value::Object(sample))
}

fn open_append(path: &Path) -> Result<std::fs::File, String> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|err| format!("loadgen run: open {}: {err}", path.display()))
}

fn finish(dir: &Path) -> Result<PathBuf, String> {
    let report = report::load(dir)?;
    write_json(&dir.join("report.json"), &report)?;
    let title = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let markdown = dir.join("report.md");
    std::fs::write(&markdown, report::markdown(&title, &report))
        .map_err(|err| format!("loadgen run: write {}: {err}", markdown.display()))?;
    Ok(markdown)
}

/// The prebuilt server: `--server-bin` (relative to the repo root), else `target/release/server`. The run never builds.
pub fn server_binary(root: &Path, explicit: Option<&Path>) -> Result<PathBuf, String> {
    let path = match explicit {
        Some(path) => root.join(path),
        None => root
            .join("target")
            .join("release")
            .join(format!("server{}", std::env::consts::EXE_SUFFIX)),
    };
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!("loadgen run: no server binary at {}; build it first with `cargo build --release -p server` or pass --server-bin <path>", path.display()))
    }
}

/// `config.json`'s record of one binary: its path and modification time.
fn binary_json(path: &Path) -> Value {
    let mtime = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map(|at| at.as_secs());
    json!({"path": path.display().to_string(), "mtime_unix": mtime, "mtime_utc": mtime.map(utc_stamp)})
}

/// The commit checked out at `root`, or why it could not be read.
fn git_head(root: &Path) -> String {
    match Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
    {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout).trim().to_string(),
        Ok(output) => format!("unknown: git rev-parse HEAD exited with {}", output.status),
        Err(err) => format!("unknown: start git: {err}"),
    }
}

/// The host's UDP socket buffer caps as read (no run changes them); "n/a" where the OS has no such knob.
fn udp_buffers() -> Value {
    if cfg!(target_os = "linux") {
        let read = |name: &str| {
            std::fs::read_to_string(format!("/proc/sys/net/core/{name}"))
                .map(|text| text.trim().to_string())
                .unwrap_or_else(|err| format!("unread: {err}"))
        };
        json!({"rmem_max": read("rmem_max"), "wmem_max": read("wmem_max")})
    } else {
        json!("n/a")
    }
}

/// What `config.json` records about one run.
pub struct RunConfig<'a> {
    pub args: &'a RunArgs,
    pub cpus: &'a CpuPlan,
    pub server_bin: &'a Path,
    pub loadgen_bin: &'a Path,
    pub head: &'a str,
    /// `TOKIO_WORKER_THREADS` as the fleet gave the server and the generators.
    pub server_workers: usize,
    pub generator_workers: usize,
    pub pg: &'a PgSettings,
    pub http_port: u16,
    pub server_env: &'a [(&'static str, String)],
    pub udp_buffers: Value,
}

/// `config.json`: the run's arguments, the CPU layout (`stack`), the binaries and the commit, the worker threads,
/// what the Postgres preflight read and the server's env with its secrets redacted.
pub fn config_json(config: &RunConfig) -> Value {
    let env: serde_json::Map<String, Value> = config
        .server_env
        .iter()
        .map(|(key, value)| (key.to_string(), Value::String(value.clone())))
        .collect();
    json!({
        "args": config.args,
        "stack": {
            "os": std::env::consts::OS,
            "server_cpu": config.cpus.server,
            "server_siblings": config.cpus.server_siblings.to_string(),
            "generator_cpus": config.cpus.generators.to_string(),
        },
        "binaries": { "server": binary_json(config.server_bin), "loadgen": binary_json(config.loadgen_bin) },
        "head": config.head,
        "worker_threads": { "server": config.server_workers, "generator": config.generator_workers },
        "ports": { "http": config.http_port, "quic": native::NATIVE_QUIC_ADDR },
        "database": native::NATIVE_DATABASE,
        "postgres": config.pg,
        "udp_buffers": config.udp_buffers,
        "server_environment": redact(&Value::Object(env)),
    })
}

/// `command` with stdout and stderr in `<name>.stdout.txt` and `<name>.stderr.txt` of `dir`, run from `root`.
fn logged(mut command: Command, root: &Path, dir: &Path, name: &str) -> Result<Command, String> {
    let open = |suffix: &str| {
        let path = dir.join(format!("{name}.{suffix}.txt"));
        File::create(&path).map_err(|err| format!("loadgen run: create {}: {err}", path.display()))
    };
    command
        .current_dir(root)
        .stdout(open("stdout")?)
        .stderr(open("stderr")?);
    Ok(command)
}

/// The server with exactly `env` (plus `native::INHERITED_ENV`), stdout and stderr both in `SERVER_LOG`.
fn server_command(program: &Path, env: &[(&'static str, String)], root: &Path, dir: &Path) -> Result<Command, String> {
    let path = dir.join(SERVER_LOG);
    let log = File::create(&path).map_err(|err| format!("loadgen run: create {}: {err}", path.display()))?;
    let log_err = log
        .try_clone()
        .map_err(|err| format!("loadgen run: share {}: {err}", path.display()))?;
    let mut command = Command::new(program);
    native::set_child_env(&mut command, env);
    command
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(log_err);
    Ok(command)
}

/// An error once the server child has exited: the run must not go on against a server it no longer has.
fn server_alive(fleet: &mut Fleet, log: &Path, when: &str) -> Result<(), String> {
    match fleet.server_exit()? {
        None => Ok(()),
        Some(status) => Err(format!(
            "loadgen run: the server exited ({status}) {when}; see {}",
            log.display()
        )),
    }
}

/// The error of a failed smoke run, naming the server's exit when the server is gone too.
fn smoke_failed(status: impl fmt::Display, server_exit: Option<impl fmt::Display>, kept: &Path) -> String {
    match server_exit {
        None => format!("loadgen run: the smoke generator exited with {status}; its files are in {}", kept.display()),
        Some(server) => format!(
            "loadgen run: the smoke generator exited with {status}, and the server exited ({server}) during the smoke; its {SERVER_LOG} and the run files are in {}",
            kept.display()
        ),
    }
}

/// Runs the whole run on this thread: `Fleet` is not `Send`, and every child is spawned here (a Linux child's
/// parent-death signal fires when the spawning thread exits).
pub fn execute(args: &RunArgs) -> Result<PathBuf, String> {
    let root = std::env::current_dir().map_err(|err| format!("loadgen run: read the working directory: {err}"))?;
    if !root.join("Cargo.toml").is_file() {
        return Err(format!(
            "loadgen run: start it from the repo root; Cargo.toml is missing in {}",
            root.display()
        ));
    }
    let out_root = root.join("run").join("loadgen");
    std::fs::create_dir_all(&out_root).map_err(|err| format!("loadgen run: create {}: {err}", out_root.display()))?;
    let _lock = RunLock::acquire(&out_root.join(".lock"))?;
    refuse_live_toolchain()?;
    let ca_dir = root.join("run").join("loadgen-ca");
    ensure_ca(&ca_dir)?;
    let (ca_cert, ca_key) = (ca_dir.join("edge-ca.crt"), ca_dir.join("edge-ca.key"));
    let http_port = http_port(std::env::var(HTTP_PORT_VAR).ok().as_deref())?;
    let server_bin = server_binary(&root, args.server_bin.as_deref())?;
    let loadgen_bin =
        std::env::current_exe().map_err(|err| format!("loadgen run: find loadgen's own binary: {err}"))?;
    let logical = native::logical_cpus().map_err(|err| format!("loadgen run: read loadgen's CPUs: {err}"))?;
    let cpus = plan_cpus(args, &logical, native::core_siblings)?;
    let dsn = std::env::var(native::PG_DSN_VAR)
        .ok()
        .filter(|dsn| !dsn.trim().is_empty())
        .unwrap_or_else(|| native::DEFAULT_PG_DSN.to_string());
    let conn = PgConn::parse(&dsn)?;
    let database_url = conn.server_database_url()?;
    let psql = native::find_psql(args.psql.as_deref())?;
    let pg_settings = native::prepare_database(&psql, &conn)?;
    let pg = Psql::native(&psql, &conn);
    port_guard(http_port, quic_port()?)?;
    let current = out_root.join("current");
    prepare_current(&current, &out_root)?;
    let server_env = native::server_env(&ServerEnvInputs {
        database_url: &database_url,
        http_port,
        ca_cert: &ca_cert,
        ca_key: &ca_key,
    })?;
    let server_log = current.join(SERVER_LOG);

    let mut fleet = Fleet::new()?;
    let server = fleet.spawn(
        Role::Server,
        "server",
        server_command(&server_bin, &server_env, &root, &current)?,
        &CpuSet::single(cpus.server),
    )?;
    let http = Http::new(http_port)?;
    http.wait_ready(|| server_alive(&mut fleet, &server_log, "before /readyz answered 200"))?;
    // A 200 from a server this run did not start would pass /readyz; the port guard and this check rule that out.
    server_alive(&mut fleet, &server_log, "after /readyz answered 200")?;

    let target = DriveTarget {
        http_port,
        ca: ca_cert.clone(),
        fronts: args.fronts.clone(),
        api_key: args.api_key.clone(),
    };
    let head = git_head(&root);
    let mut before_pg = Value::Null;
    let smoke_dir = if args.smoke_only {
        current.clone()
    } else {
        current.join("smoke")
    };
    for setup in setup_order(args.smoke_only) {
        match setup {
            Setup::Smoke => {
                let smoke = logged(
                    native::smoke_command(&loadgen_bin, &target, &smoke_dir),
                    &root,
                    &current,
                    "smoke",
                )?;
                let spawned = fleet.spawn(Role::Smoke, "smoke", smoke, &cpus.generators)?;
                let config = RunConfig {
                    args,
                    cpus: &cpus,
                    server_bin: &server_bin,
                    loadgen_bin: &loadgen_bin,
                    head: &head,
                    server_workers: server.worker_threads,
                    generator_workers: spawned.worker_threads,
                    pg: &pg_settings,
                    http_port,
                    server_env: &server_env,
                    udp_buffers: udp_buffers(),
                };
                write_json(&current.join("config.json"), &config_json(&config))?;
                let status = fleet.wait(spawned.pid)?;
                if !status.success() {
                    // Read before the fleet drops (and kills it): a server that died during the smoke is the likely cause.
                    let server_exit = fleet.server_exit().unwrap_or_else(|err| {
                        eprintln!("{err}");
                        None
                    });
                    // The server's log is open in the run directory until the fleet is gone.
                    drop(fleet);
                    let kept = rename_free(&current, &out_root, &format!("{}-smoke-failed", now_stamp()))?;
                    return Err(smoke_failed(status, server_exit, &kept));
                }
            }
            Setup::Baseline => {
                pg.query("SELECT pg_stat_statements_reset();")?;
                before_pg = snapshot(&pg, &http, &current, "before")?;
            }
        }
    }
    let exits = if args.smoke_only {
        Vec::new()
    } else {
        let load = GeneratorLoad {
            users: args.users_per_generator,
            ramp_per_sec: args.ramp_per_generator,
            duration_secs: args.duration_secs,
            party_hold_secs: args.party_hold_secs,
        };
        for index in 0..args.generators {
            let name = format!("gen-{index}");
            let command = logged(
                native::generator_command(&loadgen_bin, &target, load, &current),
                &root,
                &current,
                &name,
            )?;
            fleet.spawn(Role::Generator, &name, command, &cpus.generators)?;
        }
        let outcome = {
            let mut stats = open_append(&current.join(report::PROCESS_STATS_FILE))?;
            let mut samples = open_append(&current.join("metrics-samples.jsonl"))?;
            let mut waits = open_append(&current.join("wait-samples.jsonl"))?;
            let timing = DriveTiming {
                duration: Duration::from_secs(args.duration_secs),
                drain_grace: DRAIN_GRACE,
                sample_every: SAMPLE_EVERY,
            };
            fleet.drive(timing, &mut stats, |elapsed| {
                if let Err(err) = sample_metrics(&http, &mut samples) {
                    eprintln!("{err}");
                }
                if let Err(err) = sample_waits(&pg, elapsed.as_secs_f64(), &mut waits) {
                    eprintln!("{err}");
                }
            })?
        };
        if let Some(status) = outcome.server_exit {
            write_json(&current.join("generators.json"), &outcome.generators)?;
            drop(fleet);
            let kept = rename_free(&current, &out_root, &format!("{}-server-exited", now_stamp()))?;
            return Err(format!(
                "loadgen run: the server exited ({status}) during the drive, so the run is not a measurement; its log and the run files are in {}",
                kept.display()
            ));
        }
        outcome.generators
    };
    let after_pg = snapshot(&pg, &http, &current, "after")?;
    if let Err(err) = explain_top(&pg, &current, &before_pg, &after_pg) {
        plans_failed(&current, &err);
    }
    write_json(&current.join("generators.json"), &exits)?;
    for exit in exits.iter().filter(|exit| exit.exit_code != Some(0)) {
        eprintln!(
            "loadgen run: generator {} ended {} with exit code {:?}",
            exit.name, exit.state, exit.exit_code
        );
    }
    drop(fleet);
    let dir = rename_free(&current, &out_root, &now_stamp())?;
    finish(&dir)
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
