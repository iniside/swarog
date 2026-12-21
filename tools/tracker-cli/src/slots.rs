//! Slots: working copies of the Lore repository under the configured slot root, so parallel orchestrator sessions
//! run their steps in separate folders.
//!
//! A slot is the folder `<slot root>/slot-<n>`. Its lease, `<config root>/slots/slot-<n>.json`, names the
//! session it belongs to and the task open in it; an empty task means the slot is free, and the session stays as the
//! slot's affinity. A step's slot is found only through its lease ([`leased`]).
//!
//! Two OS file locks (`File::lock`: blocking, released when the file closes, so also when the holder crashes):
//! - `slots/.lock` guards every read-modify-write of the leases; it is never held while Lore runs.
//! - `slots/main.lock` serialises every write to the main folder's Lore and git state. Its holder records its pid,
//!   command and time in `slots/main.holder`, because a locked file cannot be read on Windows.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::config::{create_dirs, read_json, write_json, Env, SlotSettings, Store};
use crate::lore::{self, Runner};
use crate::lore_steps::LoreSteps;
use crate::step::EXIT_WRONG_BRANCH;
use crate::step_start::parse_scan;
use crate::step_submit::never;
use crate::{emit, Ctx, Fail};

/// No lease is free and the limit is reached.
pub const EXIT_NO_SLOT: i32 = 115;
const DEFAULT_LIMIT: u32 = 3;
const MAX_LIMIT: u32 = 16;
const WAIT_NOTICE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(50);

/// The resolved slot settings (`TRACKER_SLOT_*` env vars override `config.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotConfig {
    pub root: PathBuf,
    pub store: PathBuf,
    pub remote: String,
    pub limit: u32,
}

impl SlotConfig {
    /// Resolves slot settings from `TRACKER_SLOT_*` env vars, falling back to `config.json` `slots`.
    /// Returns `None` when neither sets `root`.
    pub fn resolve(env: &Env, store: &Store) -> Result<Option<Self>, Fail> {
        let saved = store.settings()?.slots.unwrap_or_default();
        let Some(root) = resolve_str(env, "TRACKER_SLOT_ROOT", saved.root.as_deref()) else {
            return Ok(None);
        };
        let store_dir = resolve_str(env, "TRACKER_SLOT_STORE", saved.store.as_deref()).ok_or_else(|| {
            Fail::usage(
                "slot root is set but slot store is not: set TRACKER_SLOT_STORE or run `tracker slot config --store <dir>`",
            )
        })?;
        let remote = resolve_str(env, "TRACKER_SLOT_REMOTE", saved.remote.as_deref()).ok_or_else(|| {
            Fail::usage(
                "slot root is set but slot remote is not: set TRACKER_SLOT_REMOTE or run `tracker slot config --remote <url>`",
            )
        })?;
        let limit = match non_empty(env.get("TRACKER_SLOT_LIMIT")) {
            Some(text) => parse_limit(text, "TRACKER_SLOT_LIMIT")?,
            None => match saved.limit {
                Some(limit) => validate_limit(limit, "config.json slots.limit")?,
                None => DEFAULT_LIMIT,
            },
        };
        Ok(Some(SlotConfig {
            root: PathBuf::from(root),
            store: PathBuf::from(store_dir),
            remote: remote.to_string(),
            limit,
        }))
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn resolve_str<'a>(env: &'a Env, env_name: &str, saved: Option<&'a str>) -> Option<&'a str> {
    non_empty(env.get(env_name)).or_else(|| non_empty(saved))
}

fn validate_limit(limit: u32, source: &str) -> Result<u32, Fail> {
    if (1..=MAX_LIMIT).contains(&limit) {
        Ok(limit)
    } else {
        Err(Fail::usage(format!("{source}={limit}: expected 1..={MAX_LIMIT}")))
    }
}

fn parse_limit(text: &str, source: &str) -> Result<u32, Fail> {
    let limit: u32 = text
        .parse()
        .map_err(|_| Fail::usage(format!("{source}={text}: expected 1..={MAX_LIMIT}")))?;
    validate_limit(limit, source)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SlotState {
    Cloning,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotLease {
    pub slot: u32,
    pub path: PathBuf,
    pub session: String,
    #[serde(default)]
    pub task: String,
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub since: String,
    pub state: SlotState,
}

impl SlotLease {
    fn is_free(&self) -> bool {
        self.task.is_empty()
    }
}

fn open_lock(path: &Path) -> Result<File, Fail> {
    let io = |err: std::io::Error| Fail::failed(format!("{}: {err}", path.display()));
    if let Some(dir) = path.parent() {
        create_dirs(dir).map_err(io)?;
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(io)
}

/// The lease lock, held until the returned file drops.
fn lease_lock(store: &Store) -> Result<File, Fail> {
    let path = store.slots_dir().join(".lock");
    let file = open_lock(&path)?;
    file.lock()
        .map_err(|err| Fail::failed(format!("{}: {err}", path.display())))?;
    Ok(file)
}

fn leases(store: &Store) -> Result<Vec<SlotLease>, Fail> {
    let mut found = Vec::new();
    for path in store.slot_files()? {
        if let Some(lease) = read_json::<SlotLease>(&path)? {
            found.push(lease);
        }
    }
    found.sort_by_key(|lease| lease.slot);
    Ok(found)
}

/// Every lease, by slot number.
pub fn all(store: &Store) -> Result<Vec<SlotLease>, Fail> {
    let _lock = lease_lock(store)?;
    leases(store)
}

/// The lease whose task is `task` (case-insensitive): the only way a command finds a step's slot.
pub fn leased(store: &Store, task: &str) -> Result<Option<SlotLease>, Fail> {
    Ok(all(store)?
        .into_iter()
        .find(|lease| lease.task.eq_ignore_ascii_case(task)))
}

/// The slot for `task`: its own lease, else this session's free one, else any free one, else a new one below the limit.
pub fn pick(store: &Store, config: &SlotConfig, session: &str, profile: &str, task: &str) -> Result<SlotLease, Fail> {
    let _lock = lease_lock(store)?;
    let all = leases(store)?;
    let chosen = all
        .iter()
        .find(|lease| lease.task.eq_ignore_ascii_case(task))
        .or_else(|| all.iter().find(|lease| lease.is_free() && lease.session == session))
        .or_else(|| all.iter().find(|lease| lease.is_free()))
        .cloned();
    let mut lease = match chosen {
        Some(lease) => lease,
        None => {
            let unused = (1..=config.limit).find(|slot| all.iter().all(|lease| lease.slot != *slot));
            match unused {
                Some(slot) if all.len() < config.limit as usize => SlotLease {
                    slot,
                    path: config.root.join(format!("slot-{slot}")),
                    session: String::new(),
                    task: String::new(),
                    profile: String::new(),
                    since: String::new(),
                    state: SlotState::Cloning,
                },
                _ => return Err(no_free_slot(&all, config.limit)),
            }
        }
    };
    lease.session = session.to_string();
    lease.task = task.to_string();
    lease.profile = profile.to_string();
    lease.since = now_utc();
    write_json(&store.slot_path(lease.slot), &lease)?;
    Ok(lease)
}

fn no_free_slot(all: &[SlotLease], limit: u32) -> Fail {
    let held: Vec<String> = all
        .iter()
        .map(|lease| format!("slot-{} session {} task {}", lease.slot, lease.session, lease.task))
        .collect();
    Fail::Step {
        code: EXIT_NO_SLOT,
        state: "no-free-slot".to_string(),
        next: None,
        message: format!("no free slot (limit {limit}): {}", held.join("; ")),
    }
}

/// Marks slot `slot`'s lease ready: its clone is complete.
pub fn ready(store: &Store, slot: u32) -> Result<SlotLease, Fail> {
    let _lock = lease_lock(store)?;
    let mut lease = leases(store)?
        .into_iter()
        .find(|lease| lease.slot == slot)
        .ok_or_else(|| Fail::failed(format!("no slot-{slot}")))?;
    lease.state = SlotState::Ready;
    write_json(&store.slot_path(slot), &lease)?;
    Ok(lease)
}

/// Clears the task of `task`'s lease and keeps its session; none when no slot holds the task.
pub fn free(store: &Store, task: &str) -> Result<Option<SlotLease>, Fail> {
    let _lock = lease_lock(store)?;
    let Some(mut lease) = leases(store)?
        .into_iter()
        .find(|lease| lease.task.eq_ignore_ascii_case(task))
    else {
        return Ok(None);
    };
    lease.task.clear();
    write_json(&store.slot_path(lease.slot), &lease)?;
    Ok(Some(lease))
}

/// The main-folder lock, held until it drops; dropping it removes `main.holder` before the lock is released.
#[derive(Debug)]
pub struct MainLock {
    _file: File,
    holder: PathBuf,
}

impl Drop for MainLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.holder);
    }
}

/// Takes the main-folder lock for `command`, waiting for as long as another process holds it; says once after 2 s who.
pub fn main_lock(store: &Store, command: &str, err: &mut dyn Write) -> Result<MainLock, Fail> {
    let dir = store.slots_dir();
    let path = dir.join("main.lock");
    let failed = |err: std::io::Error| Fail::failed(format!("{}: {err}", path.display()));
    let file = open_lock(&path)?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(err)) => return Err(failed(err)),
        }
        if started.elapsed() >= WAIT_NOTICE {
            let holder = fs::read_to_string(dir.join("main.holder")).unwrap_or_default();
            let _ = writeln!(err, "waiting for the main folder lock held by {}", holder_text(&holder));
            file.lock().map_err(failed)?;
            break;
        }
        std::thread::sleep(POLL);
    }
    let holder = dir.join("main.holder");
    let saved = json!({"pid": std::process::id(), "command": command, "since": now_utc()});
    fs::write(&holder, saved.to_string()).map_err(failed)?;
    Ok(MainLock { _file: file, holder })
}

/// The main folder `step finish` copies a slot's merge into, and its lock: [`Cwd`] in use, a substitute in tests.
pub(crate) trait MainFolder {
    fn dir(&self) -> Result<PathBuf, Fail>;
    fn lock<'a>(&'a self, store: &Store, command: &str, err: &mut dyn Write) -> Result<Box<dyn Held + 'a>, Fail>;
}

/// A held lock, released when it drops.
pub(crate) trait Held {}

impl<T> Held for T {}

/// The process cwd under [`main_lock`].
pub(crate) struct Cwd;

impl MainFolder for Cwd {
    fn dir(&self) -> Result<PathBuf, Fail> {
        std::env::current_dir().map_err(|err| Fail::failed(format!("the current directory: {err}")))
    }

    fn lock<'a>(&'a self, store: &Store, command: &str, err: &mut dyn Write) -> Result<Box<dyn Held + 'a>, Fail> {
        Ok(Box::new(main_lock(store, command, err)?))
    }
}

/// Refuses a main folder that is not both the Lore working copy and the git toplevel, before `rerun` runs there.
pub(crate) fn require_main_folder(main: &dyn MainFolder, what: &str, rerun: &str) -> Result<(), Fail> {
    let dir = main.dir()?;
    if dir.join(".lore").exists() && dir.join(".git").exists() {
        return Ok(());
    }
    Err(Fail::Step {
        code: EXIT_WRONG_BRANCH,
        state: "not-main-folder".to_string(),
        next: None,
        message: format!(
            "{what}: {} is not the main folder: it must hold `.lore` and be the git toplevel; run `{rerun}` there",
            dir.display()
        ),
    })
}

/// Runs the configured sweep program (`TRACKER_SLOT_SWEEP` else `config.json` `slots.sweep`) with the freed
/// slot's `target` folder; a failure is a warning.
pub(crate) fn sweep(env: &Env, store: &Store, runner: &dyn Runner, slot: &Path, err: &mut dyn Write) {
    let from_env = non_empty(env.get("TRACKER_SLOT_SWEEP")).map(str::to_string);
    let program = match from_env {
        Some(program) => program,
        None => {
            let settings = match store.settings() {
                Ok(settings) => settings,
                Err(fail) => {
                    let _ = writeln!(
                        err,
                        "tracker: warning: cannot read slot sweep config: {}",
                        fail.message()
                    );
                    return;
                }
            };
            let Some(program) = non_empty(settings.slots.as_ref().and_then(|s| s.sweep.as_deref())) else {
                return;
            };
            program.to_string()
        }
    };
    let target = slot.join("target").display().to_string();
    let problem = match runner.run(&program, std::slice::from_ref(&target), &[], &[], None) {
        Ok(0) => return,
        Ok(code) => format!("exited {code}"),
        Err(fail) => fail.message().to_string(),
    };
    let _ = writeln!(err, "tracker: warning: the slot sweep `{program} {target}`: {problem}");
}

fn holder_text(saved: &str) -> String {
    match serde_json::from_str::<Value>(saved) {
        Ok(holder) => format!(
            "{} since {} ({})",
            holder["pid"],
            holder["since"].as_str().unwrap_or("?"),
            holder["command"].as_str().unwrap_or("?")
        ),
        Err(_) => "another process".to_string(),
    }
}

/// `slot list [--format json]`.
pub fn list(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["format"])?;
    args::no_words(rest)?;
    let as_json = match args.value("format")? {
        None | Some("text") => ctx.json,
        Some("json") => true,
        Some(other) => return Err(Fail::usage(format!("`--format {other}`: expected text or json"))),
    };
    let all = all(&ctx.store()?)?;
    let text = if as_json {
        serde_json::to_string(&all).map_err(|err| Fail::failed(err.to_string()))?
    } else if all.is_empty() {
        "no slots".to_string()
    } else {
        let lines: Vec<String> = all
            .iter()
            .map(|lease| {
                let state = if lease.state == SlotState::Ready {
                    "ready"
                } else {
                    "cloning"
                };
                let task = if lease.is_free() { "-" } else { lease.task.as_str() };
                format!(
                    "slot-{}  {}  {state}  {}  {task}  {}",
                    lease.slot,
                    lease.path.display(),
                    lease.session,
                    lease.since
                )
            })
            .collect();
        lines.join("\n")
    };
    writeln!(out, "{text}").map_err(|err| Fail::failed(format!("stdout: {err}")))
}

/// `slot release <n> [--force]`.
pub fn release(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write, runner: &dyn Runner) -> Result<(), Fail> {
    args.only(&["force"])?;
    let slot = slot_number(args::one_word(rest, "a slot number")?)?;
    let force = args.has("force");
    let store = ctx.store()?;
    let steps = match force {
        true => None,
        false => Some(LoreSteps {
            runner,
            program: lore::program(ctx),
            token: Some(lore::token(ctx)?),
            dir: None,
        }),
    };
    let lease = release_slot(&store, slot, steps.as_ref())?;
    let text = match (lease.is_free(), force) {
        (true, _) => format!("slot-{slot} is already free"),
        (false, false) => format!("released slot-{slot} (task {})", lease.task),
        (false, true) => format!(
            "released slot-{slot} (task {}); its branch and edits in {} are left as they are",
            lease.task,
            lease.path.display()
        ),
    };
    let json = json!({"slot": slot, "released": lease.task, "forced": force});
    emit(ctx, out, &text, &json)
}

/// `slot config [--root <dir>] [--store <dir>] [--remote <url>] [--limit <n>] [--sweep <program>] [--clear <field>]...`.
pub fn config_cmd(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["root", "store", "remote", "limit", "sweep", "clear"])?;
    args::no_words(rest)?;
    let root_arg = trimmed_flag(args, "root")?;
    let store_arg = trimmed_flag(args, "store")?;
    let remote_arg = trimmed_flag(args, "remote")?;
    let limit_arg = args
        .value("limit")?
        .map(|text| parse_limit(text.trim(), "--limit"))
        .transpose()?;
    let sweep_arg = trimmed_flag(args, "sweep")?;
    let clear_args = args.values("clear");
    for field in &clear_args {
        if !matches!(*field, "root" | "store" | "remote" | "limit" | "sweep" | "all") {
            return Err(Fail::usage(format!(
                "`--clear {field}`: expected root, store, remote, limit, sweep, or all"
            )));
        }
    }
    let has_set =
        root_arg.is_some() || store_arg.is_some() || remote_arg.is_some() || limit_arg.is_some() || sweep_arg.is_some();
    if clear_args.contains(&"all") && has_set {
        return Err(Fail::usage("cannot use `--clear all` alongside setting a slot field"));
    }
    for (name, is_set) in [
        ("root", root_arg.is_some()),
        ("store", store_arg.is_some()),
        ("remote", remote_arg.is_some()),
        ("limit", limit_arg.is_some()),
        ("sweep", sweep_arg.is_some()),
    ] {
        if is_set && clear_args.contains(&name) {
            return Err(Fail::usage(format!("cannot both set `--{name}` and `--clear {name}`")));
        }
    }

    let store = ctx.store()?;
    let mut settings = store.settings()?;
    if has_set || !clear_args.is_empty() {
        let mut slots = settings.slots.take().unwrap_or_default();
        for field in &clear_args {
            match *field {
                "all" => slots = SlotSettings::default(),
                "root" => slots.root = None,
                "store" => slots.store = None,
                "remote" => slots.remote = None,
                "limit" => slots.limit = None,
                "sweep" => slots.sweep = None,
                _ => unreachable!(),
            }
        }
        if let Some(value) = root_arg {
            slots.root = Some(value);
        }
        if let Some(value) = store_arg {
            slots.store = Some(value);
        }
        if let Some(value) = remote_arg {
            slots.remote = Some(value);
        }
        if let Some(value) = limit_arg {
            slots.limit = Some(value);
        }
        if let Some(value) = sweep_arg {
            slots.sweep = Some(value);
        }
        settings.slots = if slots.is_empty() { None } else { Some(slots) };
        store.save_settings(&settings)?;
    }

    let saved = settings.slots.unwrap_or_default();
    let (root_val, root_src) = effective_str(ctx.env, "TRACKER_SLOT_ROOT", saved.root.as_deref());
    let (store_val, store_src) = effective_str(ctx.env, "TRACKER_SLOT_STORE", saved.store.as_deref());
    let (remote_val, remote_src) = effective_str(ctx.env, "TRACKER_SLOT_REMOTE", saved.remote.as_deref());
    let (limit_val, limit_src) = match non_empty(ctx.env.get("TRACKER_SLOT_LIMIT")) {
        Some(text) => (parse_limit(text, "TRACKER_SLOT_LIMIT")?, "env"),
        None => match saved.limit {
            Some(limit) => (validate_limit(limit, "config.json slots.limit")?, "config"),
            None => (DEFAULT_LIMIT, "default"),
        },
    };
    let (sweep_val, sweep_src) = effective_str(ctx.env, "TRACKER_SLOT_SWEEP", saved.sweep.as_deref());

    let format_opt = |name: &str, value: Option<&str>, source: &str| match value {
        Some(value) => format!("{name:<6}  {value}  ({source})"),
        None => format!("{name:<6}  -"),
    };
    let lines = [
        format_opt("root", root_val.as_deref(), root_src),
        format_opt("store", store_val.as_deref(), store_src),
        format_opt("remote", remote_val.as_deref(), remote_src),
        format!("{:<6}  {}  ({limit_src})", "limit", limit_val),
        format_opt("sweep", sweep_val.as_deref(), sweep_src),
    ];
    let doc = json!({
        "enabled": root_val.is_some(),
        "root": { "value": root_val, "source": root_src },
        "store": { "value": store_val, "source": store_src },
        "remote": { "value": remote_val, "source": remote_src },
        "limit": { "value": limit_val, "source": limit_src },
        "sweep": { "value": sweep_val, "source": sweep_src },
    });
    emit(ctx, out, &lines.join("\n"), &doc)
}

fn trimmed_flag(args: &Args, name: &str) -> Result<Option<String>, Fail> {
    match args.value(name)? {
        None => Ok(None),
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                Err(Fail::usage(format!("`--{name}` must not be empty")))
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
    }
}

fn effective_str(env: &Env, env_name: &str, saved: Option<&str>) -> (Option<String>, &'static str) {
    if let Some(value) = non_empty(env.get(env_name)) {
        (Some(value.to_string()), "env")
    } else if let Some(value) = non_empty(saved) {
        (Some(value.to_string()), "config")
    } else {
        (None, "-")
    }
}

fn slot_number(word: &str) -> Result<u32, Fail> {
    word.strip_prefix("slot-")
        .unwrap_or(word)
        .parse()
        .map_err(|_| Fail::usage(format!("`{word}`: expected a slot number")))
}

/// Clears the slot's task when its working copy (scanned by `steps` in the slot) has no change outside the never
/// paths; without `steps` (`--force`) regardless. The lease as it was before.
pub(crate) fn release_slot(store: &Store, slot: u32, steps: Option<&LoreSteps>) -> Result<SlotLease, Fail> {
    let held = |all: Vec<SlotLease>| {
        all.into_iter()
            .find(|lease| lease.slot == slot)
            .ok_or_else(|| Fail::failed(format!("no slot-{slot}")))
    };
    let before = held(all(store)?)?;
    if before.is_free() {
        return Ok(before);
    }
    if let Some(steps) = steps {
        let in_slot = LoreSteps {
            runner: steps.runner,
            program: steps.program.clone(),
            token: steps.token.clone(),
            dir: Some(before.path.clone()),
        };
        let (code, stdout) = in_slot.capture(&["--json", "status", "--scan"])?;
        if code != 0 {
            return Err(Fail::failed(format!(
                "`lore --json status --scan` in {} exited {code}; `--force` releases the slot anyway",
                before.path.display()
            )));
        }
        let dirty: Vec<String> = parse_scan(&stdout)?
            .changed
            .into_iter()
            .filter(|path| !never(path))
            .collect();
        if !dirty.is_empty() {
            return Err(Fail::failed(format!(
                "slot-{slot} holds changes of {} ({}): finish the step, or release it with `--force`",
                before.task,
                dirty.join(", ")
            )));
        }
    }
    let _lock = lease_lock(store)?;
    let mut lease = held(leases(store)?)?;
    if lease.task != before.task {
        return Err(Fail::failed(format!(
            "slot-{slot} changed while it was checked: its task is now {:?}",
            lease.task
        )));
    }
    lease.task.clear();
    write_json(&store.slot_path(slot), &lease)?;
    Ok(before)
}

/// `main run -- <program> <args...>`: runs the command in the process cwd under the main-folder lock; its exit code.
pub fn main_run(ctx: &Ctx, args: &Args, rest: &[&str], err: &mut dyn Write) -> Result<i32, Fail> {
    args.only(&[])?;
    let [program, words @ ..] = rest else {
        return Err(Fail::usage("usage: tracker main run -- <program> <args...>"));
    };
    if args.separator != Some(2) {
        return Err(Fail::usage("usage: tracker main run -- <program> <args...>"));
    }
    let store = ctx.store()?;
    let _lock = main_lock(&store, &rest.join(" "), err)?;
    let status = Command::new(program)
        .args(words)
        .status()
        .map_err(|err| Fail::failed(format!("cannot run {program}: {err}")))?;
    Ok(status.code().unwrap_or(1))
}

fn now_utc() -> String {
    utc(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs()))
}

/// `secs` since the epoch as `YYYY-MM-DDTHH:MM:SSZ` (days to civil date after Howard Hinnant's algorithm).
fn utc(secs: u64) -> String {
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
#[path = "slots_tests.rs"]
mod slots_tests;
