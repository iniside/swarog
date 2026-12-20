//! One signed POST of an envelope through `core/outbound`, shared by the delivery worker and
//! `ping`. The URL is validated again on every send, since its host may resolve elsewhere than
//! at create. Never log the URL; the errors kept here name no URL.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use outbound::{read_prefix, ClientBuilder, Guard, SchemePolicy};
use reqwest::Method;
use tokio::sync::{Semaphore, SemaphorePermit};
use webhooksapi::{MAX_RESPONSE_BODY_BYTES, SECRET_PREFIX};

use crate::user::{cut, refusal};

/// One send, the host lookup included.
pub(crate) const SEND_BUDGET: Duration = Duration::from_secs(15);
/// `Guard::validate` resolves with no timeout of its own.
const LOOKUP_DEADLINE: Duration = Duration::from_secs(5);
const CONNECT_DEADLINE: Duration = Duration::from_secs(5);
/// Sends in flight per process, the worker's and `ping`'s together.
pub(crate) const MAX_IN_FLIGHT: usize = 8;

/// What one send got back.
#[derive(Debug)]
pub(crate) struct Sent {
    pub status: Option<u16>,
    pub error: Option<String>,
    pub duration_ms: u64,
    pub response_body: String,
    pub response_truncated: bool,
    pub retry_after: Option<Duration>,
}

impl Sent {
    fn failed(error: &str, started: Instant) -> Sent {
        Sent {
            status: None,
            error: Some(error.to_string()),
            duration_ms: started.elapsed().as_millis() as u64,
            response_body: String::new(),
            response_truncated: false,
            retry_after: None,
        }
    }

    pub(crate) fn succeeded(&self) -> bool {
        self.status.is_some_and(|s| (200..300).contains(&s))
    }
}

/// One of the [`MAX_IN_FLIGHT`] send slots. A delivery lane takes it before its claim and holds it
/// until the outcome is written, so no lease runs while the lane waits for one; `ping` takes its own.
pub(crate) struct Permit<'a> {
    _held: SemaphorePermit<'a>,
}

/// The guard the `User` ops check URLs with and every send goes through, built once in `init`.
pub(crate) struct Outbound {
    guard: Guard,
    roots: Vec<reqwest::Certificate>,
    permits: Semaphore,
}

impl Outbound {
    pub(crate) fn new(guard: Guard) -> Outbound {
        Outbound {
            guard,
            roots: Vec::new(),
            permits: Semaphore::new(MAX_IN_FLIGHT),
        }
    }

    #[cfg(test)]
    pub(crate) fn trusting(guard: Guard, root: reqwest::Certificate) -> Outbound {
        Outbound {
            roots: vec![root],
            ..Outbound::new(guard)
        }
    }

    pub(crate) fn guard(&self) -> &Guard {
        &self.guard
    }

    /// Waits for a free send slot.
    pub(crate) async fn permit(&self) -> Permit<'_> {
        Permit {
            _held: self.permits.acquire().await.expect("the permits are never closed"),
        }
    }

    /// POSTs `body` to `url` signed with `secret` under `webhook-id` `id`, within [`SEND_BUDGET`];
    /// the caller holds `permit`.
    pub(crate) async fn send(&self, _permit: &Permit<'_>, url: &str, secret: &str, id: &str, body: &str) -> Sent {
        let started = Instant::now();
        let target =
            match tokio::time::timeout(LOOKUP_DEADLINE, self.guard.validate(url, SchemePolicy::HttpsOnly)).await {
                Err(_) => return Sent::failed("the host lookup timed out", started),
                Ok(Err(refused)) => return Sent::failed(refusal(&refused), started),
                Ok(Ok(target)) => target,
            };
        let Some(signature) = sign(secret, id, unix_now(), body) else {
            return Sent::failed("the secret is malformed", started);
        };
        let remaining = SEND_BUDGET.saturating_sub(started.elapsed());
        let mut builder = ClientBuilder::new(target)
            .timeout(remaining)
            .connect_timeout(remaining.min(CONNECT_DEADLINE));
        for root in &self.roots {
            builder = builder.add_root_certificate(root.clone());
        }
        let Ok(client) = builder.build() else {
            return Sent::failed("the HTTP client could not be built", started);
        };
        let url = client.target().url().clone();
        let request = client
            .request(Method::POST, &url)
            .expect("a target's own URL has its origin")
            .header("content-type", "application/json")
            .header("webhook-id", id)
            .header("webhook-timestamp", signature.0.to_string())
            .header("webhook-signature", signature.1)
            .body(body.to_string());
        let mut response = match client.send(request).await {
            Ok(response) => response,
            Err(e) if e.is_timeout() => return Sent::failed("the request timed out", started),
            Err(e) if e.is_connect() => return Sent::failed("the connection failed", started),
            Err(_) => return Sent::failed("the request failed", started),
        };
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let (body, went_on) = read_prefix(&mut response, MAX_RESPONSE_BODY_BYTES)
            .await
            .unwrap_or_default();
        // Lossy decoding can grow the text past the cap, so it is cut again.
        let (response_body, cut_now) = cut(&String::from_utf8_lossy(&body), MAX_RESPONSE_BODY_BYTES);
        Sent {
            status: Some(status),
            error: None,
            duration_ms: started.elapsed().as_millis() as u64,
            response_body,
            response_truncated: went_on || cut_now,
            retry_after,
        }
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

/// The `webhook-timestamp` and the Standard Webhooks v1 `webhook-signature`: HMAC-SHA256 under the
/// secret's decoded key over `id.timestamp.body`. `None` when the secret is not `whsec_` and base64.
pub(crate) fn sign(secret: &str, id: &str, timestamp: i64, body: &str) -> Option<(i64, String)> {
    use ring::hmac;
    let key = base64::engine::general_purpose::STANDARD
        .decode(secret.strip_prefix(SECRET_PREFIX)?)
        .ok()?;
    let tag = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, &key),
        format!("{id}.{timestamp}.{body}").as_bytes(),
    );
    Some((
        timestamp,
        format!("v1,{}", base64::engine::general_purpose::STANDARD.encode(tag.as_ref())),
    ))
}
