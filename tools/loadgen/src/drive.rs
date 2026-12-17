//! `loadgen drive`: ramps virtual users at a fixed rate, pins each to one front by ratio, runs its
//! setup once and then the op mix until the deadline, and writes `<out-dir>/gen-<HOSTNAME>-<pid>-<nonce>.json`.
//! `--smoke` instead runs two users per front through one session refresh and every op once, and
//! fails on any non-success or on any op of an enabled front that was never called.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::fronts::{
    Conn, Failure, Front, Fronts, FrontsConfig, Outcome, Session, SessionKeeper, WsClose, DEFAULT_API_KEY,
};
use crate::mix::{self, Action};
use crate::stats::{unix_ms_now, GenReport, Stats};

pub const USAGE: &str = "loadgen drive [--http-base <url>] [--quic-addr <host:port>] [--server-name <name>] [--ca <file>] \
[--api-key <key>] [--users <n>] [--ramp-per-sec <r>] [--duration-secs <d>] [--think-ms <t>] [--fronts <http,quic,ws>] [--out-dir <dir>] \
[--party-hold-secs <h>] [--smoke]";

const SMOKE_BUDGET: Duration = Duration::from_secs(120);
const SMOKE_POLL: Duration = Duration::from_millis(250);

/// A user in a party heartbeats once this long has passed since its last party op. It is tied to
/// the party module's default 60 s lease (the native server env `loadgen run` builds leaves
/// `PARTY_LEASE_SECS` unset, and loadgen cannot read the server's env): with ticks at most 1.5 x [`PARTY_HOLD_MAX_THINK_MS`]
/// apart, a lease is renewed within 20 + 30 s and one call.
pub const PARTY_HEARTBEAT_AFTER: Duration = Duration::from_secs(20);
/// A requester whose partner has not joined invites again this long after its last invite.
pub const PARTY_REINVITE_AFTER: Duration = Duration::from_secs(10);
/// The highest `--think-ms` that `--party-hold-secs` allows, so a tick renews the lease in time.
pub const PARTY_HOLD_MAX_THINK_MS: u64 = 20_000;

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
            return Err(format!(
                "loadgen: --fronts takes three weights http,quic,ws, got {text:?}"
            ));
        };
        let weight = |part: &str| {
            part.parse::<u32>()
                .map_err(|_| format!("loadgen: --fronts weight {part:?} is not a whole number"))
        };
        let ratio = FrontRatio {
            http: weight(http)?,
            quic: weight(quic)?,
            ws: weight(ws)?,
        };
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

    /// The front of each of `users` users: each next user goes to the front furthest below its
    /// share, so every prefix of the ramp keeps the ratio as closely as whole users allow.
    pub fn assign(&self, users: usize) -> Vec<Front> {
        let total = u64::from(self.total());
        let mut counts = [0u64; 3];
        let mut fronts = Vec::with_capacity(users);
        for placed in 1..=users as u64 {
            let (index, front) = Front::ALL
                .into_iter()
                .enumerate()
                .filter(|(_, front)| self.weight(*front) > 0)
                .max_by_key(|(index, front)| {
                    let deficit = i128::from(self.weight(*front)) * i128::from(placed)
                        - i128::from(counts[*index]) * i128::from(total);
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
    pub users: usize,
    pub ramp_per_sec: u64,
    pub duration_secs: u64,
    pub think_ms: u64,
    pub fronts: FrontRatio,
    pub out_dir: PathBuf,
    pub smoke: bool,
    pub host: String,
    /// `--party-hold-secs`: 0 runs the mix's create-heartbeat-leave cycle; above 0 every user
    /// holds a party for this long, pairs as two members (see [`PartyHold`]).
    pub party_hold_secs: u64,
}

/// Parses the arguments after `drive`. `--users`, `--ramp-per-sec`, `--duration-secs` and
/// `--party-hold-secs` fall back to `LOADGEN_USERS`, `LOADGEN_RAMP_PER_SEC`, `LOADGEN_DURATION_SECS`
/// and `LOADGEN_PARTY_HOLD_SECS`, because scaled replicas share one argv; `host` is the generator id: `HOSTNAME` (else `COMPUTERNAME`), the pid and a random nonce.
pub fn parse(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> Result<DriveArgs, String> {
    let mut drive = DriveArgs {
        http_base: "http://127.0.0.1:8080".to_string(),
        quic_addr: "127.0.0.1:9100".to_string(),
        server_name: "localhost".to_string(),
        ca: None,
        api_key: DEFAULT_API_KEY.to_string(),
        users: 100,
        ramp_per_sec: 50,
        duration_secs: 60,
        think_ms: 2000,
        fronts: FrontRatio {
            http: 40,
            quic: 30,
            ws: 30,
        },
        out_dir: PathBuf::from("."),
        smoke: false,
        host: String::new(),
        party_hold_secs: 0,
    };
    let (mut users, mut ramp, mut duration, mut hold) = (None, None, None, None);
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        if flag == "--smoke" {
            drive.smoke = true;
            continue;
        }
        let value = rest
            .next()
            .ok_or_else(|| format!("loadgen: {flag} needs a value\nusage: {USAGE}"))?
            .clone();
        match flag.as_str() {
            "--http-base" => drive.http_base = value,
            "--quic-addr" => drive.quic_addr = value,
            "--server-name" => drive.server_name = value,
            "--ca" => drive.ca = Some(PathBuf::from(value)),
            "--api-key" => drive.api_key = value,
            "--users" => users = Some(value),
            "--ramp-per-sec" => ramp = Some(value),
            "--duration-secs" => duration = Some(value),
            "--party-hold-secs" => hold = Some(value),
            "--think-ms" => drive.think_ms = number("--think-ms", &value)?,
            "--fronts" => drive.fronts = FrontRatio::parse(&value)?,
            "--out-dir" => drive.out_dir = PathBuf::from(value),
            other => return Err(format!("loadgen: unknown flag {other:?}\nusage: {USAGE}")),
        }
    }
    if let Some(value) = users.or_else(|| env("LOADGEN_USERS")) {
        drive.users = number("--users", &value)?;
    }
    if let Some(value) = ramp.or_else(|| env("LOADGEN_RAMP_PER_SEC")) {
        drive.ramp_per_sec = number("--ramp-per-sec", &value)?;
    }
    if let Some(value) = duration.or_else(|| env("LOADGEN_DURATION_SECS")) {
        drive.duration_secs = number("--duration-secs", &value)?;
    }
    if let Some(value) = hold.or_else(|| env("LOADGEN_PARTY_HOLD_SECS")) {
        drive.party_hold_secs = number("--party-hold-secs", &value)?;
    }
    if drive.party_hold_secs > 0 && drive.smoke {
        return Err(
            "loadgen: --party-hold-secs is a load mode and --smoke checks the plain mix; unset it for the smoke"
                .to_string(),
        );
    }
    if drive.party_hold_secs > 0 && drive.think_ms > PARTY_HOLD_MAX_THINK_MS {
        return Err(format!(
            "loadgen: --party-hold-secs needs --think-ms at most {PARTY_HOLD_MAX_THINK_MS}, or a held party's lease can expire between ticks"
        ));
    }
    for (flag, value) in [
        ("--users", drive.users as u64),
        ("--ramp-per-sec", drive.ramp_per_sec),
        ("--duration-secs", drive.duration_secs),
    ] {
        if value == 0 {
            return Err(format!("loadgen: {flag} must be positive"));
        }
    }
    if !drive.smoke && drive.users as u128 > u128::from(drive.ramp_per_sec) * u128::from(drive.duration_secs) {
        return Err(format!(
            "loadgen: {} users at --ramp-per-sec {} start their last user after --duration-secs {} ends; \
raise --ramp-per-sec or --duration-secs, or lower --users",
            drive.users, drive.ramp_per_sec, drive.duration_secs
        ));
    }
    let host = env("HOSTNAME")
        .or_else(|| env("COMPUTERNAME"))
        .filter(|host| !host.is_empty())
        .unwrap_or_else(|| "local".to_string());
    drive.host = generator_id(&host, std::process::id(), random_nonce());
    Ok(drive)
}

/// The generator's identity, which names its `gen-<id>.json`: the machine name, the process id and a per-process random
/// nonce. `loadgen run` clears each generator's env, so every generator of a run has the same machine name (`local`),
/// and the name alone would make them overwrite one another's report.
fn generator_id(host: &str, pid: u32, nonce: u32) -> String {
    format!("{host}-{pid}-{nonce:08x}")
}

/// A per-process random value: `RandomState` keys are seeded from the OS, so two processes started in the same instant differ.
fn random_nonce() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish() as u32
}

fn number<T: std::str::FromStr>(flag: &str, value: &str) -> Result<T, String> {
    value
        .trim()
        .parse()
        .map_err(|_| format!("loadgen: {flag} {value:?} is not a whole number"))
}

/// Runs the generator and writes its report. `Ok(false)` is a smoke run that saw a non-success or
/// left an op of an enabled front uncalled.
pub async fn run(args: DriveArgs) -> Result<bool, String> {
    let used = args.fronts.used();
    let stats = Arc::new(Stats::with_cells(mix::cells_for(&used, args.party_hold_secs > 0)));
    let config = FrontsConfig {
        http_base: args.http_base.clone(),
        quic_addr: args.quic_addr.clone(),
        server_name: args.server_name.clone(),
        ca: args.ca.clone(),
        api_key: args.api_key.clone(),
    };
    let fronts = Arc::new(Fronts::new(&config, &used, Arc::clone(&stats))?);
    let assignment: Vec<Front> = if args.smoke {
        used.iter().flat_map(|front| [*front, *front]).collect()
    } else {
        args.fronts.assign(args.users)
    };
    let start = Instant::now();
    let deadline = start
        + if args.smoke {
            SMOKE_BUDGET
        } else {
            Duration::from_secs(args.duration_secs)
        };
    let mut partners: Vec<Option<Partner>> = partners(assignment.len()).into_iter().map(Some).collect();
    let mut users = JoinSet::new();
    for (index, front) in assignment.iter().enumerate() {
        if !args.smoke {
            let offset = Duration::from_nanos((index as u64).saturating_mul(1_000_000_000) / args.ramp_per_sec);
            tokio::time::sleep_until(start + offset).await;
        }
        if Instant::now() >= deadline {
            break;
        }
        let user = UserRun {
            index,
            front: *front,
            partner: partners[index].take().expect("loadgen: each partner is taken once"),
            deadline,
            smoke: args.smoke,
            think: Duration::from_millis(args.think_ms),
            party_hold: Duration::from_secs(args.party_hold_secs),
        };
        stats.users_started.fetch_add(1, Ordering::Relaxed);
        users.spawn(user.run(Arc::clone(&fronts)));
    }
    drop(partners);
    while let Some(joined) = users.join_next().await {
        joined.map_err(|err| format!("loadgen: a user task failed: {err}"))?;
    }
    let report = stats.report(&args.host, assignment.len() as u64);
    write_report(&args.out_dir, &report)?;
    Ok(!args.smoke || smoke_passed(&stats))
}

/// A smoke run passes when no call or connect failed, no user was stopped by a final WS close,
/// and every (front, op) it could call was called.
pub fn smoke_passed(stats: &Stats) -> bool {
    let uncalled = stats.uncalled();
    for (front, op) in &uncalled {
        eprintln!("loadgen smoke: {} {op} was never called", front.name());
    }
    stats.failures() == 0 && stats.users_stopped() == 0 && uncalled.is_empty()
}

fn write_report(out_dir: &std::path::Path, report: &GenReport) -> Result<(), String> {
    std::fs::create_dir_all(out_dir).map_err(|err| format!("loadgen: create {}: {err}", out_dir.display()))?;
    let path = out_dir.join(format!("gen-{}.json", report.host));
    let json = serde_json::to_vec_pretty(report).map_err(|err| format!("loadgen: encode report: {err}"))?;
    std::fs::write(&path, json).map_err(|err| format!("loadgen: write {}: {err}", path.display()))
}

/// The friends pairing: users 2k and 2k+1 are a pair. The odd user sends its handle to the even
/// one, which requests the friendship and sends the edge id back for the odd one to accept. Both
/// share the pair's [`PairState`] for `--party-hold-secs`.
pub enum Partner {
    Alone,
    Requester {
        handle: oneshot::Receiver<String>,
        edge: oneshot::Sender<String>,
        pair: Arc<Mutex<PairState>>,
    },
    Accepter {
        handle: oneshot::Sender<String>,
        edge: oneshot::Receiver<String>,
        pair: Arc<Mutex<PairState>>,
    },
}

pub fn partners(users: usize) -> Vec<Partner> {
    let mut partners = Vec::with_capacity(users);
    for _ in 0..users / 2 {
        let (handle_tx, handle_rx) = oneshot::channel();
        let (edge_tx, edge_rx) = oneshot::channel();
        let pair = Arc::new(Mutex::new(PairState::default()));
        partners.push(Partner::Requester {
            handle: handle_rx,
            edge: edge_tx,
            pair: Arc::clone(&pair),
        });
        partners.push(Partner::Accepter {
            handle: handle_tx,
            edge: edge_rx,
            pair,
        });
    }
    if users % 2 == 1 {
        partners.push(Partner::Alone);
    }
    partners
}

struct UserRun {
    index: usize,
    front: Front,
    partner: Partner,
    deadline: Instant,
    smoke: bool,
    think: Duration,
    party_hold: Duration,
}

struct User {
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
    // The handle the friends pairing exchanged: the requester's target, the accepter's own. None
    // when the pairing never exchanged one.
    pair_handle: Option<String>,
    // The held party of a `--party-hold-secs` run; None runs the mix's party cycle.
    party: Option<PartyHold>,
}

impl UserRun {
    async fn run(self, fronts: Arc<Fronts>) {
        let Ok(conn) = fronts.open(self.front).await else {
            if self.smoke {
                eprintln!(
                    "loadgen smoke: user {} could not open its {} front",
                    self.index,
                    self.front.name()
                );
            }
            return;
        };
        let mut user = User {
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
            pair_handle: None,
            party: None,
        };
        let (pair, accepter) = match &self.partner {
            Partner::Alone => (Arc::default(), false),
            Partner::Requester { pair, .. } => (Arc::clone(pair), false),
            Partner::Accepter { pair, .. } => (Arc::clone(pair), true),
        };
        let link = matches!(self.partner, Partner::Requester { .. }).then(|| RequesterLink::new(Arc::clone(&pair)));
        if !user.setup(&fronts, self.partner, self.deadline).await {
            return;
        }
        user.looping = true;
        let role = (!self.smoke && !self.party_hold.is_zero()).then(|| hold_role(user.pair_handle.take(), accepter));
        let _link = settle_link(link, role.as_ref());
        if let Some(role) = role {
            user.party = Some(PartyHold::new(role, pair, self.party_hold));
        }
        if self.smoke {
            user.keep_session(true).await;
            for entry in mix::MIX {
                if user.ended().is_some() {
                    return;
                }
                user.act(&entry.action).await;
            }
            let _ = user.ended();
            return;
        }
        while user.ended().is_none() && Instant::now() < self.deadline {
            user.keep_session(false).await;
            user.party_tick().await;
            let action = mix::pick(user.next_random());
            user.act(action).await;
            let think = jittered(self.think, user.next_random());
            tokio::time::sleep_until((Instant::now() + think).min(self.deadline)).await;
        }
    }
}

/// A think time spread uniformly over [t/2, 3t/2), so users ramped together drift apart.
pub fn jittered(think: Duration, roll: u64) -> Duration {
    let millis = think.as_millis() as u64;
    if millis == 0 {
        return Duration::ZERO;
    }
    Duration::from_millis(millis / 2 + roll % millis)
}

impl User {
    fn next_random(&mut self) -> u64 {
        self.rng = self.rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// The close that ended the user's WS socket for good. The first time it is seen it is
    /// counted as a stopped user; after that every call fails at once and is not recorded.
    fn ended(&mut self) -> Option<WsClose> {
        if self.ended.is_none() {
            let close = self.conn.final_close()?;
            self.stats.user_stopped(self.conn.front(), &close.code);
            if self.smoke {
                eprintln!(
                    "loadgen smoke: user {} {} stopped: {}",
                    self.index,
                    self.conn.front().name(),
                    close.failure().label()
                );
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
                eprintln!(
                    "loadgen smoke: user {} {} {op}: {}",
                    self.index,
                    front.name(),
                    failure.label()
                );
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
    /// present, so the user runs on until its access token expires and its calls say so.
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
                eprintln!(
                    "loadgen smoke: user {} {} reconnect: {}",
                    self.index,
                    self.conn.front().name(),
                    failure.label()
                );
            }
        }
    }

    /// The guest, its character, the storage object the loop overwrites, and the friends pairing.
    /// `false` when the user has no session and cannot go on.
    async fn setup(&mut self, fronts: &Fronts, partner: Partner, deadline: Instant) -> bool {
        let guest = self.create_guest(fronts).await;
        let Some(session) = guest.body().and_then(Session::from_body) else {
            return false;
        };
        if let Err(failure) = self.conn.authenticate(&session).await {
            if self.smoke {
                eprintln!(
                    "loadgen smoke: user {} could not connect its {} front: {}",
                    self.index,
                    self.conn.front().name(),
                    failure.label()
                );
            }
            let _ = self.ended();
            return false;
        }
        self.session = Some(SessionKeeper::new(session, Instant::now()));
        let character = self
            .call("characters.create", mix::create_character_body(self.index))
            .await;
        let stored = self.storage_put().await;
        if matches!(character, Outcome::Ok(_)) && stored {
            self.stats.users_setup.fetch_add(1, Ordering::Relaxed);
        }
        self.pair_handle = self.befriend(partner, deadline).await;
        true
    }

    /// Returns the handle the pairing exchanged: the requester's target, the accepter's own.
    async fn befriend(&mut self, partner: Partner, deadline: Instant) -> Option<String> {
        match partner {
            Partner::Alone => None,
            Partner::Requester { handle, edge, .. } => {
                self.call("accounts.me", mix::no_body()).await;
                let Ok(Ok(target)) = tokio::time::timeout_at(deadline, handle).await else {
                    return None;
                };
                let requested = self.call("friends.request", mix::friend_request_body(&target)).await;
                if let Some(edge_id) = string_at(&requested, &["edge_id"]) {
                    let _ = edge.send(edge_id);
                }
                Some(target)
            }
            Partner::Accepter { handle, edge, .. } => {
                let me = self.call("accounts.me", mix::no_body()).await;
                let own = string_at(&me, &["handle"])?;
                if handle.send(own.clone()).is_err() {
                    return None;
                }
                if let Ok(Ok(edge_id)) = tokio::time::timeout_at(deadline, edge).await {
                    self.call("friends.accept", mix::friend_accept_body(&edge_id)).await;
                }
                Some(own)
            }
        }
    }

    /// One party call of a `--party-hold-secs` run, when [`PartyHold::next`] names one.
    async fn party_tick(&mut self) {
        let Some((op, body)) = self
            .party
            .as_ref()
            .and_then(|party| party.next(Instant::now()).map(|op| (op, party.body(op))))
        else {
            return;
        };
        let outcome = self.call(op.name(), body).await;
        if let Some(party) = self.party.as_mut() {
            party.apply(op, &outcome, Instant::now());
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
            Action::PartyCycle if self.party.is_some() => {
                let outcome = self.call(PartyOp::Get.name(), mix::empty_body()).await;
                if let Some(party) = self.party.as_mut() {
                    party.apply(PartyOp::Get, &outcome, Instant::now());
                }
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

    /// A smoke user polls an empty inbox until a row arrives or the budget ends, because its
    /// friends notifications land through the async event plane; each poll is a recorded call.
    async fn mark_newest_read(&mut self) {
        loop {
            let page = self.call("notifications.list", mix::newest_notification_body()).await;
            let newest = page
                .body()
                .and_then(|body| body.get("items")?.get(0)?.get("id")?.as_str())
                .map(str::to_string);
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
        let written = self
            .call("storage.put", mix::storage_put_body(self.storage_version, self.writes))
            .await;
        self.storage_version = storage_version_after("storage.put", &written, self.storage_version);
        matches!(written, Outcome::Ok(_))
    }
}

/// The held-party role of a user whose pairing exchanged `pair_handle`: a pairing that never
/// exchanged a handle leaves its user Alone.
pub fn hold_role(pair_handle: Option<String>, accepter: bool) -> HoldRole {
    match pair_handle {
        Some(_) if accepter => HoldRole::Accepter,
        Some(target) => HoldRole::Requester { target },
        None => HoldRole::Alone,
    }
}

/// A party call of a `--party-hold-secs` run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartyOp {
    Create,
    Invite,
    Invites,
    Accept,
    Heartbeat,
    Leave,
    Get,
}

impl PartyOp {
    pub fn name(self) -> &'static str {
        match self {
            PartyOp::Create => "party.create",
            PartyOp::Invite => "party.invite",
            PartyOp::Invites => "party.invites",
            PartyOp::Accept => "party.accept",
            PartyOp::Heartbeat => "party.heartbeat",
            PartyOp::Leave => "party.leave",
            PartyOp::Get => "party.get",
        }
    }
}

/// What the two users of a pair share in-process. It stands in for the `party.invite` and
/// `party.state` pushes a real client acts on: only WS users receive pushes, and pairs mix fronts.
/// The requester resets it on each create and leave, keeping `link`; the accepter sets `joined`.
#[derive(Debug, Default)]
pub struct PairState {
    /// Whether the requester runs its held-party role, so its accepter waits for an invite.
    pub link: PairLink,
    /// When the requester's last successful invite of this party went out.
    pub invited_at: Option<Instant>,
    /// The accepter joined this party.
    pub joined: bool,
    /// The party's create + hold; both members leave at it.
    pub deadline: Option<Instant>,
}

/// Whether a pair's requester runs as [`HoldRole::Requester`]. An accepter idles while it is
/// Pending, joins on the pair's invite once it is Confirmed, and holds a one-member party once it
/// is Failed, because no invite will come.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PairLink {
    #[default]
    Pending,
    Confirmed,
    Failed,
}

/// The requester's side of [`PairState::link`]. Dropped unconfirmed it marks the link Failed:
/// at the role decision when the run will not hold a party as [`HoldRole::Requester`] (no partner
/// handle, smoke, no hold), or on any earlier exit (a failed setup, a panic).
pub struct RequesterLink {
    pair: Arc<Mutex<PairState>>,
    confirmed: bool,
}

impl RequesterLink {
    pub fn new(pair: Arc<Mutex<PairState>>) -> RequesterLink {
        RequesterLink { pair, confirmed: false }
    }

    /// The requester runs as [`HoldRole::Requester`]: its accepter waits for the invite.
    pub fn confirm(&mut self) {
        self.confirmed = true;
        self.pair
            .lock()
            .expect("loadgen: a pair state lock is never poisoned")
            .link = PairLink::Confirmed;
    }
}

impl Drop for RequesterLink {
    fn drop(&mut self) {
        if !self.confirmed {
            self.pair.lock().unwrap_or_else(PoisonError::into_inner).link = PairLink::Failed;
        }
    }
}

/// Settles a requester's link at the role decision: confirmed and kept when the run holds a party
/// as [`HoldRole::Requester`], else dropped, so its accepter sees Failed now, not at the run's end.
/// `role` is None when the run holds no party.
pub fn settle_link(link: Option<RequesterLink>, role: Option<&HoldRole>) -> Option<RequesterLink> {
    match (link, role) {
        (Some(mut link), Some(HoldRole::Requester { .. })) => {
            link.confirm();
            Some(link)
        }
        _ => None,
    }
}

/// A user's part in a held party: the requester creates and invites its partner's handle, the
/// accepter joins on the pair's invite or, when its requester never runs its part, holds a
/// one-member party, and a user without a pairing holds a one-member party.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HoldRole {
    Requester { target: String },
    Accepter,
    Alone,
}

/// One user's held-party state. [`PartyHold::next`] and [`PartyHold::apply`] take `now` and do no
/// I/O; the loop makes at most one party call per iteration with them.
#[derive(Debug)]
pub struct PartyHold {
    role: HoldRole,
    pair: Arc<Mutex<PairState>>,
    hold: Duration,
    in_party: bool,
    deadline: Option<Instant>,
    last_op: Option<Instant>,
    last_invite: Option<Instant>,
    invite_id: Option<String>,
    resync: bool,
}

impl PartyHold {
    pub fn new(role: HoldRole, pair: Arc<Mutex<PairState>>, hold: Duration) -> PartyHold {
        PartyHold {
            role,
            pair,
            hold,
            in_party: false,
            deadline: None,
            last_op: None,
            last_invite: None,
            invite_id: None,
            resync: false,
        }
    }

    /// The party call due at `now`, if any. Leaving at the deadline comes first, then a resync after
    /// a Conflict or NotFound, then the role's next step, then a heartbeat.
    pub fn next(&self, now: Instant) -> Option<PartyOp> {
        if self.in_party && self.deadline.is_none_or(|deadline| now >= deadline) {
            return Some(PartyOp::Leave);
        }
        if self.resync {
            return Some(PartyOp::Get);
        }
        let pair = self.pair.lock().expect("loadgen: a pair state lock is never poisoned");
        if !self.in_party {
            return match self.role {
                HoldRole::Requester { .. } | HoldRole::Alone => Some(PartyOp::Create),
                HoldRole::Accepter => match pair.link {
                    PairLink::Pending => None,
                    PairLink::Failed => Some(PartyOp::Create),
                    PairLink::Confirmed if self.invite_id.is_some() => Some(PartyOp::Accept),
                    PairLink::Confirmed if pair.invited_at.is_some() && !pair.joined => Some(PartyOp::Invites),
                    PairLink::Confirmed => None,
                },
            };
        }
        if matches!(self.role, HoldRole::Requester { .. })
            && !pair.joined
            && self.last_invite.is_none_or(|at| now >= at + PARTY_REINVITE_AFTER)
        {
            return Some(PartyOp::Invite);
        }
        if self.last_op.is_none_or(|at| now >= at + PARTY_HEARTBEAT_AFTER) {
            return Some(PartyOp::Heartbeat);
        }
        None
    }

    pub fn body(&self, op: PartyOp) -> Value {
        match (op, &self.role, &self.invite_id) {
            (PartyOp::Invite, HoldRole::Requester { target }, _) => mix::party_invite_body(target),
            (PartyOp::Accept, _, Some(invite_id)) => mix::party_accept_body(invite_id),
            _ => mix::empty_body(),
        }
    }

    /// Takes `op`'s outcome into the user's and the pair's state.
    pub fn apply(&mut self, op: PartyOp, outcome: &Outcome, now: Instant) {
        if op == PartyOp::Invite {
            self.last_invite = Some(now);
        }
        if op == PartyOp::Accept {
            self.invite_id = None;
        }
        if party_resyncs(outcome) {
            if op == PartyOp::Get {
                self.leave_state();
                self.resync = false;
            } else {
                self.resync = true;
            }
            return;
        }
        let Outcome::Ok(body) = outcome else {
            return;
        };
        let requester = matches!(self.role, HoldRole::Requester { .. });
        let mut pair = self.pair.lock().expect("loadgen: a pair state lock is never poisoned");
        match op {
            PartyOp::Create => {
                self.in_party = true;
                self.deadline = Some(now + self.hold);
                self.last_op = Some(now);
                self.last_invite = None;
                if requester {
                    *pair = PairState {
                        link: pair.link,
                        invited_at: None,
                        joined: false,
                        deadline: self.deadline,
                    };
                }
            }
            PartyOp::Invite => {
                self.last_op = Some(now);
                pair.invited_at = Some(now);
            }
            PartyOp::Invites => {
                self.invite_id = body
                    .get("invites")
                    .and_then(|list| list.get(0)?.get("invite_id")?.as_str())
                    .map(str::to_string);
            }
            PartyOp::Accept => {
                self.in_party = true;
                self.deadline = Some(pair.deadline.unwrap_or(now + self.hold));
                self.last_op = Some(now);
                pair.joined = true;
            }
            PartyOp::Heartbeat => self.last_op = Some(now),
            PartyOp::Leave => {
                drop(pair);
                self.leave_state();
            }
            PartyOp::Get => {
                self.resync = false;
                let members = body.get("members").and_then(Value::as_array).map_or(0, Vec::len);
                if body
                    .get("party_id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.is_empty())
                {
                    self.in_party = true;
                    self.last_op = Some(now);
                    self.deadline = self.deadline.or(pair.deadline).or(Some(now));
                    if requester {
                        pair.joined = members >= 2;
                    }
                } else {
                    drop(pair);
                    self.leave_state();
                }
            }
        }
    }

    /// Out of the party; a requester's leave also ends the pair's party.
    fn leave_state(&mut self) {
        self.in_party = false;
        self.deadline = None;
        self.last_op = None;
        if let HoldRole::Requester { .. } = self.role {
            self.last_invite = None;
            let mut pair = self.pair.lock().expect("loadgen: a pair state lock is never poisoned");
            *pair = PairState {
                link: pair.link,
                ..PairState::default()
            };
        }
    }
}

/// A party Conflict or NotFound, in the HTTP and the domain encoding: the user's idea of its party
/// is stale, so it reads the party again.
pub fn party_resyncs(outcome: &Outcome) -> bool {
    match outcome {
        Outcome::Failed(Failure::Http(404 | 409)) => true,
        Outcome::Failed(Failure::Domain(status)) => status == "Conflict" || status == "NotFound",
        _ => false,
    }
}

/// Whether a failed refresh left its token unspent, so presenting it again cannot revoke the
/// session: the server refused it before reading it, or the call never reached the server.
pub fn refresh_unconsumed(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Failed(Failure::RateLimited | Failure::ConnectFailed))
}

/// The version the user's next `storage.put` expects: the one a successful `storage.get` or
/// `storage.put` returned, so a write that timed out but committed is picked up by the next read.
pub fn storage_version_after(op: &str, outcome: &Outcome, current: i64) -> i64 {
    if op != "storage.get" && op != "storage.put" {
        return current;
    }
    outcome
        .body()
        .and_then(|body| body.get("version"))
        .and_then(Value::as_i64)
        .unwrap_or(current)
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
