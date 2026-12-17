//! The profile's tokens and the refresh grant.
//!
//! Every parallel session of a profile shares one refresh token, and a rotated refresh token
//! reused outside the server's grace window kills the whole family. So one process refreshes at
//! a time: it takes the profile's lock file, re-reads the token file, and refreshes only when no
//! other process already did. A lock older than [`STALE_LOCK_SECS`] is taken over, so a crashed
//! holder never blocks the profile, and a waiter gives up after [`LOCK_DEADLINE`].
//!
//! The holder must finish inside the stale age, or a waiter takes over with the token the server
//! already rotated: the HTTP timeout ([`crate::http::TIMEOUT`]) times the two attempts of
//! [`refresh_grant`] stays below [`STALE_LOCK_SECS`].
//!
//! A profile holds up to two token files, its [`Slot`]s: its own session, and an agent's Lore
//! session minted for the profile's `lore_client_id`. Each refreshes with its own client id, both
//! under the profile's one lock.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::{create_dirs, read_json, write_json, Profile, Store};
use crate::Fail;

/// An access token with less than this left is refreshed before use.
pub const REFRESH_MARGIN_SECS: u64 = 60;
pub const STALE_LOCK_SECS: u64 = 30;
/// A waiter that still has no lock after this fails, naming the lock file: a lock whose `at` lies
/// in the future (the clock moved back) or that keeps failing to read is never taken over.
pub const LOCK_DEADLINE: Duration = Duration::from_secs(STALE_LOCK_SECS + 10);
const LOCK_POLL: Duration = Duration::from_millis(50);
const _: () = assert!(2 * crate::http::TIMEOUT.as_secs() < STALE_LOCK_SECS);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Unix seconds.
    pub expires_at: u64,
}

impl Tokens {
    fn fresh(&self, now: u64) -> bool {
        self.expires_at > now + REFRESH_MARGIN_SECS
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// One of a profile's token files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// `tokens/<profile>.json`: the profile's own session, for its `client_id`.
    Main,
    /// `tokens/<profile>.lore.json`: the agent's Lore session, for the profile's `lore_client_id`.
    Lore,
}

impl Slot {
    fn path(self, store: &Store, name: &str) -> PathBuf {
        match self {
            Slot::Main => store.tokens_path(name),
            Slot::Lore => store.lore_tokens_path(name),
        }
    }

    /// The command that mints this slot's tokens again.
    fn relogin(self, name: &str) -> String {
        match self {
            Slot::Main => format!("tracker login --profile {name}"),
            Slot::Lore => format!("tracker agent session <agent> --profile {name} --lore-client <client-id> --replace"),
        }
    }

    fn client_id<'p>(self, profile: &'p Profile, name: &str) -> Result<&'p str, Fail> {
        match self {
            Slot::Main => Ok(profile.client_id.as_str()),
            Slot::Lore if profile.lore_client_id.is_empty() => Err(Fail::failed(format!(
                "profile `{name}` has no Lore client id: run `{}`",
                self.relogin(name)
            ))),
            Slot::Lore => Ok(profile.lore_client_id.as_str()),
        }
    }
}

pub fn load(store: &Store, name: &str, slot: Slot) -> Result<Option<Tokens>, Fail> {
    read_json(&slot.path(store, name))
}

pub fn save(store: &Store, name: &str, slot: Slot, tokens: &Tokens) -> Result<(), Fail> {
    write_json(&slot.path(store, name), tokens)
}

fn not_logged_in(name: &str, slot: Slot) -> Fail {
    let what = match slot {
        Slot::Main => "is not logged in",
        Slot::Lore => "holds no Lore session",
    };
    Fail::failed(format!("profile `{name}` {what}: run `{}`", slot.relogin(name)))
}

/// A usable access token from the profile's slot, refreshed first when it is expiring.
pub fn bearer(
    store: &Store,
    name: &str,
    slot: Slot,
    profile: &Profile,
    http: &reqwest::blocking::Client,
) -> Result<String, Fail> {
    let seen = load(store, name, slot)?.ok_or_else(|| not_logged_in(name, slot))?;
    if seen.fresh(now_secs()) {
        return Ok(seen.access_token);
    }
    let _lock = Lock::acquire(&store.lock_path(name), LOCK_DEADLINE)?;
    let current = load(store, name, slot)?.ok_or_else(|| not_logged_in(name, slot))?;
    if current.fresh(now_secs()) {
        return Ok(current.access_token);
    }
    let refresh = current.refresh_token.as_deref().ok_or_else(|| {
        Fail::failed(format!(
            "the session of profile `{name}` expired: run `{}`",
            slot.relogin(name)
        ))
    })?;
    let rotated = refresh_grant(http, profile, name, slot, refresh)?;
    save(store, name, slot, &rotated)?;
    Ok(rotated.access_token)
}

/// Writes (`Some`) or deletes (`None`) the profile slot's tokens under the profile's refresh lock, so a
/// refresh already holding the lock with the old family finishes first, and one waiting for it
/// re-reads the new tokens instead of refreshing the old family over them.
pub fn replace(store: &Store, name: &str, slot: Slot, tokens: Option<&Tokens>) -> Result<(), Fail> {
    replace_all(store, name, &[(slot, tokens)])
}

/// [`replace`] for several slots of one profile under one take of its lock, so no refresh sees some
/// slots new and others old.
pub fn replace_all(store: &Store, name: &str, slots: &[(Slot, Option<&Tokens>)]) -> Result<(), Fail> {
    let _lock = Lock::acquire(&store.lock_path(name), LOCK_DEADLINE)?;
    for (slot, tokens) in slots {
        let path = slot.path(store, name);
        match tokens {
            Some(tokens) => save(store, name, *slot, tokens)?,
            None => match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(Fail::failed(format!("{}: {err}", path.display()))),
            },
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct TokenAnswer {
    access_token: String,
    expires_in: u64,
    #[serde(default)]
    refresh_token: Option<String>,
}

/// The refresh grant. A transport failure (no answer, or an answer cut off) is retried once at
/// once: the server may have rotated the token and lost only the answer, and the retry with the
/// same token lands inside its reuse grace window, while a waiter taking the lock over later would not.
fn refresh_grant(
    http: &reqwest::blocking::Client,
    profile: &Profile,
    name: &str,
    slot: Slot,
    refresh: &str,
) -> Result<Tokens, Fail> {
    let client_id = slot.client_id(profile, name)?;
    let url = format!("{}{}", profile.gateway, crate::login::TOKEN);
    let form = [
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh),
        ("client_id", client_id),
    ];
    let attempt = || -> Result<(u16, String), String> {
        let response = http
            .post(&url)
            .form(&form)
            .send()
            .map_err(|err| format!("no answer from {url}: {err}"))?;
        let status = response.status().as_u16();
        let text = response
            .text()
            .map_err(|err| format!("unreadable answer from {url} (HTTP {status}): {err}"))?;
        Ok((status, text))
    };
    let (status, text) = attempt().or_else(|_| attempt()).map_err(Fail::failed)?;
    if !(200..300).contains(&status) {
        return Err(Fail::Failed {
            status: Some(status),
            message: format!(
                "token refresh refused for profile `{name}` (HTTP {status}): {}; run `{}`",
                text.trim_end(),
                slot.relogin(name)
            ),
        });
    }
    token_answer(status, &text)
}

/// A successful `/token` answer as the tokens to store.
pub fn token_answer(status: u16, text: &str) -> Result<Tokens, Fail> {
    let answer: TokenAnswer = serde_json::from_str(text).map_err(|err| Fail::Failed {
        status: Some(status),
        message: format!("unreadable token answer: {err}"),
    })?;
    let refresh_token = answer.refresh_token.filter(|token| !token.is_empty());
    Ok(Tokens {
        access_token: answer.access_token,
        refresh_token,
        expires_at: now_secs() + answer.expires_in,
    })
}

/// A lock file created exclusively, holding `{pid, at, nonce}`: the profile's refresh lock, and
/// a claim file's. Dropping it removes the file only while it still holds this holder's content.
pub struct Lock {
    path: PathBuf,
    content: String,
}

impl Lock {
    pub fn acquire(path: &Path, deadline: Duration) -> Result<Lock, Fail> {
        let io = |err: std::io::Error| Fail::failed(format!("{}: {err}", path.display()));
        if let Some(dir) = path.parent() {
            create_dirs(dir).map_err(io)?;
        }
        let started = Instant::now();
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        loop {
            let content =
                json!({ "pid": std::process::id(), "at": now_secs(), "nonce": nonce.to_string() }).to_string();
            match OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(mut file) => {
                    if let Err(err) = file.write_all(content.as_bytes()) {
                        drop(file);
                        let _ = fs::remove_file(path);
                        return Err(io(err));
                    }
                    return Ok(Lock {
                        path: path.to_path_buf(),
                        content,
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Two processes taking over the same stale lock can both end up refreshing;
                    // the server's reuse grace window absorbs that pair.
                    // Between the re-read and the removal another process can take over and be
                    // removed in turn; that is the same pair, absorbed the same way.
                    if let Some(stale) = stale_content(path) {
                        if fs::read_to_string(path).ok().as_deref() == Some(stale.as_str()) {
                            let _ = fs::remove_file(path);
                        }
                        continue;
                    }
                    if started.elapsed() >= deadline {
                        return Err(Fail::failed(format!(
                            "the lock {} is still held after {}s: remove it if no tracker process is running",
                            path.display(),
                            deadline.as_secs()
                        )));
                    }
                    thread::sleep(LOCK_POLL);
                }
                Err(err) => return Err(io(err)),
            }
        }
    }
}

/// The lock's content when it is older than [`STALE_LOCK_SECS`]: by its `at`, or by the file's
/// modification time when the content is unreadable (a holder caught mid-write).
fn stale_content(path: &Path) -> Option<String> {
    let content = fs::read_to_string(path).ok()?;
    let at = serde_json::from_str::<Value>(&content)
        .ok()
        .and_then(|value| value["at"].as_u64())
        .or_else(|| {
            let modified = fs::metadata(path).ok()?.modified().ok()?;
            modified.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
        })?;
    (now_secs().saturating_sub(at) > STALE_LOCK_SECS).then_some(content)
}

impl Drop for Lock {
    fn drop(&mut self) {
        if fs::read_to_string(&self.path).ok().as_deref() == Some(self.content.as_str()) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod auth_tests;
