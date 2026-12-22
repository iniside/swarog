//! Calls to the gateway: `X-Api-Key` and `Authorization: Bearer` on every request, a JSON body
//! for `POST` and none for `GET`, and a non-2xx answer turned into [`Fail::Failed`] with the
//! body text as the message (the gateway answers op errors as `text/plain`).

use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::config::{self, Profile, Store};
use crate::routes::Route;
use crate::{auth, Ctx, Fail};

/// Well below the refresh lock's stale age (`auth::STALE_LOCK_SECS`): a refresh and its one
/// retry must end before a waiter may take the lock over.
pub const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

pub fn client() -> Result<reqwest::blocking::Client, Fail> {
    client_within(TIMEOUT)
}

fn client_within(timeout: Duration) -> Result<reqwest::blocking::Client, Fail> {
    reqwest::blocking::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|err| Fail::failed(format!("http client: {err}")))
}

/// The selected profile with its HTTP client.
pub struct Session {
    store: Store,
    name: String,
    profile: Profile,
    http: reqwest::blocking::Client,
}

impl Session {
    pub fn open(ctx: &Ctx) -> Result<Self, Fail> {
        let store = ctx.store()?;
        let (name, profile) = config::select(ctx, &store)?;
        Ok(Session {
            store,
            name,
            profile,
            http: client()?,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn call(&self, route: &Route, path_args: &[(&str, &str)], body: Option<&Value>) -> Result<Value, Fail> {
        self.call_on(&self.http, route, path_args, body)
    }

    /// [`Session::call`] that gives up on the op after `timeout` instead of [`TIMEOUT`].
    pub fn call_within(
        &self,
        timeout: Duration,
        route: &Route,
        path_args: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Value, Fail> {
        self.call_on(&client_within(timeout)?, route, path_args, body)
    }

    fn call_on(
        &self,
        http: &reqwest::blocking::Client,
        route: &Route,
        path_args: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Value, Fail> {
        let bearer = auth::bearer(&self.store, &self.name, auth::Slot::Main, &self.profile, &self.http)?;
        send(
            http,
            &self.profile,
            route.method,
            &fill_path(route.path, path_args),
            &bearer,
            body,
        )
    }
}

/// An answer as the type it is sent as; `what` names it in the error.
pub fn parse<T: DeserializeOwned>(value: Value, what: &str) -> Result<T, Fail> {
    serde_json::from_value(value).map_err(|err| Fail::failed(format!("unreadable {what} answer: {err}")))
}

/// One request; a `POST` without `body` sends `{}`, a `GET` sends no body.
pub fn send(
    http: &reqwest::blocking::Client,
    profile: &Profile,
    method: Method,
    path: &str,
    bearer: &str,
    body: Option<&Value>,
) -> Result<Value, Fail> {
    let url = format!("{}{path}", profile.gateway);
    let request = match method {
        Method::Get => http.get(&url),
        Method::Post => http.post(&url).json(body.unwrap_or(&json!({}))),
    };
    let response = request
        .header("X-Api-Key", &profile.api_key)
        .header("Authorization", format!("Bearer {bearer}"))
        .send()
        .map_err(|err| Fail::failed(format!("no answer from {}: {err}", profile.gateway)))?;
    let status = response.status().as_u16();
    let text = response.text().map_err(|err| Fail::Failed {
        status: Some(status),
        message: format!("unreadable answer: {err}"),
    })?;
    if !(200..300).contains(&status) {
        return Err(status_failure(status, &text));
    }
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&text).map_err(|err| Fail::Failed {
        status: Some(status),
        message: format!("unreadable answer: {err}"),
    })
}

pub fn status_failure(status: u16, body: &str) -> Fail {
    let message = body.trim_end();
    let message = if message.is_empty() {
        format!("HTTP {status}")
    } else {
        message.to_string()
    };
    Fail::Failed {
        status: Some(status),
        message,
    }
}

/// The `--json` failure document.
pub fn error_json(status: Option<u16>, message: &str) -> Value {
    json!({ "error": { "status": status, "message": message } })
}

/// Fills every `{wildcard}` segment from `args` (percent-encoded). A wildcard without an
/// argument, or an argument no wildcard takes, is a programming error.
pub fn fill_path(template: &str, args: &[(&str, &str)]) -> String {
    let mut used = vec![false; args.len()];
    let mut path = String::with_capacity(template.len());
    for segment in template.split('/').skip(1) {
        path.push('/');
        match segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            Some(wildcard) => {
                let index = args
                    .iter()
                    .position(|(name, _)| *name == wildcard)
                    .unwrap_or_else(|| panic!("tracker-cli: {template}: no argument for {{{wildcard}}}"));
                used[index] = true;
                path.push_str(&encode_segment(args[index].1));
            }
            None => path.push_str(segment),
        }
    }
    if let Some(index) = used.iter().position(|used| !used) {
        panic!("tracker-cli: {template}: no wildcard takes {:?}", args[index].0);
    }
    path
}

fn encode_segment(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod http_tests;
