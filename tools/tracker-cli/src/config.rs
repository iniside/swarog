//! The config root, profiles and the `profile add|list|use` commands.
//!
//! Layout under the root: `config.json` (the default profile), `profiles/<name>.json`,
//! `tokens/<name>.json`, `locks/<name>.refresh.lock`, `claims/<name>/<session>.json`
//! (each with its `.lock`) and `slots/` (the slot leases and locks, see [`crate::slots`]).

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::args::{self, Args};
use crate::{emit, Ctx, Fail};

/// The `profile add` default, the dev seed's fixed client id; a deployed host's client has a
/// generated id, which the installer prints for `--client-id`.
pub const DEFAULT_CLIENT_ID: &str = "tracker-cli";

/// The process environment, captured once so tests pass their own.
#[derive(Debug, Clone, Default)]
pub struct Env {
    vars: BTreeMap<String, String>,
}

impl Env {
    pub fn from_process() -> Self {
        let vars =
            std::env::vars_os().filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)));
        Env { vars: vars.collect() }
    }

    #[cfg(test)]
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        Env {
            vars: pairs
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
        }
    }

    /// The variable's value; an empty value counts as unset.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars
            .get(name)
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    }
}

/// `--config-dir`, else `TRACKER_CONFIG_DIR`, else `swarog-tracker` under `%APPDATA%`
/// (Windows), `$XDG_CONFIG_HOME` or `$HOME/.config`.
pub fn root_with(env: &Env, override_dir: Option<&str>) -> Result<PathBuf, Fail> {
    if let Some(dir) = override_dir {
        let trimmed = dir.trim();
        if trimmed.is_empty() {
            return Err(Fail::usage("`--config-dir` must not be empty"));
        }
        return Ok(PathBuf::from(trimmed));
    }
    if let Some(dir) = env.get("TRACKER_CONFIG_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let appdata = if cfg!(windows) {
        env.get("APPDATA").map(PathBuf::from)
    } else {
        None
    };
    appdata
        .or_else(|| env.get("XDG_CONFIG_HOME").map(PathBuf::from))
        .or_else(|| env.get("HOME").map(|home| Path::new(home).join(".config")))
        .map(|base| base.join("swarog-tracker"))
        .ok_or_else(|| Fail::failed("no config directory: pass --config-dir or set TRACKER_CONFIG_DIR"))
}

#[cfg(test)]
pub fn root(env: &Env) -> Result<PathBuf, Fail> {
    root_with(env, None)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// The gateway origin, no trailing slash; ops and `/accounts/oidc` are served under it.
    pub gateway: String,
    pub api_key: String,
    pub client_id: String,
    /// The default project key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Project key → project uuid.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_behalf_of: Option<String>,
    /// The client the agent's Lore session is minted for (`agent session --lore-client`); empty
    /// when the profile holds none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lore_client_id: String,
    /// The key was copied from the calling profile by `agent session`, not issued to this one;
    /// `profile set-key` clears it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub api_key_inherited: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sweep: Option<String>,
}

impl SlotSettings {
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
            && self.store.is_none()
            && self.remote.is_none()
            && self.limit.is_none()
            && self.sweep.is_none()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<SlotSettings>,
}

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn open_with(env: &Env, override_dir: Option<&str>) -> Result<Self, Fail> {
        Ok(Store {
            root: root_with(env, override_dir)?,
        })
    }

    #[cfg(test)]
    pub fn open(env: &Env) -> Result<Self, Fail> {
        Self::open_with(env, None)
    }

    pub fn profile_path(&self, name: &str) -> PathBuf {
        self.root.join("profiles").join(format!("{name}.json"))
    }

    pub fn tokens_path(&self, name: &str) -> PathBuf {
        self.root.join("tokens").join(format!("{name}.json"))
    }

    pub fn lore_tokens_path(&self, name: &str) -> PathBuf {
        self.root.join("tokens").join(format!("{name}.lore.json"))
    }

    pub fn lock_path(&self, name: &str) -> PathBuf {
        self.root.join("locks").join(format!("{name}.refresh.lock"))
    }

    pub fn claim_path(&self, name: &str, session: &str) -> PathBuf {
        self.root.join("claims").join(name).join(format!("{session}.json"))
    }

    /// The reviewer session's saved source heads (`review start`).
    pub fn review_path(&self, name: &str, session: &str) -> PathBuf {
        self.root.join("reviews").join(name).join(format!("{session}.json"))
    }

    /// Session `session`'s step baseline file for `task`: `steps/<profile>/<session>/<TASK>.json`, the key upper-cased
    /// so `swg-7` and `SWG-7` are one file. The session stem holds no `/` or `.`, so the directory name is the session.
    pub fn step_path(&self, name: &str, session: &str, task: &str) -> PathBuf {
        self.root
            .join("steps")
            .join(name)
            .join(session)
            .join(format!("{}.json", task.to_ascii_uppercase()))
    }

    /// The one-file-per-session layout of older binaries, `steps/<profile>/<session>.json`: read only, never written.
    pub fn legacy_step_path(&self, name: &str, session: &str) -> PathBuf {
        self.root.join("steps").join(name).join(format!("{session}.json"))
    }

    /// The profile's legacy step files (`legacy_step_path`, files only), sorted by name.
    pub fn step_files(&self, name: &str) -> Result<Vec<PathBuf>, Fail> {
        Ok(json_files(&self.root.join("steps").join(name))?
            .into_iter()
            .filter(|path| path.is_file())
            .collect())
    }

    /// The sessions of the profile holding step files: each session directory and each legacy file's stem, sorted and
    /// without repeats.
    pub fn step_sessions(&self, name: &str) -> Result<Vec<String>, Fail> {
        let dir = self.root.join("steps").join(name);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(Fail::failed(format!("{}: {err}", dir.display()))),
        };
        let mut dirs = Vec::new();
        for entry in entries {
            let path = entry
                .map_err(|err| Fail::failed(format!("{}: {err}", dir.display())))?
                .path();
            if path.is_dir() {
                dirs.push(path);
            }
        }
        let legacy = self.step_files(name)?;
        let mut sessions: Vec<String> = dirs
            .iter()
            .filter_map(|path| path.file_name())
            .chain(legacy.iter().filter_map(|path| path.file_stem()))
            .filter_map(|session| session.to_str())
            .map(str::to_string)
            .collect();
        sessions.sort();
        sessions.dedup();
        Ok(sessions)
    }

    /// The slot leases and the slot locks.
    pub fn slots_dir(&self) -> PathBuf {
        self.root.join("slots")
    }

    pub fn slot_path(&self, slot: u32) -> PathBuf {
        self.slots_dir().join(format!("slot-{slot}.json"))
    }

    /// The slot lease files, sorted by name.
    pub fn slot_files(&self) -> Result<Vec<PathBuf>, Fail> {
        let leases = json_files(&self.slots_dir())?.into_iter().filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("slot-"))
        });
        Ok(leases.collect())
    }

    /// The profile's claim files.
    pub fn claim_files(&self, name: &str) -> Result<Vec<PathBuf>, Fail> {
        json_files(&self.root.join("claims").join(name))
    }

    pub fn settings(&self) -> Result<Settings, Fail> {
        Ok(read_json(&self.root.join("config.json"))?.unwrap_or_default())
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<(), Fail> {
        write_json(&self.root.join("config.json"), settings)
    }

    pub fn profile(&self, name: &str) -> Result<Option<Profile>, Fail> {
        read_json(&self.profile_path(name))
    }

    pub fn save_profile(&self, name: &str, profile: &Profile) -> Result<(), Fail> {
        write_json(&self.profile_path(name), profile)
    }

    pub fn profile_names(&self) -> Result<Vec<String>, Fail> {
        let paths = json_files(&self.root.join("profiles"))?;
        Ok(paths
            .iter()
            .filter_map(|path| path.file_stem().and_then(|stem| stem.to_str()).map(str::to_string))
            .collect())
    }
}

/// The `.json` files of `dir`, sorted; none when it does not exist.
fn json_files(dir: &Path) -> Result<Vec<PathBuf>, Fail> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(Fail::failed(format!("{}: {err}", dir.display()))),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|err| Fail::failed(format!("{}: {err}", dir.display())))?
            .path();
        if path.extension().is_some_and(|ext| ext == "json") {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

/// The parsed file, or `None` when it does not exist.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, Fail> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|err| Fail::failed(format!("{}: {err}", path.display()))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Fail::failed(format!("{}: {err}", path.display()))),
    }
}

/// Writes through a temporary file, synced and renamed, so a parallel reader never sees half a
/// file and a crash never leaves an empty one. On Unix the file is private (0600).
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), Fail> {
    let io = |err: std::io::Error| Fail::failed(format!("{}: {err}", path.display()));
    if let Some(dir) = path.parent() {
        create_dirs(dir).map_err(io)?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(|err| Fail::failed(format!("{}: {err}", path.display())))?;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&tmp).map_err(io)?;
    file.write_all(&bytes).and_then(|()| file.sync_all()).map_err(io)?;
    drop(file);
    fs::rename(&tmp, path).map_err(io)
}

/// Creates `dir` and its missing parents; on Unix each created directory is private (0700).
pub fn create_dirs(dir: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Profile names become file names: letters, digits, `.`, `_` and `-`, not starting with `.`.
pub fn valid_name(name: &str) -> Result<(), Fail> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    if name.is_empty() || name.starts_with('.') || !name.chars().all(allowed) {
        return Err(Fail::usage(format!(
            "bad profile name `{name}`: use letters, digits, '.', '_' and '-'"
        )));
    }
    // `tokens/<x>.lore.json` is profile `x`'s Lore slot.
    if name.ends_with(".lore") {
        return Err(Fail::usage(format!(
            "bad profile name `{name}`: a name may not end in `.lore`"
        )));
    }
    Ok(())
}

/// The profile named by `--profile`, else `TRACKER_PROFILE`, else the default. A named profile
/// that does not exist refuses; it never falls back to another account.
pub fn select(ctx: &Ctx, store: &Store) -> Result<(String, Profile), Fail> {
    let name = match ctx.profile.as_deref().or_else(|| ctx.env.get("TRACKER_PROFILE")) {
        Some(name) => name.to_string(),
        None => store.settings()?.default_profile.ok_or_else(|| {
            Fail::failed(
                "no profile chosen: pass --profile <name>, set TRACKER_PROFILE or run `tracker profile use <name>`",
            )
        })?,
    };
    valid_name(&name)?;
    match store.profile(&name)? {
        Some(profile) => Ok((name, profile)),
        None => Err(Fail::failed(format!(
            "no profile `{name}`: run `tracker profile add {name} --gateway <origin> --api-key-file <path>`"
        ))),
    }
}

fn origin(value: &str) -> Result<String, Fail> {
    let origin = value.trim().trim_end_matches('/');
    let host = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"));
    match host {
        Some(host) if !host.is_empty() => Ok(origin.to_string()),
        _ => Err(Fail::usage(format!(
            "`--gateway {value}`: expected an http:// or https:// origin"
        ))),
    }
}

pub fn profile_add(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["gateway", "api-key-file", "client-id", "project"])?;
    let name = args::one_word(rest, "a profile name")?;
    valid_name(name)?;
    let gateway = origin(args.require("gateway")?)?;
    let key_file = args.require("api-key-file")?;
    let client_id = args.value("client-id")?.unwrap_or(DEFAULT_CLIENT_ID).to_string();
    let project = args.value("project")?.map(str::to_string);
    let api_key = fs::read_to_string(key_file)
        .map_err(|err| Fail::failed(format!("{key_file}: {err}")))?
        .trim()
        .to_string();
    if api_key.is_empty() {
        return Err(Fail::failed(format!("{key_file}: empty api key file")));
    }
    let store = ctx.store()?;
    if store.profile(name)?.is_some() {
        return Err(Fail::failed(format!("profile `{name}` exists")));
    }
    let profile = Profile {
        gateway,
        api_key,
        client_id,
        project,
        projects: BTreeMap::new(),
        on_behalf_of: None,
        lore_client_id: String::new(),
        api_key_inherited: false,
    };
    store.save_profile(name, &profile)?;
    let mut settings = store.settings()?;
    let default = settings.default_profile.is_none();
    if default {
        settings.default_profile = Some(name.to_string());
        store.save_settings(&settings)?;
    }
    let text = if default {
        format!("profile `{name}` added (default)")
    } else {
        format!("profile `{name}` added")
    };
    emit(ctx, out, &text, &json!({ "profile": name, "default": default }))
}

pub fn profile_list(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    args::no_words(rest)?;
    let store = ctx.store()?;
    let default = store.settings()?.default_profile;
    let mut rows = Vec::new();
    let mut lines = Vec::new();
    for name in store.profile_names()? {
        let Some(profile) = store.profile(&name)? else { continue };
        let logged_in = store.tokens_path(&name).exists();
        let is_default = default.as_deref() == Some(name.as_str());
        lines.push(format!(
            "{} {name}  {}  {}{}",
            if is_default { "*" } else { " " },
            profile.gateway,
            if logged_in { "logged in" } else { "not logged in" },
            profile
                .project
                .as_ref()
                .map(|key| format!("  {key}"))
                .unwrap_or_default()
        ));
        rows.push(json!({
            "name": name,
            "gateway": profile.gateway,
            "client_id": profile.client_id,
            "project": profile.project,
            "default": is_default,
            "logged_in": logged_in,
        }));
    }
    let text = if lines.is_empty() {
        "no profiles: run `tracker profile add`".to_string()
    } else {
        lines.join("\n")
    };
    emit(ctx, out, &text, &json!({ "default": default, "profiles": rows }))
}

pub fn profile_use(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    let name = args::one_word(rest, "a profile name")?;
    valid_name(name)?;
    let store = ctx.store()?;
    if store.profile(name)?.is_none() {
        return Err(Fail::failed(format!("no profile `{name}`")));
    }
    let mut settings = store.settings()?;
    settings.default_profile = Some(name.to_string());
    store.save_settings(&settings)?;
    emit(
        ctx,
        out,
        &format!("default profile: {name}"),
        &json!({ "default": name }),
    )
}

/// Refuses a profile whose key was inherited from another profile, before an op that acts as
/// the profile's own identity.
pub fn require_own_key(profile: &Profile) -> Result<(), Fail> {
    if profile.api_key_inherited {
        return Err(Fail::failed("set this profile's own key: tracker profile set-key"));
    }
    Ok(())
}

/// `profile set-key`: reads the key as one line from stdin into the selected profile.
pub fn profile_set_key(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    set_key_from(ctx, args, rest, &mut std::io::stdin().lock(), out)
}

pub fn set_key_from(
    ctx: &Ctx,
    args: &Args,
    rest: &[&str],
    input: &mut dyn std::io::BufRead,
    out: &mut dyn Write,
) -> Result<(), Fail> {
    args.only(&[])?;
    args::no_words(rest)?;
    let store = ctx.store()?;
    let (name, mut profile) = select(ctx, &store)?;
    let mut line = String::new();
    input
        .read_line(&mut line)
        .map_err(|err| Fail::failed(format!("stdin: {err}")))?;
    let key = line.trim();
    if key.is_empty() {
        return Err(Fail::failed("no key on stdin: pipe the api key as one line"));
    }
    profile.api_key = key.to_string();
    profile.api_key_inherited = false;
    store.save_profile(&name, &profile)?;
    emit(
        ctx,
        out,
        &format!("profile `{name}`: key set"),
        &json!({ "profile": name }),
    )
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod config_tests;
