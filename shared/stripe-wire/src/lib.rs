//! What Stripe's API and webhooks look like on the wire, without sending anything: the signature of a webhook, the
//! form encoding of a request and the reading of an error. HTTP statuses are plain numbers.

use ring::hmac;
use serde_json::Value;

/// The header a webhook is signed in, in lower case.
pub const SIGNATURE_HEADER: &str = "stripe-signature";

/// The metadata key every payment of the module `payments` carries, with that module's id of the charge. By it
/// `store`, which may share the Stripe account, knows a payment that is not its own.
pub const CHARGE_MARK: &str = "payments_charge";

/// The metadata key every refund made by the module `payments` carries, with that module's id of the refund.
pub const REFUND_MARK: &str = "payments_refund";

/// The metadata key every customer and page made to save a card carries, with the id of the saving of the module
/// `payments` it was made for.
pub const SAVING_MARK: &str = "payments_saving";

const SIGNATURE_TOLERANCE_SECS: u64 = 300;

const MAX_ERROR_CHARS: usize = 200;

/// The webhook is not signed with the key, or was signed too long ago.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadSignature;

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// The header [`verify_signature`] accepts for `raw_body`, for a sender that signs as Stripe does.
pub fn signature(key: &hmac::Key, raw_body: &[u8], at: u64) -> String {
    let tag = hmac::sign(key, &signed_bytes(at, raw_body));
    let hex: String = tag.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    format!("t={at},v1={hex}")
}

fn signed_bytes(at: u64, raw_body: &[u8]) -> Vec<u8> {
    let mut signed = at.to_string().into_bytes();
    signed.push(b'.');
    signed.extend_from_slice(raw_body);
    signed
}

/// Checks `header` (`t=<secs>,v1=<hex>[,v1=...]`) over `<t>.<raw body>` with `key`: one `v1` must
/// match and `t` must lie within the tolerance of `now`.
pub fn verify_signature(key: &hmac::Key, header: &str, raw_body: &[u8], now: u64) -> Result<(), BadSignature> {
    let mut at = None;
    let mut tags = Vec::new();
    for part in header.split(',') {
        match part.trim().split_once('=') {
            Some(("t", v)) => at = v.parse::<u64>().ok(),
            Some(("v1", v)) => tags.extend(unhex(v)),
            _ => {}
        }
    }
    let at = at.ok_or(BadSignature)?;
    if tags.is_empty() || now.abs_diff(at) > SIGNATURE_TOLERANCE_SECS {
        return Err(BadSignature);
    }
    let signed = signed_bytes(at, raw_body);
    if tags.iter().any(|tag| hmac::verify(key, &signed, tag).is_ok()) {
        Ok(())
    } else {
        Err(BadSignature)
    }
}

/// Percent-encodes everything but the unreserved characters, for a path segment or a form.
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `application/x-www-form-urlencoded` pairs, also used as a query string.
pub fn form(pairs: &[(&str, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Whether the same request may do better later: an outage, a limit, a lock or a key that is being changed.
pub fn retryable(status: u16) -> bool {
    matches!(status, 500..=599 | 401 | 403 | 408 | 409 | 429)
}

/// Whether a failed `POST` surely did nothing: Stripe refused it as invalid. An `idempotency_error` tells of an
/// earlier request with the key, and a lock or a rate limit may pass, so they are not refusals.
pub fn surely_refused(status: u16, body: &[u8]) -> bool {
    if !matches!(status, 400 | 402 | 404) {
        return false;
    }
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    let e = &v["error"];
    str_at(e, "type") == Some("invalid_request_error")
        && !matches!(
            str_at(e, "code"),
            Some("idempotency_key_in_use" | "lock_timeout" | "rate_limit")
        )
}

/// The error's type, code and message, cut short.
pub fn error_text(body: &[u8]) -> String {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return String::new();
    };
    let e = &v["error"];
    let parts: Vec<&str> = ["type", "code", "message"]
        .iter()
        .filter_map(|k| str_at(e, k))
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    format!(
        ": {}",
        parts.join(" ").chars().take(MAX_ERROR_CHARS).collect::<String>()
    )
}

pub fn str_at<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// What the object's own metadata holds under `key`; `None` also for an empty value.
pub fn metadata_at<'a>(object: &'a Value, key: &str) -> Option<&'a str> {
    object
        .get("metadata")
        .and_then(|m| str_at(m, key))
        .filter(|s| !s.is_empty())
}

/// The id of a reference, which Stripe sends as the id alone or as the whole object.
pub fn id_of(v: &Value) -> Option<&str> {
    v.as_str().or_else(|| str_at(v, "id"))
}

#[cfg(test)]
mod tests;
