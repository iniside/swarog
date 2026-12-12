//! `tracker login` (the device authorization grant, RFC 8628) and `tracker logout`.
//!
//! An agent account never logs in here: its parent issues its session (`tracker agent session`).

use std::io::Write;
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::auth::{self, Tokens};
use crate::config::{self, Profile, Store};
use crate::{emit, http, Ctx, Fail};

pub const DEVICE_AUTHORIZATION: &str = "/accounts/oidc/device_authorization";
pub const TOKEN: &str = "/accounts/oidc/token";
pub const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// What a `slow_down` answer adds to the interval (RFC 8628 §3.5).
const SLOW_DOWN_SECS: u64 = 5;

/// The `/device_authorization` answer.
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    #[serde(default)]
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    #[serde(default = "default_interval")]
    pub interval: u64,
}

fn default_interval() -> u64 {
    5
}

pub fn login(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write, err: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    args::no_words(rest)?;
    let store = Store::open(ctx.env)?;
    let (name, profile) = config::select(ctx, &store)?;
    let http = http::client()?;
    let code = authorize(&http, &profile)?;
    let mut prompt = format!("To sign in profile `{name}`, open {} and enter the code {}", code.verification_uri, code.user_code);
    if let Some(complete) = &code.verification_uri_complete {
        prompt.push_str(&format!("\n  or open {complete}"));
    }
    prompt.push_str("\nWaiting for approval...");
    writeln!(err, "{prompt}").map_err(|e| Fail::failed(format!("stderr: {e}")))?;
    let tokens = poll(&http, &profile, &code, &mut thread::sleep)?;
    auth::replace(&store, &name, Some(&tokens))?;
    emit(ctx, out, &format!("profile `{name}` logged in"), &json!({ "profile": name }))
}

pub fn logout(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    args::no_words(rest)?;
    let store = Store::open(ctx.env)?;
    let (name, _) = config::select(ctx, &store)?;
    let had = auth::load(&store, &name)?.is_some();
    auth::replace(&store, &name, None)?;
    let text = if had { format!("profile `{name}` logged out") } else { format!("profile `{name}` was not logged in") };
    emit(ctx, out, &text, &json!({ "profile": name, "logged_out": had }))
}

/// Asks for a code pair under the profile's client id. No scope is asked for: the client's own.
pub fn authorize(http: &reqwest::blocking::Client, profile: &Profile) -> Result<DeviceCode, Fail> {
    let (status, text) = post_form(http, profile, DEVICE_AUTHORIZATION, &[("client_id", profile.client_id.as_str())])?;
    if !(200..300).contains(&status) {
        return Err(http::status_failure(status, &text));
    }
    serde_json::from_str(&text).map_err(|e| Fail::Failed { status: Some(status), message: format!("unreadable device authorization answer: {e}") })
}

/// Polls `/token` every `interval` seconds (`sleep` waits) until the grant settles:
/// `authorization_pending` polls on, `slow_down` adds [`SLOW_DOWN_SECS`] to the interval,
/// `expired_token` and `access_denied` fail, as does any other answer.
pub fn poll(
    http: &reqwest::blocking::Client,
    profile: &Profile,
    code: &DeviceCode,
    sleep: &mut dyn FnMut(Duration),
) -> Result<Tokens, Fail> {
    let started = Instant::now();
    let mut interval = code.interval;
    let form = [("grant_type", DEVICE_GRANT), ("device_code", code.device_code.as_str()), ("client_id", profile.client_id.as_str())];
    loop {
        sleep(Duration::from_secs(interval));
        let (status, text) = post_form(http, profile, TOKEN, &form)?;
        if (200..300).contains(&status) {
            return auth::token_answer(status, &text);
        }
        let error = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["error"].as_str().map(str::to_string));
        match error.as_deref() {
            Some("authorization_pending") => {}
            Some("slow_down") => interval += SLOW_DOWN_SECS,
            Some("expired_token") => {
                return Err(Fail::Failed { status: Some(status), message: "the sign-in code expired: run `tracker login` again".into() })
            }
            Some("access_denied") => return Err(Fail::Failed { status: Some(status), message: "the sign-in was denied".into() }),
            _ => return Err(http::status_failure(status, &text)),
        }
        if started.elapsed() >= Duration::from_secs(code.expires_in) {
            return Err(Fail::failed("the sign-in code expired: run `tracker login` again"));
        }
    }
}

fn post_form(http: &reqwest::blocking::Client, profile: &Profile, path: &str, form: &[(&str, &str)]) -> Result<(u16, String), Fail> {
    let url = format!("{}{path}", profile.gateway);
    let response = http.post(&url).form(form).send().map_err(|e| Fail::failed(format!("no answer from {url}: {e}")))?;
    let status = response.status().as_u16();
    let text = response.text().map_err(|e| Fail::Failed { status: Some(status), message: format!("unreadable answer from {url}: {e}") })?;
    Ok((status, text))
}

#[cfg(test)]
#[path = "login_tests.rs"]
mod login_tests;
