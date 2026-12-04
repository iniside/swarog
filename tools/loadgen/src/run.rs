//! `loadgen run`: the host-side orchestrator. It brings up the load profile in its own compose project,
//! runs one smoke generator and then the scaled generators, samples the containers, and writes the run directory.

use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};

use crate::drive::FrontRatio;
use crate::fronts::DEFAULT_API_KEY;
use crate::host::{self, Host};
use crate::exposure;
use crate::remote::{self, Remote};
use crate::report::{self, GenExit, PROJECT};
use crate::stats::unix_ms_now;

pub const USAGE: &str = "loadgen run --players <n> --duration-secs <d> [--generators <g>] [--ramp-per-sec <r>] \
[--fronts <http,quic,ws>] [--server-cpus <cpus>] [--api-key <key>] [--profile-cpu [<secs>]] [--party-hold-secs <h>] [--smoke-only] [--fresh] [--down] \
[--remote <ssh-alias> [--remote-dir <absolute-dir>]]";

pub const PLAYERS_PER_GENERATOR: u64 = 25_000;
pub const QUIC_PER_GENERATOR: u64 = 10_000;
pub const MAX_QUIC_PER_GENERATOR: u64 = 20_000;

const COMPOSE_FILES: [&str; 3] = ["compose.yaml", "compose.dev.yaml", "compose.loadgen.yaml"];
const BLOCKERS: [&str; 4] = ["cargo", "rustc", "devctl", "verifyctl"];
const SAMPLE_EVERY: Duration = Duration::from_secs(5);
const READY_TIMEOUT: Duration = Duration::from_secs(300);
const DRAIN_GRACE: Duration = Duration::from_secs(600);
/// Polls of `docker compose ps` after the deadline stop before the generator states count as not observed.
const STOP_POLLS: u32 = 6;
/// The state written for a generator whose state no poll after the stop could read.
pub const NOT_OBSERVED: &str = "not observed";
const DEFAULT_HTTP_PORT: &str = "18080";
/// The ports of the load profile on the host network (compose.loadgen.yaml): Postgres and the player QUIC edge. The
/// stack shares the Docker host's ports, so they differ from the dev stack's 8080/9100 and a local Postgres's 5432.
const PG_PORT: &str = "15432";
const QUIC_PORT: &str = "19100";
/// The generators' bridge network (compose.loadgen.yaml). Its gateway 172.29.93.1 is the host namespace the server
/// listens in; the generators dial the server there by default, not at 127.0.0.1 (their own namespace).
const GENERATOR_SUBNET: &str = "172.29.93.0/24";
/// The compose variable naming the host the generators dial (compose.loadgen.yaml); unset, they dial the gateway.
/// Only the run sets it: an inherited shell value is removed, though compose can still fill it from a project `.env` or
/// `COMPOSE_ENV_FILES`; `config.json` records the addresses compose resolved, which are the ones the generators dial.
const SERVER_HOST_VAR: &str = "LOADGEN_SERVER_HOST";
/// The Docker host's UDP socket buffer cap: QUIC at load overruns the 208 KiB default.
const UDP_BUFFER_MAX: u64 = 33_554_432;
/// The pinned image of the one-shot sysctl container on non-Windows hosts.
const ALPINE_IMAGE: &str = "alpine:3.22";
/// The perf window when `--profile-cpu` has no value.
pub const PROFILE_DEFAULT_SECS: u64 = 60;
/// The perf window opens this long after the last generator's ramp ends, so the ramp is not in the profile.
pub const PROFILE_AFTER_RAMP_SECS: u64 = 10;
/// Margin the perf window must leave before the drive's end: one second for the generators' `StartedAt` rounded up
/// and one for the sidecar's `date +%s` flooring.
const PROFILE_END_MARGIN_SECS: u64 = 2;
/// How long after the drive the perf sidecar may still take to symbolise and draw before it is stopped.
const PERF_GRACE: Duration = Duration::from_secs(600);
/// The cargo profile of the server image (Dockerfile `SERVER_PROFILE`) without and with `--profile-cpu`.
const SERVER_PROFILE_DEFAULT: &str = "release";
const SERVER_PROFILE_PROFILING: &str = "profiling";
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
/// The session options of the explain pass: the statements come from pg_stat_statements, so none of them may write.
const PG_READ_ONLY_OPTIONS: &str = "PGOPTIONS=-c default_transaction_read_only=on";
/// One wait sample: this database's backends by state and wait event, without the sampling backend itself.
const PG_WAIT_SQL: &str = "SELECT coalesce(json_agg(w), '[]'::json) FROM (SELECT coalesce(state, 'none') AS state, wait_event_type, wait_event, \
count(*) AS n FROM pg_stat_activity WHERE datname = current_database() AND pid <> pg_backend_pid() GROUP BY 1, 2, 3) w";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunArgs {
    pub players: u64,
    pub generators: u64,
    pub duration_secs: u64,
    pub ramp_per_sec: u64,
    pub fronts: String,
    /// The server container's CPU limit; the generators and postgres are not limited.
    pub server_cpus: String,
    /// The client API key every generator presents.
    pub api_key: String,
    pub smoke_only: bool,
    pub fresh: bool,
    pub down: bool,
    /// `--profile-cpu`: the seconds perf records the server for, starting after the ramp (see `profile_delay_secs`).
    pub profile_cpu_secs: Option<u64>,
    /// `--party-hold-secs`: how long each generator player holds a party; 0 keeps the mix's cycle.
    pub party_hold_secs: u64,
    pub players_per_generator: u64,
    pub ramp_per_generator: u64,
    pub quic_players_per_generator: u64,
    /// `--remote`: the stack runs on this ssh host; absent from `config.json` for a local run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<Remote>,
}

pub fn parse(args: &[String]) -> Result<RunArgs, String> {
    let (mut players, mut generators, mut duration, mut ramp) = (None, None, None, None);
    let mut party_hold_secs = 0;
    let mut fronts = "40,30,30".to_string();
    let mut server_cpus = "1".to_string();
    let mut api_key = DEFAULT_API_KEY.to_string();
    let (mut smoke_only, mut fresh, mut down) = (false, false, false);
    let mut profile_cpu_secs = None;
    let (mut remote_alias, mut remote_dir) = (None, None);
    let mut rest = args.iter().peekable();
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "--smoke-only" => smoke_only = true,
            "--profile-cpu" => {
                let value = rest.next_if(|value| !value.starts_with("--"));
                profile_cpu_secs = Some(positive(flag, Some(value.map_or(Ok(PROFILE_DEFAULT_SECS), |value| number(flag, value))?))?);
            }
            "--fresh" => fresh = true,
            "--down" => down = true,
            "--players" | "--generators" | "--duration-secs" | "--ramp-per-sec" | "--fronts" | "--server-cpus" | "--api-key" | "--party-hold-secs"
            | "--remote" | "--remote-dir" => {
                let value = rest.next().ok_or_else(|| format!("loadgen: {flag} needs a value\nusage: {USAGE}"))?;
                match flag.as_str() {
                    "--players" => players = Some(number(flag, value)?),
                    "--generators" => generators = Some(number(flag, value)?),
                    "--duration-secs" => duration = Some(number(flag, value)?),
                    "--ramp-per-sec" => ramp = Some(number(flag, value)?),
                    "--party-hold-secs" => party_hold_secs = number(flag, value)?,
                    "--server-cpus" => server_cpus = cpus(value)?,
                    "--api-key" => api_key = value.clone(),
                    "--remote" => remote_alias = Some(value.clone()),
                    "--remote-dir" => remote_dir = Some(value.clone()),
                    _ => fronts = value.clone(),
                }
            }
            other => return Err(format!("loadgen: unknown flag {other:?}\nusage: {USAGE}")),
        }
    }
    let ratio = FrontRatio::parse(&fronts)?;
    let remote = match remote_alias {
        Some(alias) => Some(Remote::parse(alias, remote_dir)?),
        None if remote_dir.is_some() => return Err("loadgen: --remote-dir needs --remote".to_string()),
        None => None,
    };
    let mut run = RunArgs {
        players: 0,
        generators: 0,
        duration_secs: 0,
        ramp_per_sec: 0,
        fronts,
        server_cpus,
        api_key,
        smoke_only,
        fresh,
        down,
        profile_cpu_secs,
        party_hold_secs,
        players_per_generator: 0,
        ramp_per_generator: 0,
        quic_players_per_generator: 0,
        remote,
    };
    if smoke_only {
        if profile_cpu_secs.is_some() {
            return Err("loadgen: --profile-cpu profiles the drive, and --smoke-only has none".to_string());
        }
        if party_hold_secs > 0 {
            return Err("loadgen: --party-hold-secs shapes the drive, and --smoke-only has none".to_string());
        }
        return Ok(run);
    }
    run.players = positive("--players", players)?;
    run.duration_secs = positive("--duration-secs", duration)?;
    run.generators = match generators {
        Some(count) => positive("--generators", Some(count))?,
        None => default_generators(run.players, ratio),
    };
    if run.generators > run.players {
        return Err(format!("loadgen: --generators {} is more than --players {}", run.generators, run.players));
    }
    run.ramp_per_sec = match ramp {
        Some(rate) => positive("--ramp-per-sec", Some(rate))?,
        None => run.players.saturating_mul(2).div_ceil(run.duration_secs).max(1),
    };
    run.players_per_generator = run.players.div_ceil(run.generators);
    run.ramp_per_generator = run.ramp_per_sec.div_ceil(run.generators);
    run.quic_players_per_generator = quic_players(run.players_per_generator, ratio);
    if run.quic_players_per_generator > MAX_QUIC_PER_GENERATOR {
        return Err(format!(
            "loadgen: {} QUIC players per generator is above {MAX_QUIC_PER_GENERATOR}, and each holds its own UDP socket; \
raise --generators",
            run.quic_players_per_generator
        ));
    }
    if run.players_per_generator > run.ramp_per_generator.saturating_mul(run.duration_secs) {
        return Err(format!(
            "loadgen: {} players per generator at {} per second do not all start within --duration-secs {}; \
raise --ramp-per-sec or --duration-secs",
            run.players_per_generator, run.ramp_per_generator, run.duration_secs
        ));
    }
    if let Some(secs) = run.profile_cpu_secs {
        let delay = profile_delay_secs(&run);
        if delay.saturating_add(secs).saturating_add(PROFILE_END_MARGIN_SECS) > run.duration_secs {
            return Err(format!(
                "loadgen: --profile-cpu {secs} starts {delay} s into the drive (the ramp plus {PROFILE_AFTER_RAMP_SECS} s), so the window does not end {PROFILE_END_MARGIN_SECS} s before --duration-secs {} (the start is rounded up and the sidecar clock floors); raise --duration-secs or shorten the window",
                run.duration_secs
            ));
        }
    }
    Ok(run)
}

/// Seconds from the generators' start to the perf window: a generator's ramp, then `PROFILE_AFTER_RAMP_SECS`. The
/// sidecar gets the absolute unix time (`perf_target_env`) from the generators' own recorded start, so its own start
/// lag does not move the window.
pub fn profile_delay_secs(run: &RunArgs) -> u64 {
    run.players_per_generator.div_ceil(run.ramp_per_generator.max(1)) + PROFILE_AFTER_RAMP_SECS
}

fn cpus(value: &str) -> Result<String, String> {
    match value.trim().parse::<f64>() {
        Ok(cpus) if cpus.is_finite() && cpus > 0.0 => Ok(value.trim().to_string()),
        _ => Err(format!("loadgen: --server-cpus {value:?} is not a positive number of CPUs")),
    }
}

fn number(flag: &str, value: &str) -> Result<u64, String> {
    value.trim().parse().map_err(|_| format!("loadgen: {flag} {value:?} is not a whole number"))
}

fn positive(flag: &str, value: Option<u64>) -> Result<u64, String> {
    match value {
        Some(value) if value > 0 => Ok(value),
        Some(_) => Err(format!("loadgen: {flag} must be positive")),
        None => Err(format!("loadgen: {flag} is required without --smoke-only\nusage: {USAGE}")),
    }
}

pub fn quic_players(players: u64, ratio: FrontRatio) -> u64 {
    let total = u64::from(ratio.http) + u64::from(ratio.quic) + u64::from(ratio.ws);
    (players * u64::from(ratio.quic)).div_ceil(total.max(1))
}

pub fn default_generators(players: u64, ratio: FrontRatio) -> u64 {
    let mut generators = players.div_ceil(PLAYERS_PER_GENERATOR).max(1);
    while quic_players(players.div_ceil(generators), ratio) > QUIC_PER_GENERATOR {
        generators += 1;
    }
    generators
}

pub fn live_blockers(listing: &str, windows: bool) -> Vec<String> {
    let mut live: Vec<String> = listing
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let image = if windows { line.trim_start_matches('"').split('"').next()? } else { line.rsplit('/').next()? };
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
    format!("{year:04}{month:02}{day:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

pub fn parse_compose_ps(text: &str) -> Result<Vec<GenExit>, String> {
    let trimmed = text.trim();
    let rows: Vec<Value> = if trimmed.is_empty() {
        Vec::new()
    } else if trimmed.starts_with('[') {
        serde_json::from_str(trimmed).map_err(|err| format!("loadgen run: docker compose ps is not JSON: {err}"))?
    } else {
        trimmed
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).map_err(|err| format!("loadgen run: docker compose ps line is not JSON: {err}")))
            .collect::<Result<_, _>>()?
    };
    Ok(rows
        .iter()
        .map(|row| GenExit {
            name: row.get("Name").and_then(Value::as_str).unwrap_or_default().to_string(),
            state: row.get("State").and_then(Value::as_str).unwrap_or_default().to_string(),
            exit_code: row.get("ExitCode").and_then(Value::as_i64),
        })
        .collect())
}

/// The generators as recorded when no `docker compose ps` poll succeeded after the stop: the names last seen, with no
/// state or exit code, since the last polled ones predate the stop.
pub fn unobserved(replicas: Vec<GenExit>) -> Vec<GenExit> {
    replicas.into_iter().map(|replica| GenExit { name: replica.name, state: NOT_OBSERVED.to_string(), exit_code: None }).collect()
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
    if smoke_only { [Setup::Baseline, Setup::Smoke] } else { [Setup::Smoke, Setup::Baseline] }
}

pub fn redact(environment: &Value) -> Value {
    let Some(entries) = environment.as_object() else { return environment.clone() };
    let redacted = entries
        .iter()
        .map(|(key, value)| {
            let secret = ["PASSWORD", "SECRET", "KEK", "DATABASE_URL"].iter().any(|marker| key.contains(marker));
            (key.clone(), if secret && !value.is_null() { Value::String("<redacted>".to_string()) } else { value.clone() })
        })
        .collect();
    Value::Object(redacted)
}

/// The compose project on one host: the stack's (server, Postgres, perf) or the generators'.
struct Compose {
    root: PathBuf,
    env: Vec<(String, String)>,
    host: Host,
}

impl Compose {
    fn command(&self, args: &[&str]) -> Command {
        let mut full = vec!["compose", "-p", PROJECT, "--profile", "loadgen", "--profile", "perf"];
        for file in COMPOSE_FILES {
            full.extend(["-f", file]);
        }
        full.extend(args);
        let unset: &[&str] = if self.env.iter().any(|(key, _)| key == SERVER_HOST_VAR) { &[] } else { &[SERVER_HOST_VAR] };
        self.host.command("docker", &full, &self.env, unset, Some(&self.root))
    }

    /// A copy whose environment has `key` set to `value` (replacing an earlier entry).
    fn with_env(&self, key: &str, value: String) -> Compose {
        let mut env: Vec<(String, String)> = self.env.iter().filter(|(name, _)| name != key).cloned().collect();
        env.push((key.to_string(), value));
        Compose { root: self.root.clone(), env, host: self.host.clone() }
    }

    /// Runs one compose call with stdout and stderr shown as they come. Over ssh stderr is also kept, so the error of a
    /// failed remote step carries the end of what the host said.
    fn status(&self, args: &[&str]) -> Result<(), String> {
        let on = self.host.on();
        let mut command = self.command(args);
        if self.host == Host::Local {
            let status = command.status().map_err(|err| format!("loadgen run: start docker compose {}{on}: {err}", args.join(" ")))?;
            return if status.success() { Ok(()) } else { Err(format!("loadgen run: docker compose {}{on} exited with {status}", args.join(" "))) };
        }
        // Nothing a remote call runs reads this process's stdin, as with `output`.
        command.stdin(Stdio::null());
        let (status, tail) = status_keeping_stderr(command).map_err(|err| format!("loadgen run: start docker compose {}{on}: {err}", args.join(" ")))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("loadgen run: docker compose {}{on} exited with {status}; the end of its stderr:\n{tail}", args.join(" ")))
        }
    }

    fn output(&self, args: &[&str]) -> Result<String, String> {
        self.output_by(args, None)
    }

    /// `output`, killed over ssh once it outlives `deadline` (`sample_output`).
    fn output_by(&self, args: &[&str], deadline: Option<Instant>) -> Result<String, String> {
        let on = self.host.on();
        let what = format!("docker compose {}{on}", args.join(" "));
        let output = sample_output(&self.host, self.command(args), deadline, &what)?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(format!(
                "loadgen run: docker compose {}{on} exited with {}: {}",
                args.first().copied().unwrap_or_default(),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }

    fn psql(&self, sql: &str) -> Result<String, String> {
        self.psql_by(sql, None)
    }

    fn psql_by(&self, sql: &str, deadline: Option<Instant>) -> Result<String, String> {
        self.output_by(&psql_args(false, sql).iter().map(String::as_str).collect::<Vec<_>>(), deadline)
    }

    /// Like `psql`, in a session whose transactions are read-only: the server refuses any write in `sql`.
    fn psql_read_only(&self, sql: &str) -> Result<String, String> {
        self.output(&psql_args(true, sql).iter().map(String::as_str).collect::<Vec<_>>())
    }
}

/// The `docker compose` arguments of one psql command in the postgres container. `read_only` sets
/// `default_transaction_read_only` for the session through PGOPTIONS.
fn psql_args(read_only: bool, sql: &str) -> Vec<String> {
    let mut args: Vec<String> = ["exec", "-T"].map(String::from).to_vec();
    if read_only {
        args.extend(["-e", PG_READ_ONLY_OPTIONS].map(String::from));
    }
    args.extend(["postgres", "psql", "-p", PG_PORT, "-U", "gamebackend", "-d", "gamebackend", "-v", "ON_ERROR_STOP=1", "-At", "-c"].map(String::from));
    args.push(sql.to_string());
    args
}

/// The server's address when the stack runs on this machine.
const LOCAL_SERVER_HOST: &str = "127.0.0.1";

/// The address the run's HTTP client binds: the unspecified address of the family the generators dial
/// (`exposure::dial_family`). Bound to one family the client connects over that family alone, so the host's nft
/// table, which accepts only the owner's address of that family, lets `/readyz` and `/metrics` through.
fn http_bind_address(server_host: &str) -> IpAddr {
    match exposure::dial_family(server_host) {
        exposure::Family::V4 => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        exposure::Family::V6 => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    }
}

struct Http {
    runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
    base: String,
}

impl Http {
    /// The client of the server at `server_host` (`LOCAL_SERVER_HOST`, or the generators' dial address on the stack host).
    fn new(server_host: &str, port: &str) -> Result<Http, String> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|err| format!("loadgen run: start the runtime: {err}"))?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .local_address(http_bind_address(server_host))
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|err| format!("loadgen run: build the HTTP client: {err}"))?;
        Ok(Http { runtime, client, base: format!("http://{server_host}:{port}") })
    }

    fn get(&self, path: &str) -> Result<(u16, String), String> {
        let url = format!("{}{path}", self.base);
        self.runtime.block_on(async {
            let response = self.client.get(&url).send().await.map_err(|err| format!("GET {url}: {err}"))?;
            let status = response.status().as_u16();
            let body = response.text().await.map_err(|err| format!("GET {url}: read the body: {err}"))?;
            Ok((status, body))
        })
    }

    fn metrics(&self) -> Result<String, String> {
        match self.get("/metrics")? {
            (200, body) => Ok(body),
            (status, _) => Err(format!("loadgen run: GET /metrics answered {status}")),
        }
    }

    fn wait_ready(&self) -> Result<(), String> {
        let start = Instant::now();
        loop {
            let last = match self.get("/readyz") {
                Ok((200, _)) => return Ok(()),
                Ok((status, body)) => format!("{status} {}", body.trim()),
                Err(err) => err,
            };
            if start.elapsed() >= READY_TIMEOUT {
                return Err(format!("loadgen run: /readyz did not answer 200 within {}s; last: {last}", READY_TIMEOUT.as_secs()));
            }
            std::thread::sleep(Duration::from_secs(2));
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
        return Err(format!("loadgen run: the process list command exited with {}", output.status));
    }
    let live = live_blockers(&String::from_utf8_lossy(&output.stdout), windows);
    if live.is_empty() {
        Ok(())
    } else {
        Err(format!("loadgen run: {} is running; one rollout at a time, so wait until it ends", live.join(", ")))
    }
}

fn ensure_ca(dir: &Path) -> Result<(), String> {
    let cert = dir.join("edge-ca.crt");
    let key = dir.join("edge-ca.key");
    if cert.is_file() && key.is_file() {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|err| format!("loadgen run: create {}: {err}", dir.display()))?;
    let path = |path: &Path| path.to_str().map(str::to_string).ok_or_else(|| format!("loadgen run: {} is not UTF-8", path.display()));
    let ca = edge::DevCA::generate().map_err(|err| format!("loadgen run: mint the dev CA: {err}"))?;
    ca.write_pem(&path(&cert)?, &path(&key)?).map_err(|err| format!("loadgen run: write the dev CA in {}: {err}", dir.display()))
}

fn now_stamp() -> String {
    utc_stamp(SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_secs()).unwrap_or_default())
}

fn rename_free(from: &Path, parent: &Path, name: &str) -> Result<PathBuf, String> {
    let mut target = parent.join(name);
    let mut attempt = 1;
    while target.exists() {
        target = parent.join(format!("{name}-{attempt}"));
        attempt += 1;
    }
    std::fs::rename(from, &target).map_err(|err| format!("loadgen run: move {} to {}: {err}", from.display(), target.display()))?;
    Ok(target)
}

fn prepare_current(current: &Path, out_root: &Path) -> Result<(), String> {
    if current.exists() {
        let kept = rename_free(current, out_root, &format!("incomplete-{}", now_stamp()))?;
        eprintln!("loadgen run: moved an unfinished run directory to {}", kept.display());
    }
    let smoke = current.join("smoke");
    std::fs::create_dir_all(&smoke).map_err(|err| format!("loadgen run: create {}: {err}", smoke.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for dir in [current, smoke.as_path()] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o777)).map_err(|err| format!("loadgen run: open {} to the generators: {err}", dir.display()))?;
        }
    }
    Ok(())
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|err| format!("loadgen run: encode {}: {err}", path.display()))?;
    std::fs::write(path, text).map_err(|err| format!("loadgen run: write {}: {err}", path.display()))
}

fn snapshot(compose: &Compose, http: &Http, dir: &Path, phase: &str) -> Result<Value, String> {
    let metrics = http.metrics()?;
    std::fs::write(dir.join(format!("metrics-{phase}.txt")), metrics).map_err(|err| format!("loadgen run: write metrics-{phase}.txt: {err}"))?;
    let pg = compose.psql(PG_SNAPSHOT_SQL)?;
    let pg: Value = serde_json::from_str(pg.trim()).map_err(|err| format!("loadgen run: the pg snapshot is not JSON: {err}"))?;
    write_json(&dir.join(format!("pg-{phase}.json")), &pg)?;
    Ok(pg)
}

/// Appends this tick's backend wait counts, stamped with the seconds since the drive started.
fn sample_waits(compose: &Compose, at: f64, deadline: Instant, out: &mut std::fs::File) -> Result<(), String> {
    let rows: Value = serde_json::from_str(compose.psql_by(PG_WAIT_SQL, Some(deadline))?.trim()).map_err(|err| format!("loadgen run: the wait sample is not JSON: {err}"))?;
    append_line(out, &json!({"t": at, "rows": rows}))
}

/// Writes `pg-plans.txt`: `EXPLAIN (GENERIC_PLAN)` of the top statements by total time over the drive window. Never
/// `ANALYZE`, so no captured statement runs, and the session is read-only. A statement that cannot be explained gets
/// its error in the file. A failure to write the file is recorded in `PLANS_ERROR_FILE` for the report (I5); the run
/// goes on.
fn explain_top(compose: &Compose, dir: &Path, before: &Value, after: &Value) -> Result<(), String> {
    let delta = report::pg_delta(before, after);
    let mut text = String::new();
    for (index, statement) in delta.statements.iter().take(report::PLAN_TOP).enumerate() {
        let plan = compose.psql_read_only(&format!("EXPLAIN (GENERIC_PLAN) {}", statement.query));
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

/// Appends one `docker stats` sample of `services` (every service when empty) of `compose`'s project on its host.
fn sample_docker(compose: &Compose, services: &[&str], at: f64, deadline: Instant, out: &mut std::fs::File) -> Result<(), String> {
    let ids: Vec<String> = compose.output_by(&docker_sample_ps(services), Some(deadline))?.lines().map(str::trim).filter(|id| !id.is_empty()).map(str::to_string).collect();
    if ids.is_empty() {
        return Ok(());
    }
    let on = compose.host.on();
    let output = sample_output(&compose.host, stats_command(&compose.host, &ids), Some(deadline), &format!("docker stats{on}"))?;
    if !output.status.success() {
        return Err(format!("loadgen run: docker stats{on} exited with {}: {}", output.status, String::from_utf8_lossy(&output.stderr).trim()));
    }
    for line in String::from_utf8_lossy(&output.stdout).lines().filter(|line| !line.trim().is_empty()) {
        let Ok(Value::Object(mut sample)) = serde_json::from_str::<Value>(line) else { continue };
        sample.insert("t".to_string(), json!(at));
        append_line(out, &Value::Object(sample))?;
    }
    Ok(())
}

/// The `docker compose` arguments that list the running containers of `services` (all when empty).
fn docker_sample_ps<'a>(services: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["ps", "-q"];
    args.extend(services);
    args
}

/// The projects each tick samples with `docker stats`, which sees only its own host's containers: the whole project
/// when both run on one host; else the server, Postgres and (when `profiling`) the perf sidecar on the stack's host
/// and the generators here, each sample stamped with the same tick.
fn docker_sampled<'a>(stack: &'a Compose, generators: &'a Compose, profiling: bool) -> Vec<(&'a Compose, &'static [&'static str])> {
    if stack.host == generators.host {
        return vec![(stack, &[])];
    }
    let stack_side: &'static [&'static str] = if profiling { &["postgres", "server", "perf"] } else { &["postgres", "server"] };
    vec![(stack, stack_side), (generators, &[GENERATOR_SERVICE])]
}

/// The generators' compose service; every other service of the project is the stack's.
const GENERATOR_SERVICE: &str = "loadgen";

/// The compose calls `verb services`: one when the stack and the generators share a host, the services in their
/// order; else one per host, `GENERATOR_SERVICE` with the generators and the rest with the stack (a host with none
/// gets no call).
fn per_host<'a>(stack: &'a Compose, generators: &'a Compose, verb: &[&'a str], services: &[&'a str]) -> Vec<(&'a Compose, Vec<&'a str>)> {
    let call = |compose: &'a Compose, generator_side: Option<bool>| {
        let picked = services.iter().copied().filter(|service| generator_side.is_none_or(|side| (*service == GENERATOR_SERVICE) == side));
        (compose, verb.iter().copied().chain(picked).collect::<Vec<_>>())
    };
    if stack.host == generators.host {
        return vec![call(stack, None)];
    }
    [call(stack, Some(false)), call(generators, Some(true))].into_iter().filter(|(_, args)| args.len() > verb.len()).collect()
}

/// Runs `command` with stdout inherited and stderr shown line by line as it comes; returns its exit status and the last
/// `STDERR_TAIL_LINES` lines of its stderr.
fn status_keeping_stderr(mut command: Command) -> std::io::Result<(ExitStatus, String)> {
    let mut child = command.stderr(Stdio::piped()).spawn()?;
    let mut tail: VecDeque<String> = VecDeque::new();
    if let Some(stderr) = child.stderr.take() {
        let mut reader = BufReader::new(stderr);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&line).trim_end().to_string();
                    eprintln!("{text}");
                    if tail.len() == STDERR_TAIL_LINES {
                        tail.pop_front();
                    }
                    tail.push_back(text);
                }
            }
        }
    }
    let status = child.wait()?;
    Ok((status, Vec::from(tail).join("\n")))
}

const STDERR_TAIL_LINES: usize = 20;

/// The output of `command` (`what` names it in errors). Over ssh the call is killed once it outlives `deadline`, so a
/// stalled host costs one missed sample, not the run; a local call, and any call without a deadline, runs to its end.
fn sample_output(host: &Host, mut command: Command, deadline: Option<Instant>, what: &str) -> Result<Output, String> {
    let deadline = match (host, deadline) {
        (Host::Ssh { .. }, Some(deadline)) => deadline,
        _ => return command.output().map_err(|err| format!("loadgen run: start {what}: {err}")),
    };
    let mut child =
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|err| format!("loadgen run: start {what}: {err}"))?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    };
    let stdout = drain(child.stdout.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));
    let stderr = drain(child.stderr.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));
    let status = loop {
        match child.try_wait().map_err(|err| format!("loadgen run: wait for {what}: {err}"))? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("loadgen run: {what} outlived its sampling tick and was killed; this sample is missed"));
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let joined = |reader: std::thread::JoinHandle<Vec<u8>>| reader.join().unwrap_or_default();
    Ok(Output { status, stdout: joined(stdout), stderr: joined(stderr) })
}

/// With the stack on another host the local project may hold only generators: `docker-stats.jsonl` keys samples by
/// container name, and a local server or Postgres would merge with the host's in the report.
fn refuse_local_stack(generators: &Compose) -> Result<(), String> {
    let left = generators.output(&["ps", "-a", "-q", "postgres", "server", "perf"])?;
    if left.trim().is_empty() {
        Ok(())
    } else {
        Err(format!(
            "loadgen run: the local {PROJECT} project still has server, Postgres or perf containers, whose stats would merge \
with the stack host's; remove them first (docker compose -p {PROJECT} down)"
        ))
    }
}

/// One `docker stats` sample of the containers `ids` on `host`.
fn stats_command(host: &Host, ids: &[String]) -> Command {
    let mut args = vec!["stats", "--no-stream", "--format", "json"];
    args.extend(ids.iter().map(String::as_str));
    host.command("docker", &args, &[], &[], None)
}

/// Appends the server's request counter, stamped with the Unix ms it was read at, so the report
/// labels server-side windows on the same UTC axis as the client-side ones.
fn sample_metrics(http: &Http, out: &mut std::fs::File) -> Result<(), String> {
    let requests = report::counter_sum(&report::parse_prometheus(&http.metrics()?), report::HTTP_REQUESTS);
    let mut sample = serde_json::Map::new();
    sample.insert(report::SAMPLE_UNIX_MS.to_string(), json!(unix_ms_now()));
    sample.insert(report::HTTP_REQUESTS.to_string(), json!(requests));
    append_line(out, &Value::Object(sample))
}

fn open_append(path: &Path) -> Result<std::fs::File, String> {
    OpenOptions::new().create(true).append(true).open(path).map_err(|err| format!("loadgen run: open {}: {err}", path.display()))
}

fn drive_generators(stack: &Compose, generators: &Compose, http: &Http, dir: &Path, args: &RunArgs) -> Result<Vec<GenExit>, String> {
    let scale = format!("loadgen={}", args.generators);
    let profiling = args.profile_cpu_secs.is_some();
    let mut window_start: Option<Result<u64, String>> = None;
    for step in drive_start_order(profiling, stack.host != generators.host) {
        match step {
            DriveStart::RemoveGenerators => generators.status(&["rm", "-f", "-s", "loadgen"])?,
            DriveStart::ClearPerfOutput => clear_perf_output(&stack.host)?,
            DriveStart::ReadHostClock => window_start = Some(read_host_clock(&stack.host).map(|clock| clock.unix_secs)),
            DriveStart::GeneratorsUp => generators.status(&["up", "-d", "--no-build", "--no-deps", "--scale", &scale, "loadgen"])?,
            DriveStart::ReadGeneratorsStart => window_start = Some(generators_started_unix(generators)),
            DriveStart::StartPerf => match window_start.take().unwrap_or_else(|| Err("loadgen run: no perf window start was read".to_string())) {
                Ok(started) => start_perf(stack, dir, perf_target_env(started, profile_delay_secs(args))),
                Err(err) => perf_failed(stack, dir, &err),
            },
        }
    }
    let mut stats = open_append(&dir.join("docker-stats.jsonl"))?;
    let mut samples = open_append(&dir.join("metrics-samples.jsonl"))?;
    let mut waits = open_append(&dir.join("wait-samples.jsonl"))?;
    let start = Instant::now();
    let deadline = start + Duration::from_secs(args.duration_secs) + DRAIN_GRACE;
    let mut stop_polls = 0;
    let mut replicas = Vec::new();
    loop {
        let tick = Instant::now();
        let tick_end = tick + SAMPLE_EVERY;
        let at = start.elapsed().as_secs_f64();
        for (compose, services) in docker_sampled(stack, generators, profiling) {
            if let Err(err) = sample_docker(compose, services, at, tick_end, &mut stats) {
                eprintln!("{err}");
            }
        }
        if let Err(err) = sample_metrics(http, &mut samples) {
            eprintln!("{err}");
        }
        if let Err(err) = sample_waits(stack, at, tick_end, &mut waits) {
            eprintln!("{err}");
        }
        // A failed poll is a missed sample: before the stop the next poll decides; after it the states are only
        // returned once a poll succeeds, or marked not observed once STOP_POLLS polls failed.
        let polled = match generators.output(&["ps", "-a", "--format", "json", "loadgen"]).and_then(|text| parse_compose_ps(&text)) {
            Ok(polled) => {
                replicas = polled;
                true
            }
            Err(err) => {
                eprintln!("{err}");
                false
            }
        };
        let finished = polled && replicas.len() as u64 >= args.generators && replicas.iter().all(|replica| replica.state == "exited");
        if finished || (stop_polls > 0 && polled) {
            return Ok(replicas);
        }
        if stop_polls >= STOP_POLLS {
            eprintln!("loadgen run: docker compose ps failed {STOP_POLLS} times after the stop; the generator states are not observed");
            return Ok(unobserved(replicas));
        }
        if stop_polls > 0 {
            stop_polls += 1;
        } else if Instant::now() >= deadline {
            eprintln!("loadgen run: generators still run {}s past --duration-secs; stopping them", DRAIN_GRACE.as_secs());
            generators.status(&["stop", "loadgen"])?;
            stop_polls = 1;
            continue;
        }
        std::thread::sleep(SAMPLE_EVERY.saturating_sub(tick.elapsed()));
    }
}

/// The start of the drive, in order. The perf window opens at the generators' start on the server's clock: locally
/// the earliest `StartedAt` of the replicas (the Docker daemon's clock, which the sidecar reads too); with the stack
/// on another host, that host's clock read just before the generators' `up` (`ReadHostClock`), which opens the window
/// early by at most the `up` time, absorbed by `PROFILE_AFTER_RAMP_SECS`, never late. A remote sidecar's output
/// directory is emptied first, so the files copied back from it are this run's alone.
#[derive(Debug, PartialEq)]
enum DriveStart {
    RemoveGenerators,
    ClearPerfOutput,
    ReadHostClock,
    GeneratorsUp,
    ReadGeneratorsStart,
    StartPerf,
}

fn drive_start_order(profiling: bool, remote_stack: bool) -> Vec<DriveStart> {
    let mut order = vec![DriveStart::RemoveGenerators];
    if profiling && remote_stack {
        order.extend([DriveStart::ClearPerfOutput, DriveStart::ReadHostClock]);
    }
    order.push(DriveStart::GeneratorsUp);
    if profiling {
        if !remote_stack {
            order.push(DriveStart::ReadGeneratorsStart);
        }
        order.push(DriveStart::StartPerf);
    }
    order
}

/// The perf sidecar's `/out` on its host, relative to the checkout (compose.loadgen.yaml's bind source).
const PERF_OUT_DIR: &str = "run/loadgen/current";
/// The sidecar's files a remote run copies back into the local run directory.
const PERF_FILES: [&str; 3] = [report::PERF_LOG_FILE, report::PERF_FOLDED_FILE, report::PERF_SVG_FILE];

/// The perf sidecar as the post-drive steps see it: `Compose` is the real one.
trait PerfSidecar {
    /// Waits for the sidecar to end its recording and drawing.
    fn wait(&self) -> Result<(), String>;
    /// Brings the sidecar's files into `dir`; nothing to do when it runs on this machine, where `dir` is its `/out`.
    fn copy_back(&self, dir: &Path) -> Result<(), String>;
    /// Removes the privileged sidecar; a failure is printed, not returned.
    fn remove(&self);
}

impl PerfSidecar for Compose {
    fn wait(&self) -> Result<(), String> {
        wait_perf(self)
    }

    fn copy_back(&self, dir: &Path) -> Result<(), String> {
        copy_perf_files(&self.host, dir)
    }

    fn remove(&self) {
        remove_perf(self);
    }
}

/// The command that empties the sidecar's output directory on a remote stack host (none locally, where the run's fresh
/// `current` is that directory). The sidecar writes as root, so a container deletes the files.
fn perf_output_clear_command(host: &Host) -> Option<Command> {
    let Host::Ssh { dir, .. } = host else { return None };
    let mount = format!("{dir}/{PERF_OUT_DIR}:/out");
    Some(host.command("docker", &["run", "--rm", "-v", &mount, ALPINE_IMAGE, "find", "/out", "-mindepth", "1", "-delete"], &[], &[], None))
}

fn clear_perf_output(host: &Host) -> Result<(), String> {
    match perf_output_clear_command(host) {
        Some(command) => remote::run(command, None).map(|_| ()),
        None => Ok(()),
    }
}

/// The host script that prints `present` and the sidecar file `name`, or `absent` when the sidecar wrote none.
fn perf_file_script(name: &str) -> String {
    let path = host::quote(&format!("{PERF_OUT_DIR}/{name}"));
    format!("if [ -f {path} ]; then echo present && cat {path}; else echo absent; fi")
}

/// The file in the reply of `perf_file_script`: none when it was absent.
fn copied_file(reply: &[u8]) -> Result<Option<&[u8]>, String> {
    let at = reply.iter().position(|byte| *byte == b'\n').ok_or_else(|| "loadgen run: the perf file copy printed no present/absent line".to_string())?;
    match &reply[..at] {
        b"present" => Ok(Some(&reply[at + 1..])),
        b"absent" => Ok(None),
        other => Err(format!("loadgen run: the perf file copy printed {:?}, not present/absent", String::from_utf8_lossy(other))),
    }
}

/// Copies `PERF_FILES` from the stack host's `PERF_OUT_DIR` into `dir`, each that exists there.
fn copy_perf_files(host: &Host, dir: &Path) -> Result<(), String> {
    if *host == Host::Local {
        return Ok(());
    }
    let on = host.on();
    for name in PERF_FILES {
        let output = host.command("sh", &["-c", &perf_file_script(name)], &[], &[], None).output().map_err(|err| format!("loadgen run: start the copy of {name}{on}: {err}"))?;
        if !output.status.success() {
            return Err(format!("loadgen run: the copy of {name}{on} exited with {}: {}", output.status, String::from_utf8_lossy(&output.stderr).trim()));
        }
        if let Some(bytes) = copied_file(&output.stdout)? {
            std::fs::write(dir.join(name), bytes).map_err(|err| format!("loadgen run: write {name}: {err}"))?;
        }
    }
    Ok(())
}

/// The stack host's clock against this machine's.
#[derive(Debug, PartialEq)]
struct HostClock {
    /// The host's Unix seconds, floored as `date +%s` prints them.
    unix_secs: u64,
    /// The host's Unix ms minus this machine's at the midpoint of the ssh round trip: informational only.
    offset_ms: i64,
}

/// Reads the stack host's `date +%s.%N` over ssh, with this machine's Unix ms just before and after the call.
fn read_host_clock(host: &Host) -> Result<HostClock, String> {
    let before = unix_ms_now();
    let reply = remote::run(host.command("date", &["+%s.%N"], &[], &[], None), None)?;
    host_clock(&reply, before, unix_ms_now())
}

/// `date +%s.%N` output read between this machine's `before_ms` and `after_ms`.
fn host_clock(reply: &str, before_ms: u64, after_ms: u64) -> Result<HostClock, String> {
    let text = reply.trim();
    let bad = || format!("loadgen run: the host's date +%s.%N printed {text:?}, not seconds.nanoseconds");
    let (secs, fraction) = text.split_once('.').ok_or_else(bad)?;
    let unix_secs: u64 = secs.parse().map_err(|_| bad())?;
    if fraction.is_empty() || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(bad());
    }
    let millis: i128 = format!("{fraction:0<3}")[..3].parse().map_err(|_| bad())?;
    let host_ms = i128::from(unix_secs) * 1000 + millis;
    let midpoint = (i128::from(before_ms) + i128::from(after_ms)) / 2;
    let offset_ms = i64::try_from(host_ms - midpoint).map_err(|_| bad())?;
    Ok(HostClock { unix_secs, offset_ms })
}

/// Records a perf failure for the report (I5) once the sidecar's files are here: the run goes on without a profile.
fn perf_failed(sidecar: &impl PerfSidecar, dir: &Path, error: &str) {
    match sidecar.copy_back(dir) {
        Ok(()) => record_perf_failure(dir, error),
        Err(copy) => record_perf_failure(dir, &format!("{error}\n{copy}")),
    }
}

/// Writes `PERF_ERROR_FILE`: `error` and the end of the local `PERF_LOG_FILE`.
fn record_perf_failure(dir: &Path, error: &str) {
    let log = std::fs::read_to_string(dir.join(report::PERF_LOG_FILE)).unwrap_or_default();
    let tail: Vec<&str> = log.lines().rev().take(20).collect();
    let mut text = error.to_string();
    if !tail.is_empty() {
        text.push_str(&format!("\nThe end of {}:\n", report::PERF_LOG_FILE));
        for line in tail.into_iter().rev() {
            text.push_str(line);
            text.push('\n');
        }
    }
    eprintln!("loadgen run: no CPU profile: {text}");
    if let Err(err) = std::fs::write(dir.join(report::PERF_ERROR_FILE), text) {
        eprintln!("loadgen run: write {}: {err}", report::PERF_ERROR_FILE);
    }
}

/// Starts the perf sidecar beside the generators. --no-deps keeps compose from recreating the server it shares a pid
/// namespace with; the sidecar sleeps until the absolute unix time in `target` (`LOADGEN_PROFILE_AT_UNIX`).
fn start_perf(compose: &Compose, dir: &Path, target: (String, String)) {
    let perf = compose.with_env(&target.0, target.1);
    let started = perf.status(&["rm", "-f", "-s", "perf"]).and_then(|()| perf.status(&["up", "-d", "--no-build", "--no-deps", "perf"]));
    if let Err(err) = started {
        perf_failed(compose, dir, &err);
    }
}

/// The earliest `State.StartedAt` of the loadgen replicas, in unix seconds of the Docker daemon's clock (the clock the
/// sidecar's `date +%s` reads too, so host/VM skew does not shift the window).
fn generators_started_unix(compose: &Compose) -> Result<u64, String> {
    let ids: Vec<String> = compose.output(&GENERATOR_IDS_ARGS)?.lines().map(str::trim).filter(|id| !id.is_empty()).map(str::to_string).collect();
    if ids.is_empty() {
        return Err("loadgen run: no loadgen replica to read a start time from".to_string());
    }
    let on = compose.host.on();
    let output = inspect_command(&compose.host, &ids).output().map_err(|err| format!("loadgen run: start docker inspect{on}: {err}"))?;
    if !output.status.success() {
        return Err(format!("loadgen run: docker inspect{on} exited with {}", output.status));
    }
    earliest_started_unix(&without_oneoffs(&String::from_utf8_lossy(&output.stdout)))
}

/// `docker inspect` of the containers `ids` on `host`, printing each one's one-off label and start time.
fn inspect_command(host: &Host, ids: &[String]) -> Command {
    let mut args = vec!["inspect", "--format", INSPECT_STARTED_FORMAT];
    args.extend(ids.iter().map(String::as_str));
    host.command("docker", &args, &[], &[], None)
}

/// `compose ps` argv listing every loadgen container, one-off `compose run` leftovers included.
const GENERATOR_IDS_ARGS: [&str; 4] = ["ps", "-a", "-q", "loadgen"];
/// Each line: the compose one-off label, a space, then `State.StartedAt`.
const INSPECT_STARTED_FORMAT: &str = "{{index .Config.Labels \"com.docker.compose.oneoff\"}} {{.State.StartedAt}}";

/// The `StartedAt` stamps of the lines whose one-off label is not `True`: a smoke container left by an interrupted
/// `compose run --rm` has an older start and is not a drive generator.
pub fn without_oneoffs(text: &str) -> String {
    text.lines().filter_map(|line| line.trim().split_once(' ')).filter(|(oneoff, _)| !oneoff.eq_ignore_ascii_case("true")).map(|(_, stamp)| stamp).collect::<Vec<_>>().join("\n")
}

/// The earliest of the RFC3339 UTC timestamps, one per line (docker's `State.StartedAt`, e.g.
/// `2026-12-02T20:45:49.482123456Z`), as unix seconds rounded up so the window never opens before the generators'
/// offset the fit check assumed.
pub fn earliest_started_unix(text: &str) -> Result<u64, String> {
    let mut earliest: Option<u64> = None;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let secs = rfc3339_utc_unix_ceil(line)?;
        earliest = Some(earliest.map_or(secs, |best| best.min(secs)));
    }
    earliest.ok_or_else(|| "loadgen run: docker inspect printed no start time".to_string())
}

fn rfc3339_utc_unix_ceil(stamp: &str) -> Result<u64, String> {
    let bad = || format!("loadgen run: {stamp:?} is not an RFC3339 UTC time");
    let body = stamp.strip_suffix('Z').ok_or_else(bad)?;
    let (date, time) = body.split_once('T').ok_or_else(bad)?;
    let num = |part: Option<&str>| part.and_then(|p| p.parse::<u64>().ok()).ok_or_else(bad);
    let mut d = date.split('-');
    let (year, month, day) = (num(d.next())?, num(d.next())?, num(d.next())?);
    let (clock, fraction) = match time.split_once('.') {
        Some((clock, fraction)) => (clock, Some(fraction)),
        None => (time, None),
    };
    let mut t = clock.split(':');
    let (hour, minute, second) = (num(t.next())?, num(t.next())?, num(t.next())?);
    if d.next().is_some() || t.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 || year < 1970 {
        return Err(bad());
    }
    let fractional = match fraction {
        Some(digits) if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => digits.bytes().any(|b| b != b'0'),
        Some(_) => return Err(bad()),
        None => false,
    };
    // Days from the civil date (Howard Hinnant's algorithm), March-based years.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Ok(days * 86_400 + hour * 3600 + minute * 60 + second + u64::from(fractional))
}

/// The one source of the window's start: the generators' earliest start (unix seconds, daemon clock) plus the delay, so
/// the window opens at the drive offset the fit check assumed.
pub fn perf_target_env(started_unix_secs: u64, delay_secs: u64) -> (String, String) {
    ("LOADGEN_PROFILE_AT_UNIX".to_string(), started_unix_secs.saturating_add(delay_secs).to_string())
}

/// Waits for the perf sidecar to finish its recording, `perf script` and inferno while the server still runs, copies
/// its files back from a remote stack host, and writes `PERF_ERROR_FILE` when it did not end cleanly within
/// `PERF_GRACE` or its files could not be copied.
fn finish_perf(sidecar: &impl PerfSidecar, dir: &Path) {
    // A sidecar that failed to start may still exist (created, not running) and holds its bind mount, so the
    // removal below runs whatever the outcome.
    let failed_before = dir.join(report::PERF_ERROR_FILE).is_file();
    let outcome = if failed_before { Ok(()) } else { sidecar.wait() };
    // After the wait (the sidecar writes the flamegraph last) and before anything reads the log.
    let failure = match (outcome, sidecar.copy_back(dir)) {
        (Ok(()), Ok(())) => None,
        (Err(err), Ok(())) | (Ok(()), Err(err)) => Some(err),
        (Err(err), Err(copy)) => Some(format!("{err}\n{copy}")),
    };
    match failure {
        // The earlier failure stays the recorded one.
        Some(err) if failed_before => eprintln!("{err}"),
        Some(err) => record_perf_failure(dir, &err),
        None => {}
    }
    sidecar.remove();
}

/// Removes the privileged perf sidecar; a failure is printed, not returned.
fn remove_perf(compose: &Compose) {
    if let Err(err) = compose.status(&["rm", "-f", "-s", "perf"]) {
        eprintln!("{err}");
    }
}

fn wait_perf(compose: &Compose) -> Result<(), String> {
    let deadline = Instant::now() + PERF_GRACE;
    loop {
        match compose.output(&["ps", "-a", "--format", "json", "perf"]).and_then(|text| parse_compose_ps(&text)) {
            Ok(rows) => match rows.first() {
                Some(row) if row.state == "exited" => {
                    break match row.exit_code {
                        Some(0) => Ok(()),
                        Some(code) => Err(format!("the perf sidecar exited with code {code}")),
                        None => Err("the perf sidecar exited with no exit code".to_string()),
                    };
                }
                Some(_) => {}
                None => break Err("the perf sidecar is gone; no exit code to read".to_string()),
            },
            Err(err) => eprintln!("{err}"),
        }
        if Instant::now() >= deadline {
            break Err(format!("the perf sidecar still ran {} s after the drive; stopped", PERF_GRACE.as_secs()));
        }
        std::thread::sleep(SAMPLE_EVERY);
    }
}

/// What follows the drive, in order. The perf wait comes last: it is idle time, and the Postgres after-snapshot and
/// the plans must not include it, yet it still runs before the run directory is renamed (the sidecar's bind mount).
#[derive(Debug, PartialEq)]
enum PostDrive {
    SnapshotAfter,
    ExplainTop,
    FinishPerf,
}

fn post_drive_order(profiling: bool) -> Vec<PostDrive> {
    let mut order = vec![PostDrive::SnapshotAfter, PostDrive::ExplainTop];
    if profiling {
        order.push(PostDrive::FinishPerf);
    }
    order
}

/// The network the generators run on, from the resolved compose config: `bridge` when the service joins a named network
/// (the default driver of `generators`), else its `network_mode`.
fn generator_network_mode(services: &Value) -> Value {
    match services.pointer("/loadgen/network_mode") {
        Some(mode) => mode.clone(),
        None if services.pointer("/loadgen/networks/generators").is_some() => json!("bridge"),
        None => Value::Null,
    }
}

/// The value after `flag` in the generators' entrypoint, from the resolved compose config: the address they dial.
fn generator_flag(services: &Value, flag: &str) -> Value {
    let entrypoint = services.pointer("/loadgen/entrypoint").and_then(Value::as_array);
    let at = entrypoint.and_then(|args| args.iter().position(|arg| arg.as_str() == Some(flag)));
    match (entrypoint, at) {
        (Some(args), Some(at)) => args.get(at + 1).cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

/// The host network sysctls the bench sets: both UDP buffer caps.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct NetSysctls {
    pub rmem_max: u64,
    pub wmem_max: u64,
}

/// `sysctl net.core.rmem_max net.core.wmem_max` output (`name = value` lines). NULs are
/// stripped first: wsl.exe can emit them (UTF-16 output read as bytes).
pub fn parse_net_sysctls(text: &str) -> Result<NetSysctls, String> {
    let text: String = text.chars().filter(|c| *c != '\0' && *c != '\u{feff}').collect();
    let values = |name: &str| -> Result<Vec<u64>, String> {
        text.lines()
            .find_map(|line| line.split_once('=').filter(|(key, _)| key.trim() == name).map(|(_, value)| value.to_string()))
            .ok_or_else(|| format!("loadgen run: sysctl output has no {name}: {text:?}"))?
            .split_whitespace()
            .map(|word| word.parse().map_err(|err| format!("loadgen run: sysctl {name} is not a number: {err}")))
            .collect()
    };
    let single = |name: &str| -> Result<u64, String> {
        match values(name)?.as_slice() {
            [value] => Ok(*value),
            other => Err(format!("loadgen run: sysctl {name} has {} values, want 1", other.len())),
        }
    };
    Ok(NetSysctls { rmem_max: single("net.core.rmem_max")?, wmem_max: single("net.core.wmem_max")? })
}

/// Sets the Docker host's two UDP buffer caps and reads them back (host mode forbids per-service `sysctls`; the
/// generators' ephemeral port range is a compose `sysctls` of their own bridge network). On Windows the host is the Docker Desktop WSL2 VM, where a privileged container may not write
/// /proc/sys, so the set runs as root in the `docker-desktop` distro; elsewhere it runs in a one-shot privileged
/// container on the host network. The read-back is the same unprivileged host-network container on both, so it sees the
/// network namespace the stack's containers share. The setting does not survive a Docker VM restart, so every run
/// sets it. Both run on the stack's host.
fn raise_net_sysctls(host: &Host) -> Result<NetSysctls, String> {
    let strip = |bytes: &[u8]| String::from_utf8_lossy(bytes).chars().filter(|c| *c != '\0').collect::<String>();
    let on = host.on();
    let run = |mut command: Command, what: &str| -> Result<String, String> {
        let program = command.get_program().to_string_lossy().into_owned();
        let output = command.output().map_err(|err| format!("loadgen run: start {program} to {what} the network sysctls{on}: {err}"))?;
        if !output.status.success() {
            return Err(format!("loadgen run: {what} the network sysctls{on} exited with {}: {}", output.status, strip(&output.stderr).trim()));
        }
        Ok(strip(&output.stdout))
    };
    run(sysctl_set_command(host), "set")?;
    let read = parse_net_sysctls(&run(sysctl_read_command(host), "read back")?)?;
    let want = NetSysctls { rmem_max: UDP_BUFFER_MAX, wmem_max: UDP_BUFFER_MAX };
    if read != want {
        return Err(format!("loadgen run: the network sysctls read back as {read:?}, not {want:?}"));
    }
    Ok(read)
}

/// The command that sets both UDP buffer caps on `host`: through wsl.exe on a local Windows machine (Docker Desktop),
/// else a one-shot privileged container on the host network.
fn sysctl_set_command(host: &Host) -> Command {
    // No quotes in the script: it crosses wsl.exe's command-line parsing.
    let set = format!("sysctl -w net.core.rmem_max={UDP_BUFFER_MAX} net.core.wmem_max={UDP_BUFFER_MAX}");
    if cfg!(windows) && *host == Host::Local {
        host.command("wsl.exe", &["-d", "docker-desktop", "-u", "root", "sh", "-c", &set], &[], &[], None)
    } else {
        host.command("docker", &["run", "--rm", "--privileged", "--network", "host", ALPINE_IMAGE, "sh", "-c", &set], &[], &[], None)
    }
}

/// The unprivileged host-network container that reads both UDP buffer caps back on `host`.
fn sysctl_read_command(host: &Host) -> Command {
    host.command("docker", &["run", "--rm", "--network", "host", ALPINE_IMAGE, "sysctl", "net.core.rmem_max", "net.core.wmem_max"], &[], &[], None)
}

/// Every variable the files of `COMPOSE_FILES` read, as `${VAR}` or as a pass-through `environment` entry, except
/// those of `COMPOSE_VARS_NOT_FORWARDED` (a test pins that each variable of the files is in exactly one of the two), so
/// a remote stack is built and configured from the same values as a local one.
const COMPOSE_VARS: [&str; 37] = [
    "ADMINCTL_USER",
    "SWAROG_FEATURES",
    "LORE_LOGIN_AUDIENCE",
    "SWAROG_BIND",
    "SWAROG_HTTP_PORT",
    "TLS_MODE",
    "TLS_CERT_PATH",
    "TLS_KEY_PATH",
    "PLAYER_TLS_CERT_PATH",
    "PLAYER_TLS_KEY_PATH",
    "ACME_DOMAINS",
    "ACME_CONTACT",
    "TRUSTED_PROXY_CIDRS",
    "ADMIN_DEPLOYMENT_NAME",
    "ACCOUNTS_OIDC_ISSUER",
    "LORE_AUDIENCE",
    "LORE_RESOURCE_TEMPLATE",
    "LORE_ROOT_DOMAINS",
    "MAIL_PROVIDER",
    "MAIL_FROM",
    "MAIL_SMTP_HOST",
    "MAIL_SMTP_PORT",
    "MAIL_SMTP_USERNAME",
    "MAIL_SMTP_TLS",
    "LOADGEN_SERVER_PROFILE",
    "LOADGEN_HTTP_PORT",
    "LOADGEN_SERVER_CPUS",
    "LOADGEN_SERVER_MEM",
    "LOADGEN_SERVER_HOST",
    "LOADGEN_FRONTS",
    "LOADGEN_API_KEY",
    "LOADGEN_PLAYERS",
    "LOADGEN_RAMP_PER_SEC",
    "LOADGEN_DURATION_SECS",
    "LOADGEN_PARTY_HOLD_SECS",
    "LOADGEN_PROFILE_AT_UNIX",
    "LOADGEN_PROFILE_SECS",
];

/// The compose variables a run never forwards: over ssh each forwarded value is an argument of the remote `env`, so a
/// secret would sit in argv on both hosts. The loadgen stack needs none of them: compose.dev.yaml fixes the KEK and,
/// with compose.loadgen.yaml, the database password and URL; the bench sends no mail; and the TLS directory is a bind
/// source path of this machine, meaningless on the remote host. `run_env` forwards only `COMPOSE_VARS`; this list
/// exists so the tests can pin that every compose variable is in exactly one of the two lists.
#[cfg(test)]
const COMPOSE_VARS_NOT_FORWARDED: [&str; 4] = ["SWAROG_DB_PASSWORD", "ACCOUNTS_SIGNING_KEK", "MAIL_SMTP_PASSWORD", "SWAROG_TLS_DIR"];

/// The environment of every compose call of the run, on either host: each `COMPOSE_VARS` variable this process has
/// (`lookup`), with the run's own values (`compose_env` and `http_port`) on top. The server host is the run's alone:
/// a shell value is never forwarded, and `Compose::command` removes it when the run sets none. A local call inherits
/// the same values anyway; over ssh this list is all the host's compose sees.
fn run_env(args: &RunArgs, server_host: Option<&str>, http_port: &str, lookup: impl Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let mut own = compose_env(args, server_host);
    own.push(("LOADGEN_HTTP_PORT".to_string(), http_port.to_string()));
    let mut env: Vec<(String, String)> = COMPOSE_VARS
        .iter()
        .filter(|key| **key != SERVER_HOST_VAR && !own.iter().any(|(name, _)| name == *key))
        .filter_map(|key| lookup(key).map(|value| (key.to_string(), value)))
        .collect();
    env.extend(own);
    env
}

/// The run's own values of compose.loadgen.yaml's variables: the generators' load, API key and server host (only
/// when `server_host` is set), the server's CPU limit and cargo profile, and the perf window's length. `run_env`
/// adds the HTTP port and the inherited rest.
fn compose_env(args: &RunArgs, server_host: Option<&str>) -> Vec<(String, String)> {
    let server_profile = if args.profile_cpu_secs.is_some() { SERVER_PROFILE_PROFILING } else { SERVER_PROFILE_DEFAULT };
    let mut env = vec![
        ("LOADGEN_FRONTS".to_string(), args.fronts.clone()),
        ("LOADGEN_SERVER_CPUS".to_string(), args.server_cpus.clone()),
        ("LOADGEN_API_KEY".to_string(), args.api_key.clone()),
        ("LOADGEN_SERVER_PROFILE".to_string(), server_profile.to_string()),
    ];
    if let Some(secs) = args.profile_cpu_secs {
        env.push(("LOADGEN_PROFILE_SECS".to_string(), secs.to_string()));
    }
    if !args.smoke_only {
        env.push(("LOADGEN_PLAYERS".to_string(), args.players_per_generator.to_string()));
        env.push(("LOADGEN_RAMP_PER_SEC".to_string(), args.ramp_per_generator.to_string()));
        env.push(("LOADGEN_DURATION_SECS".to_string(), args.duration_secs.to_string()));
        env.push(("LOADGEN_PARTY_HOLD_SECS".to_string(), args.party_hold_secs.to_string()));
    }
    if let Some(host) = server_host {
        env.push((SERVER_HOST_VAR.to_string(), host.to_string()));
    }
    env
}

/// The `docker compose` arguments of the smoke generator. It is a `compose run` of the load
/// generators' service, so it would inherit `LOADGEN_PARTY_HOLD_SECS`; the smoke checks the plain
/// mix, and `drive` refuses `--smoke` with a hold.
fn smoke_command(out_dir: &str) -> [&str; 9] {
    ["run", "--rm", "--no-deps", "-e", "LOADGEN_PARTY_HOLD_SECS=0", "loadgen", "--smoke", "--out-dir", out_dir]
}

fn finish(dir: &Path) -> Result<PathBuf, String> {
    let report = report::load(dir)?;
    write_json(&dir.join("report.json"), &report)?;
    let title = dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let markdown = dir.join("report.md");
    std::fs::write(&markdown, report::markdown(&title, &report)).map_err(|err| format!("loadgen run: write {}: {err}", markdown.display()))?;
    Ok(markdown)
}

/// The `services` of `compose`'s resolved config on its host.
fn compose_services(compose: &Compose) -> Result<Value, String> {
    let on = compose.host.on();
    let config: Value =
        serde_json::from_str(&compose.output(&["config", "--format", "json"])?).map_err(|err| format!("loadgen run: docker compose config{on} is not JSON: {err}"))?;
    Ok(config.get("services").cloned().unwrap_or(Value::Null))
}

/// A port of the run as nft and the listener check take it.
fn port_number(port: &str) -> Result<u16, String> {
    port.trim().parse().map_err(|err| format!("loadgen run: port {port:?} is not a port number: {err}"))
}

/// The listener check on the stack's host after `/readyz`.
fn check_exposure(stack: &Compose, http_port: &str) -> Result<(), String> {
    let mut containers = Vec::new();
    for service in ["server", "postgres"] {
        containers.push((service, stack.output(&["ps", "-q", service])?.trim().to_string()));
    }
    exposure::check_listeners(&stack.host, &containers, port_number(http_port)?, port_number(QUIC_PORT)?)
}

/// The `--remote` facts `config.json` records under `stack`.
struct RemoteStack<'a> {
    remote: &'a Remote,
    /// The address the generators dial, resolved from the ssh alias.
    host: &'a str,
    /// The commit checked out and built on the host.
    commit: &'a str,
    clock_offset_ms: i64,
}

/// `config.json`'s `stack` object: `remote` false for a local run; with `--remote` the ssh alias, the resolved host,
/// the checkout directory, the commit built there and the host clock's offset from this machine's (informational).
fn stack_json(remote: Option<&RemoteStack>) -> Value {
    match remote {
        None => json!({ "remote": false }),
        Some(stack) => json!({
            "remote": true,
            "alias": stack.remote.alias,
            "host": stack.host,
            "dir": stack.remote.dir,
            "commit": stack.commit,
            "clock_offset_ms": stack.clock_offset_ms,
        }),
    }
}

/// `config.json`: the run's arguments, where the stack ran (`stack`), and what the resolved compose configs say ran;
/// the server and Postgres fields come from the stack's host, the generators' from this machine. `udp_buffers` is one
/// pair: both hosts' caps are set to `UDP_BUFFER_MAX` and read back equal to it, or the run stops.
fn config_json(args: &RunArgs, services: &Value, generator_services: &Value, http_port: &str, net: NetSysctls, stack: Value) -> Value {
    json!({
        "args": args,
        "stack": stack,
        "network_mode": services.pointer("/server/network_mode"),
        "ports": { "postgres": PG_PORT, "http": http_port, "quic": QUIC_PORT },
        "generators": {
            "network_mode": generator_network_mode(generator_services),
            "subnet": GENERATOR_SUBNET,
            "ip_local_port_range": generator_services.pointer("/loadgen/sysctls/net.ipv4.ip_local_port_range"),
            "http_base": generator_flag(generator_services, "--http-base"),
            "quic_addr": generator_flag(generator_services, "--quic-addr"),
        },
        "udp_buffers": { "rmem_max": net.rmem_max, "wmem_max": net.wmem_max },
        "server_environment": redact(services.pointer("/server/environment").unwrap_or(&Value::Null)),
        "server_cpus": services.pointer("/server/cpus"),
        "server_mem_limit": services.pointer("/server/mem_limit"),
        "postgres_command": services.pointer("/postgres/command"),
    })
}

pub fn execute(args: &RunArgs) -> Result<PathBuf, String> {
    let root = std::env::current_dir().map_err(|err| format!("loadgen run: read the working directory: {err}"))?;
    for file in COMPOSE_FILES {
        if !root.join(file).is_file() {
            return Err(format!("loadgen run: start it from the repo root; {file} is missing in {}", root.display()));
        }
    }
    refuse_live_toolchain()?;
    let out_root = root.join("run").join("loadgen");
    std::fs::create_dir_all(&out_root).map_err(|err| format!("loadgen run: create {}: {err}", out_root.display()))?;
    let _lock = RunLock::acquire(&out_root.join(".lock"))?;
    ensure_ca(&root.join("run").join("loadgen-ca"))?;
    let http_port = std::env::var("LOADGEN_HTTP_PORT").ok().filter(|port| !port.trim().is_empty()).unwrap_or_else(|| DEFAULT_HTTP_PORT.to_string());
    let prepared = match &args.remote {
        Some(target) => Some(remote::prepare(target, &root, &out_root)?),
        None => None,
    };
    // The stack half runs on the --remote host, the generators always here, dialling the host's address.
    let server_host = prepared.as_ref().map(|prepared| prepared.server_host.as_str());
    let env = run_env(args, server_host, &http_port, |key| std::env::var(key).ok());
    let stack = Compose { root, env: env.clone(), host: args.remote.as_ref().map_or(Host::Local, Remote::host) };
    let generators = Compose { root: stack.root.clone(), env, host: Host::Local };
    let http = Http::new(server_host.unwrap_or(LOCAL_SERVER_HOST), &http_port)?;
    if stack.host != generators.host {
        refuse_local_stack(&generators)?;
    }
    if args.fresh {
        stack.status(&["down", "-v"])?;
    }
    let images: &[&str] = if args.profile_cpu_secs.is_some() { &["server", "loadgen", "perf"] } else { &["server", "loadgen"] };
    for (compose, call) in per_host(&stack, &generators, &["build"], images) {
        compose.status(&call)?;
    }
    let net = raise_net_sysctls(&stack.host)?;
    if generators.host != stack.host {
        // The generators' UDP sockets live in this machine's Docker VM, so its caps are raised too.
        raise_net_sysctls(&generators.host)?;
    }
    if let (Some(target), Some(prepared)) = (&args.remote, &prepared) {
        exposure::install(target, &prepared.server_host, port_number(&http_port)?, port_number(QUIC_PORT)?)?;
    }
    let started = (|| -> Result<(), String> {
        stack.status(&["up", "-d", "postgres", "server"])?;
        http.wait_ready()?;
        if args.remote.is_some() {
            check_exposure(&stack, &http_port)?;
        }
        Ok(())
    })();
    if let Err(err) = started {
        // On the remote host a stack that failed to start, to answer /readyz or the listener check goes down at once:
        // its sockets were never checked (or were refused). A local run keeps it up to inspect, as before.
        if args.remote.is_some() {
            if let Err(down) = stack.status(&["down"]) {
                return Err(format!("{err}\n{down}"));
            }
        }
        return Err(err);
    }
    stack
        .psql("CREATE EXTENSION IF NOT EXISTS pg_stat_statements;")
        .map_err(|err| format!("{err}\nloadgen run: pg_stat_statements is not usable in the postgres container"))?;
    let current = out_root.join("current");
    prepare_current(&current, &out_root)?;
    // The server and Postgres fields come from the stack's host, the generators' from this machine.
    let services = compose_services(&stack)?;
    let generator_services = if generators.host == stack.host { services.clone() } else { compose_services(&generators)? };
    let remote_stack = match (&args.remote, &prepared) {
        (Some(remote), Some(prepared)) => Some(RemoteStack {
            remote,
            host: &prepared.server_host,
            commit: &prepared.commit,
            clock_offset_ms: read_host_clock(&stack.host)?.offset_ms,
        }),
        _ => None,
    };
    write_json(&current.join("config.json"), &config_json(args, &services, &generator_services, &http_port, net, stack_json(remote_stack.as_ref())))?;
    let mut before_pg = Value::Null;
    let smoke_out = if args.smoke_only { "/out" } else { "/out/smoke" };
    for setup in setup_order(args.smoke_only) {
        match setup {
            Setup::Smoke => {
                if let Err(err) = generators.status(&smoke_command(smoke_out)) {
                    let kept = rename_free(&current, &out_root, &format!("{}-smoke-failed", now_stamp()))?;
                    return Err(format!("{err}\nloadgen run: the smoke generator failed; its files are in {}", kept.display()));
                }
            }
            Setup::Baseline => {
                stack.psql("SELECT pg_stat_statements_reset();")?;
                before_pg = snapshot(&stack, &http, &current, "before")?;
            }
        }
    }
    let exits = if args.smoke_only {
        Vec::new()
    } else {
        match drive_generators(&stack, &generators, &http, &current, args) {
            Ok(exits) => exits,
            Err(err) => {
                for (compose, call) in per_host(&stack, &generators, &["rm", "-f", "-s"], &["loadgen", "perf"]) {
                    if let Err(stop) = compose.status(&call) {
                        eprintln!("{stop}");
                    }
                }
                return Err(err);
            }
        }
    };
    let mut after_pg = Value::Null;
    let post_drive = (|| -> Result<(), String> {
        for step in post_drive_order(args.profile_cpu_secs.is_some()) {
            match step {
                PostDrive::SnapshotAfter => after_pg = snapshot(&stack, &http, &current, "after")?,
                PostDrive::ExplainTop => {
                    if let Err(err) = explain_top(&stack, &current, &before_pg, &after_pg) {
                        plans_failed(&current, &err);
                    }
                }
                PostDrive::FinishPerf => finish_perf(&stack, &current),
            }
        }
        Ok(())
    })();
    if let Err(err) = post_drive {
        // The privileged sidecar must not outlive a failed run, as on the drive-error path above.
        remove_perf(&stack);
        return Err(err);
    }
    write_json(&current.join("generators.json"), &exits)?;
    if !args.smoke_only {
        generators.status(&["rm", "-f", "-s", "loadgen"])?;
    }
    for exit in exits.iter().filter(|exit| exit.exit_code != Some(0)) {
        eprintln!("loadgen run: generator {} ended {} with exit code {:?}", exit.name, exit.state, exit.exit_code);
    }
    let dir = rename_free(&current, &out_root, &now_stamp())?;
    let markdown = finish(&dir)?;
    if args.down {
        stack.status(&["down"])?;
    }
    Ok(markdown)
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
