//! The Stripe test-mode provider: hosted Checkout Sessions over the Stripe REST API, webhooks
//! signed in the `Stripe-Signature` header, refunds keyed by the store's idempotency key; a partial
//! one also carries the store's id in its metadata, by which it is found again. Every call validates `api.stripe.com` through the outbound guard and connects to the validated address.

use std::sync::RwLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use outbound::{read_capped, Allowlist, ClientBuilder, Guard, SchemePolicy};
use reqwest::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Certificate, Method, StatusCode, Url};
use ring::hmac;
use serde_json::Value;
use storeevents::RefundReason;

use crate::method_change::SessionState;
use crate::orders::VerifiedPayment;
use crate::payment_methods::Method as PayMethod;
use crate::payments::{
    made_once, CheckoutOrder, PartRefusal, PaymentProvider, PaymentStatus, ProviderError, ProviderFact, ProviderRefund,
    ProviderSession, RefundQuery, RefundRequest, RefundStanding, StatusQuery, VerifiedEvent, VerifiedReversal,
};

#[path = "stripe_methods.rs"]
mod methods;

pub const STRIPE: &str = "stripe";

pub(crate) const SIGNATURE_HEADER: &str = "stripe-signature";

pub(crate) const SIGNATURE_TOLERANCE_SECS: u64 = 300;

const API_BASE: &str = "https://api.stripe.com/";

const CREATE_PATH: &str = "v1/checkout/sessions";

const ORDER_KEY: &str = "order_id";

/// The metadata key of the store's id of a partial refund; a refund of a whole payment has none.
const REFUND_KEY: &str = "refund_id";

const MAX_BODY_BYTES: usize = 8 << 20;

const MAX_ERROR_CHARS: usize = 200;

const CALL_TIMEOUT: Duration = Duration::from_secs(20);

const PAGE_LIMIT: usize = 100;

const MAX_PAGES: usize = 10;

/// How far back the order's sessions are listed: Stripe keeps a session open at most 24 hours,
/// and the store's own sessions live `CHECKOUT_TTL`.
const SESSION_WINDOW_SECS: u64 = 25 * 3600;

pub struct StripeProvider {
    guard: Guard,
    base: Url,
    root: Option<Certificate>,
    api_key: RwLock<Option<String>>,
    webhook: RwLock<Option<hmac::Key>>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn encode(s: &str) -> String {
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
pub(crate) fn form(pairs: &[(&str, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn retryable(status: StatusCode) -> bool {
    status.is_server_error()
        || matches!(
            status,
            StatusCode::UNAUTHORIZED
                | StatusCode::FORBIDDEN
                | StatusCode::REQUEST_TIMEOUT
                | StatusCode::CONFLICT
                | StatusCode::TOO_MANY_REQUESTS
        )
}

/// Whether a failed `POST` surely did nothing: Stripe refused it as invalid. An `idempotency_error` tells of an
/// earlier request with the key, and a lock or a rate limit may pass, so they are not refusals.
fn surely_refused(status: StatusCode, body: &[u8]) -> bool {
    if !matches!(
        status,
        StatusCode::BAD_REQUEST | StatusCode::PAYMENT_REQUIRED | StatusCode::NOT_FOUND
    ) {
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
fn error_text(body: &[u8]) -> String {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return String::new();
    };
    let e = &v["error"];
    let parts: Vec<&str> = ["type", "code", "message"]
        .iter()
        .filter_map(|k| e.get(*k).and_then(Value::as_str))
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    format!(
        ": {}",
        parts.join(" ").chars().take(MAX_ERROR_CHARS).collect::<String>()
    )
}

fn str_at<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn order_of(v: &Value) -> Option<&str> {
    v.get("metadata")
        .and_then(|m| str_at(m, ORDER_KEY))
        .filter(|s| !s.is_empty())
}

fn refund_id_of(v: &Value) -> Option<&str> {
    v.get("metadata")
        .and_then(|m| str_at(m, REFUND_KEY))
        .filter(|s| !s.is_empty())
}

fn id_of(v: &Value) -> Option<&str> {
    v.as_str().or_else(|| str_at(v, "id"))
}

fn currency(v: &Value) -> Result<String, ProviderError> {
    str_at(v, "currency")
        .map(str::to_ascii_uppercase)
        .ok_or_else(|| ProviderError::Rejected("stripe: an object without its currency".into()))
}

/// The JSON of a good answer, or the refusal it is.
fn answer(what: &str, status: StatusCode, body: &[u8]) -> Result<Value, ProviderError> {
    if status.is_success() {
        return serde_json::from_slice(body)
            .map_err(|_| ProviderError::Unavailable(format!("{what}: the answer is not JSON")));
    }
    let text = format!("{what}: HTTP {}{}", status.as_u16(), error_text(body));
    Err(if retryable(status) {
        ProviderError::Unavailable(text)
    } else {
        ProviderError::Rejected(text)
    })
}

fn session_made(session: &Value) -> Result<ProviderSession, ProviderError> {
    let (Some(id), Some(url)) = (str_at(session, "id"), str_at(session, "url")) else {
        return Err(malformed("checkout session: no id or url"));
    };
    Ok(ProviderSession {
        session_id: id.to_owned(),
        redirect_url: url.to_owned(),
    })
}

fn malformed(what: &str) -> ProviderError {
    ProviderError::Rejected(format!("stripe: malformed {what}"))
}

/// Checks `header` (`t=<secs>,v1=<hex>[,v1=...]`) over `<t>.<raw body>` with `key`: one `v1` must
/// match and `t` must lie within the tolerance of `now`.
pub(crate) fn verify_signature(key: &hmac::Key, header: &str, raw_body: &[u8], now: u64) -> Result<(), ProviderError> {
    let bad = || ProviderError::Rejected("bad webhook signature".into());
    let mut at = None;
    let mut tags = Vec::new();
    for part in header.split(',') {
        match part.trim().split_once('=') {
            Some(("t", v)) => at = v.parse::<u64>().ok(),
            Some(("v1", v)) => tags.extend(unhex(v)),
            _ => {}
        }
    }
    let Some(at) = at else {
        return Err(bad());
    };
    if tags.is_empty() || now.abs_diff(at) > SIGNATURE_TOLERANCE_SECS {
        return Err(bad());
    }
    let mut signed = at.to_string().into_bytes();
    signed.push(b'.');
    signed.extend_from_slice(raw_body);
    if tags.iter().any(|tag| hmac::verify(key, &signed, tag).is_ok()) {
        Ok(())
    } else {
        Err(bad())
    }
}

fn session_payment(session: &Value) -> Result<VerifiedPayment, ProviderError> {
    let order_id = order_of(session)
        .or_else(|| str_at(session, "client_reference_id"))
        .ok_or_else(|| malformed("checkout session: no order id"))?;
    let payment_ref = session
        .get("payment_intent")
        .and_then(id_of)
        .ok_or_else(|| malformed("checkout session: no payment intent"))?;
    Ok(VerifiedPayment {
        order_id: order_id.to_owned(),
        provider: STRIPE.to_owned(),
        payment_ref: payment_ref.to_owned(),
        amount: session
            .get("amount_total")
            .and_then(Value::as_i64)
            .ok_or_else(|| malformed("checkout session: no amount"))?,
        currency: currency(session)?,
        method: None,
        session_id: str_at(session, "id").map(str::to_owned),
    })
}

fn standing(refund: &Value) -> Result<RefundStanding, ProviderError> {
    match str_at(refund, "status") {
        Some("succeeded") => Ok(RefundStanding::Made),
        Some("pending" | "requires_action") => Ok(RefundStanding::Pending),
        Some(status @ ("failed" | "canceled")) => Ok(RefundStanding::Failed(match str_at(refund, "failure_reason") {
            Some(why) => format!("stripe: the refund is {status}: {why}"),
            None => format!("stripe: the refund is {status}"),
        })),
        other => Err(ProviderError::Unavailable(format!(
            "stripe: a refund with the unknown status {other:?}"
        ))),
    }
}

fn held_refund(refund: &Value) -> Result<ProviderRefund, ProviderError> {
    Ok(ProviderRefund {
        refund_id: refund_id_of(refund).map(str::to_owned),
        provider_ref: str_at(refund, "id")
            .ok_or_else(|| malformed("refund: no id"))?
            .to_owned(),
        payment_ref: refund
            .get("payment_intent")
            .and_then(id_of)
            .ok_or_else(|| malformed("refund: no payment intent"))?
            .to_owned(),
        amount: refund
            .get("amount")
            .and_then(Value::as_i64)
            .ok_or_else(|| malformed("refund: no amount"))?,
        currency: currency(refund)?,
        standing: standing(refund)?,
    })
}

/// The store fact of one verified Stripe event; `None` for an event the store does not act on.
/// A reversal whose object carries no order id has an empty `order_id`: the ingress finds the
/// order by its payment.
pub(crate) fn event_fact(event: &Value) -> Result<Option<ProviderFact>, ProviderError> {
    let kind = str_at(event, "type").ok_or_else(|| malformed("event: no type"))?;
    let object = &event["data"]["object"];
    let ours = order_of(object)
        .or_else(|| str_at(object, "client_reference_id"))
        .is_some();
    Ok(match kind {
        "checkout.session.completed" if ours && str_at(object, "payment_status") == Some("paid") => {
            Some(ProviderFact::Paid(session_payment(object)?))
        }
        "checkout.session.async_payment_succeeded" if ours => Some(ProviderFact::Paid(session_payment(object)?)),
        "charge.refunded" if object.get("refunded").and_then(Value::as_bool) == Some(true) => {
            let Some(payment_ref) = object.get("payment_intent").and_then(id_of) else {
                return Ok(None);
            };
            Some(ProviderFact::Reversed(VerifiedReversal {
                order_id: order_of(object).unwrap_or_default().to_owned(),
                provider: STRIPE.to_owned(),
                payment_ref: payment_ref.to_owned(),
                reversal_ref: str_at(object, "id")
                    .ok_or_else(|| malformed("charge: no id"))?
                    .to_owned(),
                reason: RefundReason::Refund,
            }))
        }
        // Without the store's id it is a refund of a whole payment or one made outside the store: `charge.refunded`
        // tells of those. The store asks for its own by a payment, so one without it is foreign too.
        "refund.created" | "refund.updated" | "refund.failed" | "charge.refund.updated"
            if refund_id_of(object).is_some() && object.get("payment_intent").and_then(id_of).is_some() =>
        {
            Some(ProviderFact::Refund(held_refund(object)?))
        }
        "charge.dispute.created" => {
            let Some(payment_ref) = object.get("payment_intent").and_then(id_of) else {
                return Ok(None);
            };
            Some(ProviderFact::Reversed(VerifiedReversal {
                order_id: order_of(object).unwrap_or_default().to_owned(),
                provider: STRIPE.to_owned(),
                payment_ref: payment_ref.to_owned(),
                reversal_ref: str_at(object, "id")
                    .ok_or_else(|| malformed("dispute: no id"))?
                    .to_owned(),
                reason: RefundReason::Chargeback,
            }))
        }
        _ => None,
    })
}

/// How the session `session_id` of the order stands by its own fields.
fn state_of(session: &Value, order_id: &str, session_id: &str) -> SessionState {
    let of_order = order_of(session).or_else(|| str_at(session, "client_reference_id"));
    if str_at(session, "id") != Some(session_id) || of_order != Some(order_id) {
        return SessionState::Unknown("stripe: the answer is about another session".into());
    }
    let paid = str_at(session, "payment_status") == Some("paid");
    match str_at(session, "status") {
        _ if paid => SessionState::Paid,
        Some("expired") => SessionState::Expired,
        Some("open") => SessionState::Open,
        other => SessionState::Unknown(format!("stripe: an unpaid session with the status {other:?}")),
    }
}

/// What one PaymentIntent says about its payment.
enum IntentAnswer {
    Paid(VerifiedPayment),
    Refunded(VerifiedReversal),
    Disputed { order_id: String, payment_ref: String },
    Open,
    Closed,
}

fn intent_answer(intent: &Value, order_id: &str) -> Result<IntentAnswer, ProviderError> {
    let Some(payment_ref) = str_at(intent, "id") else {
        return Ok(IntentAnswer::Closed);
    };
    if order_of(intent).is_some_and(|o| o != order_id) {
        return Ok(IntentAnswer::Closed);
    }
    match str_at(intent, "status") {
        Some("succeeded") => {}
        Some("processing" | "requires_action" | "requires_confirmation" | "requires_capture") => {
            return Ok(IntentAnswer::Open)
        }
        _ => return Ok(IntentAnswer::Closed),
    }
    let charge = &intent["latest_charge"];
    if charge.get("disputed").and_then(Value::as_bool) == Some(true) {
        return Ok(IntentAnswer::Disputed {
            order_id: order_id.to_owned(),
            payment_ref: payment_ref.to_owned(),
        });
    }
    if charge.get("refunded").and_then(Value::as_bool) == Some(true) {
        return Ok(IntentAnswer::Refunded(VerifiedReversal {
            order_id: order_id.to_owned(),
            provider: STRIPE.to_owned(),
            payment_ref: payment_ref.to_owned(),
            reversal_ref: str_at(charge, "id")
                .ok_or_else(|| malformed("charge: no id"))?
                .to_owned(),
            reason: RefundReason::Refund,
        }));
    }
    Ok(IntentAnswer::Paid(VerifiedPayment {
        order_id: order_id.to_owned(),
        provider: STRIPE.to_owned(),
        payment_ref: payment_ref.to_owned(),
        amount: intent
            .get("amount_received")
            .and_then(Value::as_i64)
            .ok_or_else(|| malformed("payment intent: no amount received"))?,
        currency: currency(intent)?,
        method: methods::paid_method(intent),
        session_id: None,
    }))
}

impl Default for StripeProvider {
    fn default() -> StripeProvider {
        StripeProvider::new()
    }
}

impl StripeProvider {
    /// The provider for `https://api.stripe.com`, with no keys yet.
    pub fn new() -> StripeProvider {
        StripeProvider {
            guard: Guard::new(Allowlist::default()),
            base: Url::parse(API_BASE).expect("the Stripe API base parses"),
            root: None,
            api_key: RwLock::new(None),
            webhook: RwLock::new(None),
        }
    }

    /// A provider that sends to `base` (https), trusting `root`: tests point it at a local double.
    pub fn with_endpoint(base: Url, allowlist: Allowlist, root: Option<Certificate>) -> StripeProvider {
        StripeProvider {
            guard: Guard::new(allowlist),
            base,
            root,
            ..StripeProvider::new()
        }
    }

    pub fn set_api_key(&self, key: &str) {
        *self.api_key.write().unwrap_or_else(|e| e.into_inner()) = Some(key.to_owned());
    }

    pub fn set_webhook_secret(&self, secret: &[u8]) {
        *self.webhook.write().unwrap_or_else(|e| e.into_inner()) = Some(hmac::Key::new(hmac::HMAC_SHA256, secret));
    }

    pub fn is_keyed(&self) -> bool {
        self.api_key.read().is_ok_and(|k| k.is_some()) && self.webhook_key().is_some()
    }

    fn webhook_key(&self) -> Option<hmac::Key> {
        self.webhook.read().ok().and_then(|k| k.clone())
    }

    /// Sends one request and reads its answer, whatever its status.
    async fn exchange(
        &self,
        what: &str,
        method: Method,
        path: &str,
        params: &[(&str, String)],
        idempotency_key: Option<&str>,
        version: Option<&'static str>,
    ) -> Result<(StatusCode, Vec<u8>), ProviderError> {
        let Some(key) = self.api_key.read().ok().and_then(|k| k.clone()) else {
            return Err(ProviderError::Unavailable("stripe: no secret key is set".into()));
        };
        let mut url = self
            .base
            .join(path)
            .map_err(|_| ProviderError::Rejected(format!("{what}: not a valid path")))?;
        let encoded = form(params);
        if method == Method::GET && !encoded.is_empty() {
            url.set_query(Some(&encoded));
        }
        let target = self
            .guard
            .validate(url.as_str(), SchemePolicy::HttpsOnly)
            .await
            .map_err(|e| ProviderError::Unavailable(format!("{what}: {e}")))?;
        let mut builder = ClientBuilder::new(target).timeout(CALL_TIMEOUT);
        if let Some(root) = &self.root {
            builder = builder.add_root_certificate(root.clone());
        }
        let client = builder
            .build()
            .map_err(|_| ProviderError::Unavailable(format!("{what}: the HTTP client could not be built")))?;
        let mut auth = HeaderValue::try_from(format!("Bearer {key}")).map_err(|_| {
            ProviderError::Unavailable("stripe: the stored secret key is not a valid header value".into())
        })?;
        auth.set_sensitive(true);
        let mut request = client
            .request(method.clone(), &url)
            .ok_or_else(|| ProviderError::Rejected(format!("{what}: the URL left the validated origin")))?
            .header(AUTHORIZATION, auth);
        if method == Method::POST {
            request = request
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(encoded);
        }
        if let Some(idem) = idempotency_key {
            request = request.header("Idempotency-Key", idem);
        }
        if let Some(version) = version {
            request = request.header("Stripe-Version", version);
        }
        let mut response = client.send(request).await.map_err(|e| {
            let why = if e.is_timeout() {
                "the request timed out"
            } else if e.is_connect() {
                "the connection failed"
            } else {
                "the request failed"
            };
            ProviderError::Unavailable(format!("{what}: {why}"))
        })?;
        let status = response.status();
        let body = read_capped(&mut response, MAX_BODY_BYTES)
            .await
            .map_err(|e| ProviderError::Unavailable(format!("{what}: {e}")))?;
        Ok((status, body))
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        params: &[(&str, String)],
        idempotency_key: Option<&str>,
    ) -> Result<Value, ProviderError> {
        let what = format!("stripe {method} {path}");
        let (status, body) = self
            .exchange(&what, method, path, params, idempotency_key, None)
            .await?;
        answer(&what, status, &body)
    }

    /// The order's Checkout Sessions created in the last `SESSION_WINDOW_SECS`, with their
    /// PaymentIntent and its latest charge expanded; Stripe lists sessions by no metadata, so
    /// the page is filtered here.
    async fn sessions(&self, order_id: &str, status: Option<&str>) -> Result<Vec<Value>, ProviderError> {
        let since = now_secs().saturating_sub(SESSION_WINDOW_SECS);
        let mut found = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut params = vec![
                ("created[gte]", since.to_string()),
                ("limit", PAGE_LIMIT.to_string()),
                ("expand[]", "data.payment_intent.latest_charge".to_owned()),
            ];
            if let Some(status) = status {
                params.push(("status", status.to_owned()));
            }
            if let Some(after) = &after {
                params.push(("starting_after", after.clone()));
            }
            let page = self.call(Method::GET, "v1/checkout/sessions", &params, None).await?;
            let data = page["data"].as_array().ok_or_else(|| malformed("session list"))?;
            found.extend(data.iter().filter(|s| order_of(s) == Some(order_id)).cloned());
            after = data.last().and_then(|s| str_at(s, "id")).map(str::to_owned);
            if page.get("has_more").and_then(Value::as_bool) != Some(true) || after.is_none() {
                return Ok(found);
            }
        }
        Err(ProviderError::Unavailable(format!(
            "stripe: more than {} sessions in the listing window",
            PAGE_LIMIT * MAX_PAGES
        )))
    }

    /// Every refund of the payment as Stripe lists it, whoever made it; an error unless the list is surely whole.
    async fn refunds_of(&self, payment_ref: &str) -> Result<Vec<Value>, ProviderError> {
        let mut found: Vec<Value> = Vec::new();
        for _ in 0..MAX_PAGES {
            let mut params = vec![
                ("payment_intent", payment_ref.to_owned()),
                ("limit", PAGE_LIMIT.to_string()),
            ];
            if let Some(last) = found.last() {
                let after = str_at(last, "id").ok_or_else(|| malformed("refund: no id"))?;
                params.push(("starting_after", after.to_owned()));
            }
            let page = self.call(Method::GET, "v1/refunds", &params, None).await?;
            let data = page["data"].as_array().ok_or_else(|| malformed("refund list"))?;
            // Without its metadata a refund cannot be told from the store's own.
            if data
                .iter()
                .any(|r| !matches!(r.get("metadata"), Some(Value::Object(_) | Value::Null)))
            {
                return Err(malformed("refund: no metadata"));
            }
            found.extend(data.iter().cloned());
            match page.get("has_more").and_then(Value::as_bool) {
                Some(false) if found.is_empty() => {
                    // An empty list says nothing when the key is of an account without this payment.
                    let path = format!("v1/payment_intents/{}", encode(payment_ref));
                    let intent = self.call(Method::GET, &path, &[], None).await?;
                    if str_at(&intent, "id") != Some(payment_ref) {
                        return Err(malformed("payment intent: another id"));
                    }
                    return Ok(found);
                }
                Some(false) => return Ok(found),
                Some(true) if !data.is_empty() => {}
                _ => return Err(malformed("refund list: no word on more")),
            }
        }
        Err(ProviderError::Unavailable(format!(
            "stripe: more than {} refunds of {payment_ref}",
            PAGE_LIMIT * MAX_PAGES
        )))
    }

    async fn dispute_id(&self, payment_ref: &str) -> Result<String, ProviderError> {
        let page = self
            .call(
                Method::GET,
                "v1/disputes",
                &[("payment_intent", payment_ref.to_owned()), ("limit", "1".to_owned())],
                None,
            )
            .await?;
        page["data"]
            .get(0)
            .and_then(|d| str_at(d, "id"))
            .map(str::to_owned)
            .ok_or_else(|| {
                ProviderError::Unavailable(format!("stripe: the dispute of {payment_ref} is not listed yet"))
            })
    }

    async fn resolve(&self, answer: IntentAnswer) -> Result<Option<PaymentStatus>, ProviderError> {
        Ok(match answer {
            IntentAnswer::Paid(p) => Some(PaymentStatus::Paid(p)),
            IntentAnswer::Refunded(r) => Some(PaymentStatus::Reversed(r)),
            IntentAnswer::Disputed { order_id, payment_ref } => Some(PaymentStatus::Reversed(VerifiedReversal {
                reversal_ref: self.dispute_id(&payment_ref).await?,
                order_id,
                provider: STRIPE.to_owned(),
                payment_ref,
                reason: RefundReason::Chargeback,
            })),
            IntentAnswer::Open => Some(PaymentStatus::Open),
            IntentAnswer::Closed => None,
        })
    }

    /// How one session stands, its PaymentIntent and the latest charge expanded.
    async fn session_standing(&self, session: &Value, order_id: &str) -> Result<PaymentStatus, ProviderError> {
        let here = match session.get("payment_intent").filter(|pi| pi.is_object()) {
            Some(intent) => self.resolve(intent_answer(intent, order_id)?).await?,
            None => None,
        };
        Ok(match here {
            Some(PaymentStatus::Paid(paid)) => PaymentStatus::Paid(VerifiedPayment {
                session_id: str_at(session, "id").map(str::to_owned),
                ..paid
            }),
            Some(answer) => answer,
            // Open until Stripe itself says otherwise: our clock past expires_at is not a close.
            None if str_at(session, "status") == Some("open") => PaymentStatus::Open,
            None => PaymentStatus::Expired,
        })
    }
}

#[async_trait]
impl PaymentProvider for StripeProvider {
    fn name(&self) -> &str {
        STRIPE
    }

    fn methods(&self) -> &'static [PayMethod] {
        &[PayMethod::Card, PayMethod::Blik]
    }

    async fn method_used(&self, payment_ref: &str) -> Option<PayMethod> {
        self.method_of_payment(payment_ref).await
    }

    async fn create_checkout(
        &self,
        order: &CheckoutOrder,
        expires_at: SystemTime,
    ) -> Result<ProviderSession, ProviderError> {
        let expires = expires_at
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ProviderError::Rejected("expiry before the epoch".into()))?
            .as_secs();
        let Some(return_url) = &order.return_url else {
            return Err(ProviderError::Rejected(
                "stripe checkout needs a return_url for its success and cancel pages".into(),
            ));
        };
        let params = vec![
            ("mode", "payment".to_owned()),
            (
                "line_items[0][price_data][currency]",
                order.currency.to_ascii_lowercase(),
            ),
            ("line_items[0][price_data][unit_amount]", order.total.to_string()),
            (
                "line_items[0][price_data][product_data][name]",
                format!("Order {}", order.order_id),
            ),
            ("line_items[0][quantity]", "1".to_owned()),
            ("success_url", return_url.clone()),
            ("cancel_url", return_url.clone()),
            ("expires_at", expires.to_string()),
            ("client_reference_id", order.order_id.clone()),
            ("metadata[order_id]", order.order_id.clone()),
            ("payment_intent_data[metadata][order_id]", order.order_id.clone()),
        ];
        // One key per order and expiry: a retry of the same begin payment gets the same session.
        let idem = format!("checkout-{}-{expires}", order.order_id);
        if let Some(method) = order.method {
            return self.create_for_method(order, method, params, &idem).await;
        }
        session_made(&self.call(Method::POST, CREATE_PATH, &params, Some(&idem)).await?)
    }

    async fn expire_checkout(&self, session_id: &str) -> Result<(), ProviderError> {
        let path = format!("v1/checkout/sessions/{}/expire", encode(session_id));
        match self.call(Method::POST, &path, &[], None).await {
            Ok(_) => Ok(()),
            Err(ProviderError::Rejected(why)) => {
                // Stripe refuses to expire a session that is no longer open, which is the goal.
                let path = format!("v1/checkout/sessions/{}", encode(session_id));
                let session = self.call(Method::GET, &path, &[], None).await?;
                if str_at(&session, "status") == Some("open") {
                    Err(ProviderError::Rejected(why))
                } else {
                    Ok(())
                }
            }
            Err(e) => Err(e),
        }
    }

    fn verify_webhook(
        &self,
        headers: &[(String, String)],
        raw_body: &[u8],
    ) -> Result<Option<VerifiedEvent>, ProviderError> {
        let bad = || ProviderError::Rejected("bad webhook signature".into());
        let key = self.webhook_key().ok_or_else(bad)?;
        let header = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(SIGNATURE_HEADER))
            .map(|(_, v)| v.as_str())
            .ok_or_else(bad)?;
        // The signature is checked over the raw bytes before anything parses the body.
        verify_signature(&key, header, raw_body, now_secs())?;
        let event: Value = serde_json::from_slice(raw_body)
            .map_err(|e| ProviderError::Rejected(format!("malformed webhook body: {e}")))?;
        let event_id = str_at(&event, "id")
            .ok_or_else(|| malformed("event: no id"))?
            .to_owned();
        let for_method = methods::is_for_method(&event["data"]["object"]);
        Ok(event_fact(&event)?.map(|fact| VerifiedEvent {
            event_id,
            method_untold: for_method && matches!(fact, ProviderFact::Paid(_)),
            fact,
        }))
    }

    async fn refund(&self, request: &RefundRequest) -> Result<String, ProviderError> {
        let path = format!("v1/payment_intents/{}", encode(&request.payment_ref));
        let intent = self.call(Method::GET, &path, &[], None).await?;
        if str_at(&intent, "currency").map(str::to_ascii_uppercase).as_deref() != Some(request.currency.as_str()) {
            return Err(ProviderError::Rejected(format!(
                "the payment {} is not in {}",
                request.payment_ref, request.currency
            )));
        }
        let params = [
            ("payment_intent", request.payment_ref.clone()),
            ("amount", request.amount.to_string()),
            ("metadata[order_id]", request.order_id.clone()),
        ];
        let refund = self
            .call(Method::POST, "v1/refunds", &params, Some(&request.idempotency_key))
            .await?;
        match (str_at(&refund, "id"), str_at(&refund, "status")) {
            (_, Some(status @ ("failed" | "canceled"))) => {
                Err(ProviderError::Rejected(format!("stripe: the refund is {status}")))
            }
            (Some(id), _) => Ok(id.to_owned()),
            (None, _) => Err(malformed("refund: no id")),
        }
    }

    /// Stripe forgets an idempotency key after a day, so a repeat is safe only after `find_refund` found none.
    async fn refund_part(&self, request: &RefundRequest) -> Result<ProviderRefund, PartRefusal> {
        let path = format!("v1/payment_intents/{}", encode(&request.payment_ref));
        let intent = match self.call(Method::GET, &path, &[], None).await {
            Ok(intent) => intent,
            // No refund was sent yet.
            Err(ProviderError::Rejected(m)) => return Err(PartRefusal::Refused(m)),
            Err(ProviderError::Unavailable(m)) => return Err(PartRefusal::Unclear(m)),
        };
        let unclear = |e: ProviderError| PartRefusal::Unclear(e.to_string());
        if currency(&intent).map_err(unclear)? != request.currency {
            return Err(PartRefusal::Refused(format!(
                "the payment {} is not in {}",
                request.payment_ref, request.currency
            )));
        }
        let params = [
            ("payment_intent", request.payment_ref.clone()),
            ("amount", request.amount.to_string()),
            ("metadata[order_id]", request.order_id.clone()),
            ("metadata[refund_id]", request.idempotency_key.clone()),
        ];
        let what = "stripe POST v1/refunds";
        let (status, body) = self
            .exchange(
                what,
                Method::POST,
                "v1/refunds",
                &params,
                Some(&request.idempotency_key),
                None,
            )
            .await
            .map_err(unclear)?;
        if !status.is_success() {
            let text = format!("{what}: HTTP {}{}", status.as_u16(), error_text(&body));
            return Err(if surely_refused(status, &body) {
                PartRefusal::Refused(text)
            } else {
                PartRefusal::Unclear(text)
            });
        }
        let refund: Value = serde_json::from_slice(&body)
            .map_err(|_| PartRefusal::Unclear(format!("{what}: the answer is not JSON")))?;
        let held = held_refund(&refund).map_err(unclear)?;
        if held.refund_id.as_ref() != Some(&request.idempotency_key) {
            return Err(PartRefusal::Unclear(format!(
                "{what}: the answer is about another refund"
            )));
        }
        Ok(held)
    }

    async fn find_refund(&self, query: &RefundQuery) -> Result<Option<ProviderRefund>, ProviderError> {
        let mut ours = Vec::new();
        for refund in self.refunds_of(&query.payment_ref).await? {
            if refund_id_of(&refund) == Some(&query.refund_id) {
                ours.push(held_refund(&refund)?);
            }
        }
        made_once(ours.iter()).map_err(ProviderError::Unavailable)?;
        let at = ours.iter().position(ProviderRefund::stands).unwrap_or(0);
        Ok(ours.into_iter().nth(at))
    }

    async fn list_refunds(&self, payment_ref: &str) -> Result<Vec<ProviderRefund>, ProviderError> {
        let refunds = self.refunds_of(payment_ref).await?;
        refunds.iter().map(held_refund).collect()
    }

    async fn status(&self, query: &StatusQuery) -> Result<PaymentStatus, ProviderError> {
        if let Some(payment_ref) = &query.payment_ref {
            let path = format!("v1/payment_intents/{}", encode(payment_ref));
            let intent = match self
                .call(Method::GET, &path, &[("expand[]", "latest_charge".to_owned())], None)
                .await
            {
                Ok(intent) => intent,
                Err(ProviderError::Rejected(_)) => return Ok(PaymentStatus::Expired),
                Err(e) => return Err(e),
            };
            let answer = intent_answer(&intent, &query.order_id)?;
            return Ok(self.resolve(answer).await?.unwrap_or(PaymentStatus::Expired));
        }
        let mut answer = PaymentStatus::Expired;
        for session in self.sessions(&query.order_id, None).await? {
            match self.session_standing(&session, &query.order_id).await? {
                PaymentStatus::Paid(p) => return Ok(PaymentStatus::Paid(p)),
                PaymentStatus::Reversed(r) if !matches!(answer, PaymentStatus::Reversed(_)) => {
                    answer = PaymentStatus::Reversed(r);
                }
                PaymentStatus::Open if answer == PaymentStatus::Expired => answer = PaymentStatus::Open,
                _ => {}
            }
        }
        Ok(answer)
    }

    async fn session_status(&self, order_id: &str, session_id: &str) -> Result<PaymentStatus, ProviderError> {
        let path = format!("v1/checkout/sessions/{}", encode(session_id));
        let expand = [("expand[]", "payment_intent.latest_charge".to_owned())];
        match self.call(Method::GET, &path, &expand, None).await {
            Ok(session) => self.session_standing(&session, order_id).await,
            Err(ProviderError::Rejected(_)) => Ok(PaymentStatus::Expired),
            Err(e) => Err(e),
        }
    }

    async fn session_state(&self, order_id: &str, session_id: &str) -> SessionState {
        let path = format!("v1/checkout/sessions/{}", encode(session_id));
        match self.call(Method::GET, &path, &[], None).await {
            Ok(session) => state_of(&session, order_id, session_id),
            Err(e) => SessionState::Unknown(e.to_string()),
        }
    }

    async fn open_checkouts(&self, order_id: &str) -> Result<Option<Vec<String>>, ProviderError> {
        let ids = self
            .sessions(order_id, Some("open"))
            .await?
            .iter()
            .filter_map(|s| str_at(s, "id").map(str::to_owned))
            .collect();
        Ok(Some(ids))
    }
}

#[cfg(test)]
#[path = "stripe_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "stripe_methods_tests.rs"]
mod methods_tests;

#[cfg(test)]
#[path = "stripe_refund_tests.rs"]
mod refund_tests;

#[cfg(test)]
#[path = "stripe_returned_tests.rs"]
mod returned_tests;
