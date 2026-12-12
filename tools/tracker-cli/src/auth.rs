//! The profile's tokens and the refresh grant.
//!
//! Every parallel session of a profile shares one refresh token, and a rotated refresh token
//! reused outside the server's grace window kills the whole family. So one process refreshes at
//! a time: it takes the profile's lock file, re-reads the token file, and refreshes only when no
//! other process already did. A lock older than [`STALE_LOCK_SECS`] is taken over, so a crashed
//! holder never blocks the profile.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::{read_json, write_json, Profile, Store};
use crate::Fail;

/// An access token with less than this left is refreshed before use.
pub const REFRESH_MARGIN_SECS: u64 = 60;
pub const STALE_LOCK_SECS: u64 = 30;
const LOCK_POLL: Duration = Duration::from_millis(50);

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
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn load(store: &Store, name: &str) -> Result<Option<Tokens>, Fail> {
    read_json(&store.tokens_path(name))
}

pub fn save(store: &Store, name: &str, tokens: &Tokens) -> Result<(), Fail> {
    write_json(&store.tokens_path(name), tokens)
}

fn not_logged_in(name: &str) -> Fail {
    Fail::failed(format!("profile `{name}` is not logged in: run `tracker login --profile {name}`"))
}

/// A usable access token for the profile, refreshed first when it is expiring.
pub fn bearer(store: &Store, name: &str, profile: &Profile, http: &reqwest::blocking::Client) -> Result<String, Fail> {
    let seen = load(store, name)?.ok_or_else(|| not_logged_in(name))?;
    if seen.fresh(now_secs()) {
        return Ok(seen.access_token);
    }
    let _lock = Lock::acquire(&store.lock_path(name))?;
    let current = load(store, name)?.ok_or_else(|| not_logged_in(name))?;
    if current.fresh(now_secs()) {
        return Ok(current.access_token);
    }
    let refresh = current.refresh_token.as_deref().ok_or_else(|| {
        Fail::failed(format!("the session of profile `{name}` expired: run `tracker login --profile {name}`"))
    })?;
    let rotated = refresh_grant(http, profile, name, refresh)?;
    save(store, name, &rotated)?;
    Ok(rotated.access_token)
}

#[derive(Deserialize)]
struct TokenAnswer {
    access_token: String,
    expires_in: u64,
    #[serde(default)]
    refresh_token: Option<String>,
}

fn refresh_grant(http: &reqwest::blocking::Client, profile: &Profile, name: &str, refresh: &str) -> Result<Tokens, Fail> {
    let url = format!("{}/accounts/oidc/token", profile.gateway);
    let form = [("grant_type", "refresh_token"), ("refresh_token", refresh), ("client_id", profile.client_id.as_str())];
    let response = http.post(&url).form(&form).send().map_err(|err| Fail::failed(format!("no answer from {url}: {err}")))?;
    let status = response.status().as_u16();
    let text = response.text().map_err(|err| Fail::Failed { status: Some(status), message: format!("unreadable answer: {err}") })?;
    if !(200..300).contains(&status) {
        return Err(Fail::Failed {
            status: Some(status),
            message: format!("token refresh refused for profile `{name}` (HTTP {status}): {}; run `tracker login --profile {name}`", text.trim_end()),
        });
    }
    let answer: TokenAnswer = serde_json::from_str(&text)
        .map_err(|err| Fail::Failed { status: Some(status), message: format!("unreadable token answer: {err}") })?;
    Ok(Tokens { access_token: answer.access_token, refresh_token: answer.refresh_token, expires_at: now_secs() + answer.expires_in })
}

/// The profile's refresh lock: a file created exclusively, holding `{pid, at, nonce}`. Dropping
/// it removes the file only while it still holds this holder's content.
struct Lock {
    path: PathBuf,
    content: String,
}

impl Lock {
    fn acquire(path: &Path) -> Result<Lock, Fail> {
        let io = |err: std::io::Error| Fail::failed(format!("{}: {err}", path.display()));
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(io)?;
        }
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        loop {
            let content = json!({ "pid": std::process::id(), "at": now_secs(), "nonce": nonce.to_string() }).to_string();
            match OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(mut file) => {
                    file.write_all(content.as_bytes()).map_err(io)?;
                    return Ok(Lock { path: path.to_path_buf(), content });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Two processes taking over the same stale lock can both end up refreshing;
                    // the server's reuse grace window absorbs that pair.
                    if let Some(stale) = stale_content(path) {
                        if fs::read_to_string(path).ok().as_deref() == Some(stale.as_str()) {
                            let _ = fs::remove_file(path);
                        }
                        continue;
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
    let at = serde_json::from_str::<Value>(&content).ok().and_then(|value| value["at"].as_u64()).or_else(|| {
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
