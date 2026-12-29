//! Requests to Stripe's API and what their answers mean, before anybody asks what they are about.
//!
//! Every call validates the host through the outbound guard and connects to the validated address. The text of an error
//! has Stripe's type, code and parameter and never its message, which can repeat a part of the key or of the request.

use std::sync::Arc;
use std::time::Duration;

use outbound::{read_capped, Allowlist, ClientBuilder, Guard, SchemePolicy};
use reqwest::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Certificate, Method, Url};
use serde_json::Value;
use stripewire::{form, str_at, surely_refused};

use crate::border::{NoPayouts, PayoutTrouble, ProviderError};

/// The version every request but two ([`PAY_PAGE_VERSION`], [`PAYOUT_LINES_VERSION`]) names, so a change of the account's own version changes nothing here. A later one needs its
/// changes read first: the newest name the kinds of payment of a page in another parameter.
pub(crate) const API_VERSION: &str = "2024-10-28.acacia";

/// The first version in which a page can be kept from asking for another currency than ours. Only the request that opens a
/// payment page names it; Stripe calls everything between the two versions additions.
pub(crate) const PAY_PAGE_VERSION: &str = "2024-11-20.acacia";

/// The first version that tells for every movement of money which balance it touched, the one of a reserve included. Only the
/// list of what is in a payout names it. The versions in between changed nothing that is read of a charge, refund or dispute.
pub(crate) const PAYOUT_LINES_VERSION: &str = "2026-01-28.clover";

const CALL_LIMIT: Duration = Duration::from_secs(8);

const MAX_BODY_BYTES: usize = 1 << 20;

const PAGE_LIMIT: usize = 100;

/// Longer lists are not read to their end, and then nobody is told that something is not in them.
pub(crate) const MAX_PAGES: usize = 10;

/// Where Stripe is; the tests have a double of it.
#[derive(Clone)]
pub(crate) struct Endpoint {
    guard: Arc<Guard>,
    base: Url,
    root: Option<Certificate>,
}

impl Default for Endpoint {
    fn default() -> Endpoint {
        Endpoint {
            guard: Arc::new(Guard::new(Allowlist::default())),
            base: Url::parse("https://api.stripe.com/").expect("the address of Stripe parses"),
            root: None,
        }
    }
}

impl Endpoint {
    #[cfg(test)]
    pub(crate) fn of_double(base: &str, root: Certificate) -> Endpoint {
        Endpoint {
            guard: Arc::new(Guard::new(Allowlist::parse("127.0.0.1").unwrap())),
            base: Url::parse(base).unwrap(),
            root: Some(root),
        }
    }
}

/// Why a call brought nothing.
#[derive(Debug)]
pub(crate) struct Failed {
    /// 0 without an answer.
    pub status: u16,
    /// Stripe surely holds no object of the asked id.
    pub missing: bool,
    /// The PaymentIntent the error is about: a declined one was made all the same.
    pub payment: Option<Value>,
    pub error: ProviderError,
}

impl From<Failed> for ProviderError {
    fn from(failed: Failed) -> ProviderError {
        failed.error
    }
}

impl From<Failed> for NoPayouts {
    fn from(failed: Failed) -> NoPayouts {
        let told = NoPayouts::from(failed.error);
        let trouble = match failed.status {
            401 => PayoutTrouble::KeyRefused,
            403 => PayoutTrouble::NoRight,
            _ => told.trouble,
        };
        NoPayouts { trouble, ..told }
    }
}

pub(crate) struct Client {
    pub(crate) endpoint: Endpoint,
    pub(crate) key: String,
}

/// A word of Stripe's without anything a name or a parameter does not have.
fn word<'a>(error: &'a Value, key: &str) -> Option<&'a str> {
    let plain = |s: &&str| s.len() <= 80 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.[]".contains(&b));
    str_at(error, key).filter(plain)
}

fn refusal(what: &str, status: u16, body: &[u8], request_id: Option<&str>, keyed: bool) -> Failed {
    let mut answer: Value = serde_json::from_slice(body).unwrap_or_default();
    let payment = answer.pointer_mut("/error/payment_intent").map(Value::take);
    let error = &answer["error"];
    let mut text = format!("{what}: HTTP {status}");
    for part in ["type", "code", "param"].iter().filter_map(|key| word(error, key)) {
        text.push(' ');
        text.push_str(part);
    }
    if let Some(id) = request_id {
        text.push_str(&format!(" ({id})"));
    }
    Failed {
        status,
        missing: status == 404 && word(error, "code") == Some("resource_missing"),
        payment: payment.filter(Value::is_object),
        error: match status {
            // Turned away before anything was done: a key that is no good or may not do this, too many requests, or an
            // object somebody else holds.
            401 | 403 | 429 => ProviderError::NotSent(text),
            _ if surely_refused(status, body) => ProviderError::Refused(text),
            // The first request with this key is still at work.
            _ if status == 409 || word(error, "code") == Some("idempotency_key_in_use") => ProviderError::Unclear(text),
            _ if keyed => ProviderError::Stuck(text),
            _ => ProviderError::Unclear(text),
        },
    }
}

impl Client {
    pub(crate) async fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, Failed> {
        self.call(Method::GET, path, params, None, API_VERSION).await
    }

    /// A page of the list at `path` of what belongs to `of`, the newest first, and the id the next one starts after:
    /// `None` only when Stripe says that this is the last.
    pub(crate) async fn page(
        &self,
        path: &str,
        of: (&str, &str),
        after: Option<String>,
    ) -> Result<(Vec<Value>, Option<String>), Failed> {
        let of = vec![(of.0, of.1.to_owned())];
        self.page_in(API_VERSION, path, of, PAGE_LIMIT, after).await
    }

    /// As [`Client::page`], in another version of the API and with `limit` objects a page.
    pub(crate) async fn page_in(
        &self,
        version: &'static str,
        path: &str,
        mut params: Vec<(&str, String)>,
        limit: usize,
        after: Option<String>,
    ) -> Result<(Vec<Value>, Option<String>), Failed> {
        let unread = |why: &str| Failed {
            status: 0,
            missing: false,
            payment: None,
            error: ProviderError::Unclear(format!("stripe GET {path}: {why}")),
        };
        params.push(("limit", limit.to_string()));
        params.extend(after.map(|id| ("starting_after", id)));
        let mut page = self.call(Method::GET, path, &params, None, version).await?;
        let Value::Array(listed) = page["data"].take() else {
            return Err(unread("a list without its data"));
        };
        let last = listed.last().and_then(|object| str_at(object, "id"));
        let next = match (page["has_more"].as_bool(), last) {
            (Some(false), _) => None,
            (Some(true), Some(last)) => Some(last.to_owned()),
            _ => return Err(unread("a list that does not tell whether it goes on")),
        };
        Ok((listed, next))
    }

    pub(crate) async fn delete(&self, path: &str) -> Result<Value, Failed> {
        self.call(Method::DELETE, path, &[], None, API_VERSION).await
    }

    /// Stripe answers a repeat under the same `key` as it answered the first, for a day, a 500 included. So under a key
    /// only a request without an answer is worth repeating (`Unclear`); an answered 5xx is `Stuck`. That does not say
    /// that nothing was made: a charge or refund with such an answer is looked up by its mark before it is told as not
    /// made or sent under another key. Without a key a repeat is looked at anew.
    pub(crate) async fn post(
        &self,
        path: &str,
        params: &[(&str, String)],
        key: Option<String>,
    ) -> Result<Value, Failed> {
        self.post_in(API_VERSION, path, params, key).await
    }

    /// As [`Client::post`], in another version of the API.
    pub(crate) async fn post_in(
        &self,
        version: &'static str,
        path: &str,
        params: &[(&str, String)],
        key: Option<String>,
    ) -> Result<Value, Failed> {
        self.call(Method::POST, path, params, key, version).await
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        params: &[(&str, String)],
        idempotency_key: Option<String>,
        version: &'static str,
    ) -> Result<Value, Failed> {
        let what = format!("stripe {method} {path}");
        let failed = |error| Failed {
            status: 0,
            missing: false,
            payment: None,
            error,
        };
        let not_sent = |why: &str| failed(ProviderError::NotSent(format!("{what}: {why}")));
        let unclear = |why: &str| failed(ProviderError::Unclear(format!("{what}: {why}")));
        let Endpoint { guard, base, root } = &self.endpoint;
        let mut url = base.join(path).map_err(|_| not_sent("not a valid path"))?;
        if method == Method::GET && !params.is_empty() {
            url.set_query(Some(&form(params)));
        }
        let target = tokio::time::timeout(CALL_LIMIT, guard.validate(url.as_str(), SchemePolicy::HttpsOnly))
            .await
            .map_err(|_| not_sent("its address was not found in time"))?
            .map_err(|e| not_sent(&e.to_string()))?;
        let mut builder = ClientBuilder::new(target).timeout(CALL_LIMIT);
        if let Some(root) = root {
            builder = builder.add_root_certificate(root.clone());
        }
        let client = builder.build().map_err(|_| not_sent("no HTTP client"))?;
        let mut auth = HeaderValue::try_from(format!("Bearer {}", self.key))
            .map_err(|_| not_sent("the stored key cannot be sent"))?;
        auth.set_sensitive(true);
        let mut request = client
            .request(method.clone(), &url)
            .ok_or_else(|| not_sent("the address left the validated one"))?
            .header(AUTHORIZATION, auth)
            .header("Stripe-Version", version);
        if method == Method::POST {
            request = request
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(form(params));
        }
        let keyed = idempotency_key.is_some();
        if let Some(key) = idempotency_key {
            request = request.header("Idempotency-Key", key);
        }
        let mut response = client.send(request).await.map_err(|e| match e.is_connect() {
            true => not_sent("no connection"),
            false => unclear("no answer"),
        })?;
        let status = response.status().as_u16();
        let request_id = response.headers().get("request-id").and_then(|id| id.to_str().ok());
        let request_id = request_id.map(str::to_owned);
        let body = read_capped(&mut response, MAX_BODY_BYTES)
            .await
            .map_err(|_| unclear("the answer broke off or is too long"))?;
        if !(200..300).contains(&status) {
            return Err(refusal(&what, status, &body, request_id.as_deref(), keyed));
        }
        serde_json::from_slice(&body).map_err(|_| match keyed {
            true => failed(ProviderError::Stuck(format!("{what}: the answer is not JSON"))),
            false => unclear("the answer is not JSON"),
        })
    }
}
