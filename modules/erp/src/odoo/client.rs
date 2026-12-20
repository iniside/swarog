use std::sync::RwLock;

use outbound::{read_capped, Allowlist, ClientBuilder, Guard, Refused, SchemePolicy, Target};
use reqwest::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Method, StatusCode, Url};
use serde_json::Value;
use tokio::time::Instant;

use crate::adapter::ErpError;
use crate::config::OUTBOUND_ALLOWLIST_ENV;

const MAX_BODY_BYTES: usize = 16 << 20;
const MAX_NAME_CHARS: usize = 120;

/// The Odoo API key; never printed.
pub(crate) struct ApiKey(String);

impl ApiKey {
    pub(crate) fn new(key: String) -> ApiKey {
        ApiKey(key)
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(..)")
    }
}

pub(crate) enum TargetError {
    Lookup(String),
    Refused(String),
}

impl TargetError {
    pub(crate) fn message(&self) -> &str {
        match self {
            TargetError::Lookup(m) | TargetError::Refused(m) => m,
        }
    }
}

/// A JSON-2 client: `POST <base>/json/2/<model>/<method>` with the named arguments as the body.
/// Every call validates the host through the SSRF guard and connects to the validated address.
pub(crate) struct Json2 {
    guard: Guard,
    base: Url,
    policy: SchemePolicy,
    database: String,
    key: RwLock<ApiKey>,
}

impl Json2 {
    pub(crate) fn new(base: Url, database: String, allowlist: Allowlist, key: ApiKey) -> Json2 {
        let policy = match base.scheme() {
            "http" => SchemePolicy::HttpOrHttps,
            _ => SchemePolicy::HttpsOnly,
        };
        Json2 {
            guard: Guard::new(allowlist),
            base,
            policy,
            database,
            key: RwLock::new(key),
        }
    }

    /// Replaces the key the next call sends.
    pub(crate) fn set_key(&self, key: ApiKey) {
        *self.key.write().unwrap_or_else(|e| e.into_inner()) = key;
    }

    pub(crate) fn base(&self) -> &Url {
        &self.base
    }

    /// Validates `url`; plain `http` passes only when every address is one the allowlist let
    /// through, which a guard with no allowlist refuses.
    pub(crate) async fn target(&self, url: &Url) -> Result<Target, TargetError> {
        let target = self
            .guard
            .validate(url.as_str(), self.policy)
            .await
            .map_err(|e| match e {
                Refused::Resolve { .. } | Refused::NoAddress { .. } => TargetError::Lookup(format!("odoo: {e}")),
                _ => TargetError::Refused(format!("odoo: {e}")),
            })?;
        if target.url().scheme() == "http" {
            let public = Guard::new(Allowlist::default());
            for addr in target.addrs() {
                if public
                    .validate(&format!("http://{addr}/"), SchemePolicy::HttpOrHttps)
                    .await
                    .is_ok()
                {
                    return Err(TargetError::Refused(format!(
                        "odoo: plain http goes only to an address {OUTBOUND_ALLOWLIST_ENV} names, and {} is public",
                        addr.ip()
                    )));
                }
            }
        }
        Ok(target)
    }

    pub(crate) async fn call(
        &self,
        deadline: Instant,
        model: &str,
        method: &str,
        body: Value,
    ) -> Result<Value, ErpError> {
        let what = format!("odoo {model}.{method}");
        match tokio::time::timeout_at(deadline, self.request(&what, model, method, body)).await {
            Ok(answer) => answer,
            Err(_) => Err(ErpError::Unavailable(format!("{what}: the call ran out of time"))),
        }
    }

    async fn request(&self, what: &str, model: &str, method: &str, body: Value) -> Result<Value, ErpError> {
        let url = self
            .base
            .join(&format!("json/2/{model}/{method}"))
            .map_err(|_| ErpError::Rejected(format!("{what}: not a valid path")))?;
        let target = self
            .target(&url)
            .await
            .map_err(|e| ErpError::Unavailable(e.message().to_owned()))?;
        let client = ClientBuilder::new(target)
            .build()
            .map_err(|_| ErpError::Unavailable(format!("{what}: the HTTP client could not be built")))?;
        let bearer = format!("bearer {}", self.key.read().unwrap_or_else(|e| e.into_inner()).0);
        let mut auth = HeaderValue::try_from(bearer)
            .map_err(|_| ErpError::Unavailable("odoo: the stored API key is not a valid header value".into()))?;
        auth.set_sensitive(true);
        let request = client
            .request(Method::POST, &url)
            .expect("the URL has the target's origin")
            .header(AUTHORIZATION, auth)
            .header("X-Odoo-Database", self.database.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_string());
        let mut response = client.send(request).await.map_err(|e| {
            let why = if e.is_timeout() {
                "the request timed out"
            } else if e.is_connect() {
                "the connection failed"
            } else {
                "the request failed"
            };
            ErpError::Unavailable(format!("{what}: {why}"))
        })?;
        let status = response.status();
        let body = read_capped(&mut response, MAX_BODY_BYTES)
            .await
            .map_err(|e| ErpError::Unavailable(format!("{what}: {e}")))?;
        if status.is_success() {
            return serde_json::from_slice(&body)
                .map_err(|_| ErpError::Unavailable(format!("{what}: the answer is not JSON")));
        }
        let text = format!("{what}: HTTP {}{}", status.as_u16(), error_name(&body));
        Err(if retryable(status) {
            ErpError::Unavailable(text)
        } else {
            ErpError::Rejected(text)
        })
    }
}

fn retryable(status: StatusCode) -> bool {
    status.is_server_error()
        || matches!(
            status,
            StatusCode::UNAUTHORIZED
                | StatusCode::FORBIDDEN
                | StatusCode::REQUEST_TIMEOUT
                | StatusCode::TOO_MANY_REQUESTS
        )
}

/// The exception type of an Odoo error answer, cut short; never its `message`, which can echo
/// the values sent, nor its `debug` traceback.
fn error_name(body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_owned))
        .map(|m| format!(": {}", m.chars().take(MAX_NAME_CHARS).collect::<String>()))
        .unwrap_or_default()
}
