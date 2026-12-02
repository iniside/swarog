//! `loadgen drive`: ramps virtual players at a fixed rate, pins each to one front by ratio, runs its
//! setup once and then the op mix until the deadline, and writes `<out-dir>/gen-<HOSTNAME>.json`.
//! `--smoke` instead runs two players per front through one session refresh and every op once, and
//! fails on any non-success or on any op of an enabled front that was never called.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::fronts::{Conn, Failure, Front, Fronts, FrontsConfig, Outcome, Session, SessionKeeper, WsClose, DEFAULT_API_KEY};
use crate::mix::{self, Action};
use crate::stats::{unix_ms_now, GenReport, Stats};

pub const USAGE: &str = "loadgen drive [--http-base <url>] [--quic-addr <host:port>] [--server-name <name>] [--ca <file>] \
[--api-key <key>] [--players <n>] [--ramp-per-sec <r>] [--duration-secs <d>] [--think-ms <t>] [--fronts <http,quic,ws>] [--out-dir <dir>] \
[--smoke]";

const SMOKE_BUDGET: Duration = Duration::from_secs(120);
const SMOKE_POLL: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrontRatio {
    pub http: u32,
    pub quic: u32,
    pub ws: u32,
}

impl FrontRatio {
    pub fn parse(text: &str) -> Result<FrontRatio, String> {
        let parts: Vec<&str> = text.split(',').map(str::trim).collect();
        let [http, quic, ws] = parts.as_slice() else {
            return Err(format!("loadgen: --fronts takes three weights http,quic,ws, got {text:?}"));
        };
        let weight = |part: &str| part.parse::<u32>().map_err(|_| format!("loadgen: --fronts weight {part:?} is not a whole number"));
        let ratio = FrontRatio { http: weight(http)?, quic: weight(quic)?, ws: weight(ws)? };
        if ratio.total() == 0 {
            return Err("loadgen: --fronts weights are all zero".to_string());
        }
        Ok(ratio)
    }

    pub fn weight(&self, front: Front) -> u32 {
        match front {
            Front::Http => self.http,
            Front::Quic => self.quic,
            Front::Ws => self.ws,
        }
    }

    fn total(&self) -> u32 {
        self.http + self.quic + self.ws
    }

    pub fn used(&self) -> Vec<Front> {
        Front::ALL.into_iter().filter(|front| self.weight(*front) > 0).collect()
    }

    /// The front of each of `players` players: each next player goes to the front furthest below its
    /// share, so every prefix of the ramp keeps the ratio as closely as whole players allow.
    pub fn assign(&self, players: usize) -> Vec<Front> {
        let total = u64::from(self.total());
        let mut counts = [0u64; 3];
        let mut fronts = Vec::with_capacity(players);
        for placed in 1..=players as u64 {
            let (index, front) = Front::ALL
                .into_iter()
                .enumerate()
                .filter(|(_, front)| self.weight(*front) > 0)
                .max_by_key(|(index, front)| {
                    let deficit = i128::from(self.weight(*front)) * i128::from(placed) - i128::from(counts[*index]) * i128::from(total);
                    (deficit, std::cmp::Reverse(*index))
                })
                .expect("loadgen: a ratio has a front with weight");
            counts[index] += 1;
            fronts.push(front);
        }
        fronts
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriveArgs {
    pub http_base: String,
    pub quic_addr: String,
    pub server_name: String,
    pub ca: Option<PathBuf>,
    pub api_key: String,
    pub players: usize,
    pub ramp_per_sec: u64,
    pub duration_secs: u64,
    pub think_ms: u64,
    pub fronts: FrontRatio,
    pub out_dir: PathBuf,
    pub smoke: bool,
    pub host: String,
}

/// Parses the arguments after `drive`. `--players`, `--ramp-per-sec` and `--duration-secs` fall back
/// to `LOADGEN_PLAYERS`, `LOADGEN_RAMP_PER_SEC` and `LOADGEN_DURATION_SECS`, because scaled replicas
/// share one argv; `host` is `HOSTNAME` (the container id in Docker), else `COMPUTERNAME`.
pub fn parse(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> Result<DriveArgs, String> {
    let mut drive = DriveArgs {
        http_base: "http://127.0.0.1:8080".to_string(),
        quic_addr: "127.0.0.1:9100".to_string(),
        server_name: "localhost".to_string(),
        ca: None,
        api_key: DEFAULT_API_KEY.to_string(),
        players: 100,
        ramp_per_sec: 50,
        duration_secs: 60,
        think_ms: 2000,
        fronts: FrontRatio { http: 40, quic: 30, ws: 30 },
        out_dir: PathBuf::from("."),
        smoke: false,
        host: String::new(),
    };
    let (mut players, mut ramp, mut duration) = (None, None, None);
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        if flag == "--smoke" {
            drive.smoke = true;
            continue;
        }
        let value = rest.next().ok_or_else(|| format!("loadgen: {flag} needs a value\nusage: {USAGE}"))?.clone();
        match flag.as_str() {
            "--http-base" => drive.http_base = value,
            "--quic-addr" => drive.quic_addr = value,
            "--server-name" => drive.server_name = value,
            "--ca" => drive.ca = Some(PathBuf::from(value)),
            "--api-key" => drive.api_key = value,
            "--players" => players = Some(value),
            "--ramp-per-sec" => ramp = Some(value),
            "--duration-secs" => duration = Some(value),
            "--think-ms" => drive.think_ms = number("--think-ms", &value)?,
            "--fronts" => drive.fronts = FrontRatio::parse(&value)?,
            "--out-dir" => drive.out_dir = PathBuf::from(value),
            other => return Err(format!("loadgen: unknown flag {other:?}\nusage: {USAGE}")),
        }
    }
    if let Some(value) = players.or_else(|| env("LOADGEN_PLAYERS")) {
        drive.players = number("--players", &value)?;
    }
    if let Some(value) = ramp.or_else(|| env("LOADGEN_RAMP_PER_SEC")) {
        drive.ramp_per_sec = number("--ramp-per-sec", &value)?;
    }
    if let Some(value) = duration.or_else(|| env("LOADGEN_DURATION_SECS")) {
        drive.duration_secs = number("--duration-secs", &value)?;
    }
    for (flag, value) in [("--players", drive.players as u64), ("--ramp-per-sec", drive.ramp_per_sec), ("--duration-secs", drive.duration_secs)] {
        if value == 0 {
            return Err(format!("loadgen: {flag} must be positive"));
        }
    }
    if !drive.smoke && drive.players as u128 > u128::from(drive.ramp_per_sec) * u128::from(drive.duration_secs) {
        return Err(format!(
            "loadgen: {} players at --ramp-per-sec {} start their last player after --duration-secs {} ends; \
raise --ramp-per-sec or --duration-secs, or lower --players",
            drive.players, drive.ramp_per_sec, drive.duration_secs
        ));
    }
    drive.host = env("HOSTNAME").or_else(|| env("COMPUTERNAME")).filter(|host| !host.is_empty()).unwrap_or_else(|| "local".to_string());
    Ok(drive)
}

fn number<T: std::str::FromStr>(flag: &str, value: &str) -> Result<T, String> {
    value.trim().parse().map_err(|_| format!("loadgen: {flag} {value:?} is not a whole number"))
}

/// Runs the generator and writes its report. `Ok(false)` is a smoke run that saw a non-success or
/// left an op of an enabled front uncalled.
pub async fn run(args: DriveArgs) -> Result<bool, String> {
    let used = args.fronts.used();
    let stats = Arc::new(Stats::with_cells(mix::cells(&used)));
    let config = FrontsConfig {
        http_base: args.http_base.clone(),
        quic_addr: args.quic_addr.clone(),
        server_name: args.server_name.clone(),
        ca: args.ca.clone(),
        api_key: args.api_key.clone(),
    };
    let fronts = Arc::new(Fronts::new(&config, &used, Arc::clone(&stats))?);
    let assignment: Vec<Front> =
        if args.smoke { used.iter().flat_map(|front| [*front, *front]).collect() } else { args.fronts.assign(args.players) };
    let start = Instant::now();
    let deadline = start + if args.smoke { SMOKE_BUDGET } else { Duration::from_secs(args.duration_secs) };
    let mut partners: Vec<Option<Partner>> = partners(assignment.len()).into_iter().map(Some).collect();
    let mut players = JoinSet::new();
    for (index, front) in assignment.iter().enumerate() {
        if !args.smoke {
            let offset = Duration::from_nanos((index as u64).saturating_mul(1_000_000_000) / args.ramp_per_sec);
            tokio::time::sleep_until(start + offset).await;
        }
        if Instant::now() >= deadline {
            break;
        }
        let player = PlayerRun {
            index,
            front: *front,
            partner: partners[index].take().expect("loadgen: each partner is taken once"),
            deadline,
            smoke: args.smoke,
            think: Duration::from_millis(args.think_ms),
        };
        stats.players_started.fetch_add(1, Ordering::Relaxed);
        players.spawn(player.run(Arc::clone(&fronts)));
    }
    drop(partners);
    while let Some(joined) = players.join_next().await {
        joined.map_err(|err| format!("loadgen: a player task failed: {err}"))?;
    }
    let report = stats.report(&args.host, assignment.len() as u64);
    write_report(&args.out_dir, &report)?;
    Ok(!args.smoke || smoke_passed(&stats))
}

/// A smoke run passes when no call or connect failed, no player was stopped by a final WS close,
/// and every (front, op) it could call was called.
pub fn smoke_passed(stats: &Stats) -> bool {
    let uncalled = stats.uncalled();
    for (front, op) in &uncalled {
        eprintln!("loadgen smoke: {} {op} was never called", front.name());
    }
    stats.failures() == 0 && stats.players_stopped() == 0 && uncalled.is_empty()
}

fn write_report(out_dir: &std::path::Path, report: &GenReport) -> Result<(), String> {
    std::fs::create_dir_all(out_dir).map_err(|err| format!("loadgen: create {}: {err}", out_dir.display()))?;
    let path = out_dir.join(format!("gen-{}.json", report.host));
    let json = serde_json::to_vec_pretty(report).map_err(|err| format!("loadgen: encode report: {err}"))?;
    std::fs::write(&path, json).map_err(|err| format!("loadgen: write {}: {err}", path.display()))
}

/// The friends pairing: players 2k and 2k+1 are a pair. The odd player sends its handle to the even
/// one, which requests the friendship and sends the edge id back for the odd one to accept.
pub enum Partner {
    Alone,
    Requester { handle: oneshot::Receiver<String>, edge: oneshot::Sender<String> },
    Accepter { handle: oneshot::Sender<String>, edge: oneshot::Receiver<String> },
}

pub fn partners(players: usize) -> Vec<Partner> {
    let mut partners = Vec::with_capacity(players);
    for _ in 0..players / 2 {
        let (handle_tx, handle_rx) = oneshot::channel();
        let (edge_tx, edge_rx) = oneshot::channel();
        partners.push(Partner::Requester { handle: handle_rx, edge: edge_tx });
        partners.push(Partner::Accepter { handle: handle_tx, edge: edge_rx });
    }
    if players % 2 == 1 {
        partners.push(Partner::Alone);
    }
    partners
}

struct PlayerRun {
    index: usize,
    front: Front,
    partner: Partner,
    deadline: Instant,
    smoke: bool,
    think: Duration,
}

struct Player {
    conn: Conn,
    session: Option<SessionKeeper>,
    stats: Arc<Stats>,
    smoke: bool,
    index: usize,
    deadline: Instant,
    storage_version: i64,
    writes: u64,
    rng: u64,
    ended: Option<WsClose>,
    // Set once setup is done: from then on every call but a refresh counts in the throughput windows.
    looping: bool,
}

impl PlayerRun {
    async fn run(self, fronts: Arc<Fronts>) {
        let Ok(conn) = fronts.open(self.front).await else {
            if self.smoke {
                eprintln!("loadgen smoke: player {} could not open its {} front", self.index, self.front.name());
            }
            return;
        };
        let mut player = Player {
            conn,
            session: None,
            stats: Arc::clone(fronts.stats()),
            smoke: self.smoke,
            index: self.index,
            deadline: self.deadline,
            storage_version: 0,
            writes: 0,
            rng: 0x9E37_79B9_7F4A_7C15 ^ self.index as u64,
            ended: None,
            looping: false,
        };
        if !player.setup(&fronts, self.partner, self.deadline).await {
            return;
        }
        player.looping = true;
        if self.smoke {
            player.keep_session(true).await;
            for entry in mix::MIX {
                if player.ended().is_some() {
                    return;
                }
                player.act(&entry.action).await;
            }
            let _ = player.ended();
            return;
        }
        while player.ended().is_none() && Instant::now() < self.deadline {
            player.keep_session(false).await;
            let action = mix::pick(player.next_random());
            player.act(action).await;
            let think = jittered(self.think, player.next_random());
            tokio::time::sleep_until((Instant::now() + think).min(self.deadline)).await;
        }
    }
}

/// A think time spread uniformly over [t/2, 3t/2), so players ramped together drift apart.
pub fn jittered(think: Duration, roll: u64) -> Duration {
    let millis = think.as_millis() as u64;
    if millis == 0 {
        return Duration::ZERO;
    }
    Duration::from_millis(millis / 2 + roll % millis)
}

impl Player {
    fn next_random(&mut self) -> u64 {
        self.rng = self.rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// The close that ended the player's WS socket for good. The first time it is seen it is
    /// counted as a stopped player; after that every call fails at once and is not recorded.
    fn ended(&mut self) -> Option<WsClose> {
        if self.ended.is_none() {
            let close = self.conn.final_close()?;
            self.stats.player_stopped(self.conn.front(), &close.code);
            if self.smoke {
                eprintln!("loadgen smoke: player {} {} stopped: {}", self.index, self.conn.front().name(), close.failure().label());
            }
            self.ended = Some(close);
        }
        self.ended.clone()
    }

    async fn call(&mut self, op: &'static str, body: Value) -> Outcome {
        if let Some(close) = self.ended() {
            return Outcome::Failed(close.failure());
        }
        let started = Instant::now();
        let outcome = self.conn.call(op, body).await;
        self.record(self.conn.front(), op, &outcome, started);
        outcome
    }

    fn record(&self, front: Front, op: &'static str, outcome: &Outcome, started: Instant) {
        let elapsed = started.elapsed();
        self.stats.record(front, op, outcome, elapsed);
        if self.looping && op != mix::REFRESH_OP {
            self.stats.record_window(front, outcome, elapsed, unix_ms_now());
        }
        if self.smoke {
            if let Outcome::Failed(failure) = outcome {
                eprintln!("loadgen smoke: player {} {} {op}: {}", self.index, front.name(), failure.label());
            }
        }
    }

    async fn create_guest(&mut self, fronts: &Fronts) -> Outcome {
        if self.conn.front() != Front::Ws {
            return self.call("accounts.createGuest", mix::create_guest_body()).await;
        }
        let mut http = Conn::Http(fronts.http_conn());
        let started = Instant::now();
        let outcome = http.call("accounts.createGuest", mix::create_guest_body()).await;
        self.record(Front::Ws, mix::WS_SETUP_GUEST, &outcome, started);
        outcome
    }

    /// Rotates the session when it is due, or now when `force`d. A refresh whose outcome proves the
    /// token was not consumed is tried once more with it; any other failed refresh leaves no token to
    /// present, so the player runs on until its access token expires and its calls say so.
    async fn keep_session(&mut self, force: bool) {
        let presented = match self.session.as_mut() {
            Some(keeper) if force || keeper.due(Instant::now()) => keeper.take_refresh_token(),
            _ => None,
        };
        let Some(presented) = presented else {
            return;
        };
        let mut refreshed = self.call(mix::REFRESH_OP, mix::refresh_body(&presented)).await;
        if refresh_unconsumed(&refreshed) && self.ended().is_none() {
            self.stats.refresh_retried(self.conn.front());
            refreshed = self.call(mix::REFRESH_OP, mix::refresh_body(&presented)).await;
        }
        if self.ended().is_some() {
            return;
        }
        let (Some(next), Some(keeper)) = (refreshed.body().and_then(Session::from_body), self.session.as_mut()) else {
            return;
        };
        keeper.rotate(next, Instant::now());
        if let Err(failure) = self.conn.authenticate(keeper.session()).await {
            if self.smoke {
                eprintln!("loadgen smoke: player {} {} reconnect: {}", self.index, self.conn.front().name(), failure.label());
            }
        }
    }

    /// The guest, its character, the storage object the loop overwrites, and the friends pairing.
    /// `false` when the player has no session and cannot go on.
    async fn setup(&mut self, fronts: &Fronts, partner: Partner, deadline: Instant) -> bool {
        let guest = self.create_guest(fronts).await;
        let Some(session) = guest.body().and_then(Session::from_body) else {
            return false;
        };
        if let Err(failure) = self.conn.authenticate(&session).await {
            if self.smoke {
                eprintln!("loadgen smoke: player {} could not connect its {} front: {}", self.index, self.conn.front().name(), failure.label());
            }
            let _ = self.ended();
            return false;
        }
        self.session = Some(SessionKeeper::new(session, Instant::now()));
        let character = self.call("characters.create", mix::create_character_body(self.index)).await;
        let stored = self.storage_put().await;
        if matches!(character, Outcome::Ok(_)) && stored {
            self.stats.players_setup.fetch_add(1, Ordering::Relaxed);
        }
        self.befriend(partner, deadline).await;
        true
    }

    async fn befriend(&mut self, partner: Partner, deadline: Instant) {
        match partner {
            Partner::Alone => {}
            Partner::Requester { handle, edge } => {
                self.call("accounts.me", mix::no_body()).await;
                let Ok(Ok(target)) = tokio::time::timeout_at(deadline, handle).await else {
                    return;
                };
                let requested = self.call("friends.request", mix::friend_request_body(&target)).await;
                if let Some(edge_id) = string_at(&requested, &["edge_id"]) {
                    let _ = edge.send(edge_id);
                }
            }
            Partner::Accepter { handle, edge } => {
                let me = self.call("accounts.me", mix::no_body()).await;
                let Some(own) = string_at(&me, &["handle"]) else {
                    return;
                };
                if handle.send(own).is_err() {
                    return;
                }
                let Ok(Ok(edge_id)) = tokio::time::timeout_at(deadline, edge).await else {
                    return;
                };
                self.call("friends.accept", mix::friend_accept_body(&edge_id)).await;
            }
        }
    }

    async fn act(&mut self, action: &Action) {
        match action {
            Action::Read { op, body } => {
                let read = self.call(op, body()).await;
                self.storage_version = storage_version_after(op, &read, self.storage_version);
            }
            Action::StoragePut => {
                self.storage_put().await;
            }
            Action::PartyCycle => {
                match self.call("party.create", mix::empty_body()).await {
                    Outcome::Ok(_) => {
                        self.call("party.heartbeat", mix::empty_body()).await;
                    }
                    Outcome::Failed(Failure::Http(409)) => {}
                    Outcome::Failed(Failure::Domain(status)) if status == "Conflict" => {}
                    Outcome::Failed(_) => return,
                }
                self.call("party.leave", mix::empty_body()).await;
            }
            Action::MarkNewestRead => self.mark_newest_read().await,
        }
    }

    /// A smoke player polls an empty inbox until a row arrives or the budget ends, because its
    /// friends notifications land through the async event plane; each poll is a recorded call.
    async fn mark_newest_read(&mut self) {
        loop {
            let page = self.call("notifications.list", mix::newest_notification_body()).await;
            let newest = page.body().and_then(|body| body.get("items")?.get(0)?.get("id")?.as_str()).map(str::to_string);
            if let Some(id) = newest {
                self.call("notifications.markRead", mix::mark_read_body(&id)).await;
                return;
            }
            if !self.smoke || !matches!(page, Outcome::Ok(_)) || Instant::now() + SMOKE_POLL >= self.deadline {
                return;
            }
            tokio::time::sleep(SMOKE_POLL).await;
        }
    }

    async fn storage_put(&mut self) -> bool {
        self.writes += 1;
        let written = self.call("storage.put", mix::storage_put_body(self.storage_version, self.writes)).await;
        self.storage_version = storage_version_after("storage.put", &written, self.storage_version);
        matches!(written, Outcome::Ok(_))
    }
}

/// Whether a failed refresh left its token unspent, so presenting it again cannot revoke the
/// session: the server refused it before reading it, or the call never reached the server.
pub fn refresh_unconsumed(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Failed(Failure::RateLimited | Failure::ConnectFailed))
}

/// The version the player's next `storage.put` expects: the one a successful `storage.get` or
/// `storage.put` returned, so a write that timed out but committed is picked up by the next read.
pub fn storage_version_after(op: &str, outcome: &Outcome, current: i64) -> i64 {
    if op != "storage.get" && op != "storage.put" {
        return current;
    }
    outcome.body().and_then(|body| body.get("version")).and_then(Value::as_i64).unwrap_or(current)
}

fn string_at(outcome: &Outcome, path: &[&str]) -> Option<String> {
    let mut value = outcome.body()?;
    for key in path {
        value = value.get(key)?;
    }
    value.as_str().filter(|text| !text.is_empty()).map(str::to_string)
}

#[cfg(test)]
#[path = "drive_tests.rs"]
mod tests;
