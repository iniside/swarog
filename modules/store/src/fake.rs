use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use opsapi::Error;
use ring::hmac;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use storeevents::RefundReason;

use crate::fake_parts::Switches;
use crate::method_change::SessionState;
use crate::orders::VerifiedPayment;
use crate::payment_methods::Method;
use crate::payments::{
    CheckoutOrder, PartRefusal, PaymentProvider, PaymentStatus, ProviderError, ProviderFact, ProviderRefund,
    ProviderSession, RefundQuery, RefundRequest, RefundStanding, SignedWebhook, StatusQuery, VerifiedEvent,
    VerifiedReversal, WebhookSink,
};
use crate::service::internal;

pub const FAKE: &str = "fake";

pub(crate) const SIGNATURE_HEADER: &str = "fake-signature";

const SIGNATURE_TOLERANCE_SECS: u64 = 300;

pub(crate) const PAYMENT_PREFIX: &str = "fp_";

/// The method a fake session is restricted to; a session without one has no row.
pub(crate) const FAKE_METHODS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.fake_session_methods (
	session_id text        CONSTRAINT fake_session_methods_pkey PRIMARY KEY,
	method     text        NOT NULL,
	created_at timestamptz NOT NULL DEFAULT now()
);
"#;

/// The method of the fake session `$id`, null for one without a restriction.
macro_rules! session_method {
    ($id:literal) => {
        concat!(
            "(SELECT sm.method FROM store.fake_session_methods sm WHERE sm.session_id = ",
            $id,
            ")"
        )
    };
}

pub(crate) use session_method;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FakeAction {
    Show,
    Pay,
}

/// What the hosted page answers: a page to render, or the session's return URL to send the
/// customer to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostedPage {
    Page(String),
    Return(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EventType {
    Paid,
    Refunded,
    Chargeback,
    RefundMade,
    RefundFailed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Payload {
    pub(crate) event_id: String,
    #[serde(rename = "type")]
    pub(crate) kind: EventType,
    pub(crate) order_id: String,
    pub(crate) payment_ref: String,
    pub(crate) amount: i64,
    pub(crate) currency: String,
    /// The provider's id of the reversal or the refund.
    #[serde(default)]
    pub(crate) reversal_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) refund_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) failure: Option<String>,
    /// How a `paid` payment was made, for a session restricted to a method.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) method: Option<String>,
}

/// A simulated hosted checkout: sessions live in `store.fake_sessions`, the hosted page marks
/// one paid, and every state change goes out as a webhook signed with HMAC-SHA256 over
/// `<unix seconds>.<body>`, in the `fake-signature` header as `t=<secs>,v1=<hex>`.
pub struct FakeProvider {
    pub(crate) pool: PgPool,
    pub(crate) switches: RwLock<Switches>,
    key: RwLock<Option<hmac::Key>>,
    base_url: String,
    sink: RwLock<Option<Arc<dyn WebhookSink>>>,
}

/// The id, the order, the amount, the currency, the state, whether it is in time, and the method.
pub(crate) type SessionRow = (String, String, i64, String, String, bool, Option<String>);

type HostedRow = (
    String,
    String,
    i64,
    String,
    String,
    bool,
    Option<String>,
    Option<String>,
);

const SESSIONS_BY_ORDER_SQL: &str = concat!(
    "SELECT s.id, s.order_id, s.amount, s.currency, s.state, s.expires_at > now(), ",
    session_method!("s.id"),
    " FROM store.fake_sessions s WHERE s.order_id = $1 ORDER BY s.created_at, s.id"
);

const OPEN_SESSION_SQL: &str = concat!(
    "SELECT s.id FROM store.fake_sessions s \
      WHERE s.order_id = $1 AND s.state = 'open' AND s.expires_at > now() AND s.amount = $3 AND ",
    session_method!("s.id"),
    " IS NOT DISTINCT FROM $2::text ORDER BY s.created_at, s.id LIMIT 1"
);

const INSERT_SESSION_SQL: &str = "\
WITH s AS ( \
  INSERT INTO store.fake_sessions (order_id, amount, currency, expires_at, return_url) \
  VALUES ($1, $2, $3, to_timestamp($4), $5) RETURNING id \
), m AS ( \
  INSERT INTO store.fake_session_methods (session_id, method) SELECT s.id, $6 FROM s WHERE $6::text IS NOT NULL \
) \
SELECT s.id FROM s";

const PAY_SESSION_SQL: &str = concat!(
    "UPDATE store.fake_sessions s SET state = 'paid', updated_at = now() \
      WHERE s.id = $1 AND s.state = 'open' AND s.expires_at > now() \
     RETURNING s.id, s.order_id, s.amount, s.currency, s.state, true, ",
    session_method!("s.id")
);

const CHARGE_BACK_SESSION_SQL: &str = concat!(
    "UPDATE store.fake_sessions s SET state = 'chargeback', updated_at = now() \
      WHERE s.id = $1 AND s.state IN ('paid', 'refunded') \
     RETURNING s.id, s.order_id, s.amount, s.currency, s.state, true, ",
    session_method!("s.id")
);

const REFUND_SESSION_SQL: &str = concat!(
    "UPDATE store.fake_sessions s SET state = 'refunded', updated_at = now() \
      WHERE s.id = $1 AND s.state = 'paid' AND s.amount = $2 AND s.currency = $3 \
        AND NOT EXISTS (SELECT 1 FROM store.fake_partial_refunds p \
                         WHERE p.session_id = s.id AND p.state <> 'failed') \
     RETURNING s.id, s.order_id, s.amount, s.currency, s.state, true, ",
    session_method!("s.id")
);

const SESSION_BY_ID_SQL: &str = concat!(
    "SELECT s.id, s.order_id, s.amount, s.currency, s.state, s.expires_at > now(), ",
    session_method!("s.id"),
    ", s.return_url FROM store.fake_sessions s WHERE s.id = $1"
);

const SESSION_OF_ORDER_SQL: &str = concat!(
    "SELECT s.id, s.order_id, s.amount, s.currency, s.state, s.expires_at > now(), ",
    session_method!("s.id"),
    " FROM store.fake_sessions s WHERE s.id = $1 AND s.order_id = $2"
);

const PAID_PAGE: &str = "<!doctype html><title>Fake checkout</title><p>Paid.</p>";

fn attr(s: &str) -> String {
    s.replace('&', "&amp;")
}

fn paid_page(return_url: Option<String>) -> HostedPage {
    match return_url {
        Some(url) => HostedPage::Return(url),
        None => HostedPage::Page(PAID_PAGE.to_owned()),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn unavailable(e: sqlx::Error) -> ProviderError {
    ProviderError::Unavailable(e.to_string())
}

fn session_standing(row: &SessionRow) -> PaymentStatus {
    match row.4.as_str() {
        "paid" => PaymentStatus::Paid(payment(row)),
        "refunded" => PaymentStatus::Reversed(reversal(row, RefundReason::Refund)),
        "chargeback" => PaymentStatus::Reversed(reversal(row, RefundReason::Chargeback)),
        "open" if row.5 => PaymentStatus::Open,
        _ => PaymentStatus::Expired,
    }
}

fn payment(row: &SessionRow) -> VerifiedPayment {
    VerifiedPayment {
        order_id: row.1.clone(),
        provider: FAKE.to_owned(),
        payment_ref: format!("{PAYMENT_PREFIX}{}", row.0),
        amount: row.2,
        currency: row.3.clone(),
        method: row.6.as_deref().and_then(Method::of_word),
        session_id: Some(row.0.clone()),
    }
}

pub(crate) fn reversal(row: &SessionRow, reason: RefundReason) -> VerifiedReversal {
    let prefix = match reason {
        RefundReason::Refund => "fr_",
        RefundReason::Chargeback => "fc_",
    };
    VerifiedReversal {
        order_id: row.1.clone(),
        provider: FAKE.to_owned(),
        payment_ref: format!("{PAYMENT_PREFIX}{}", row.0),
        reversal_ref: format!("{prefix}{}", row.0),
        reason,
    }
}

impl FakeProvider {
    pub fn new(pool: PgPool, secret: &[u8], base_url: impl Into<String>) -> FakeProvider {
        let fake = FakeProvider::unkeyed(pool, base_url);
        fake.set_secret(secret);
        fake
    }

    pub fn unkeyed(pool: PgPool, base_url: impl Into<String>) -> FakeProvider {
        FakeProvider {
            pool,
            switches: RwLock::new(Switches::default()),
            key: RwLock::new(None),
            base_url: base_url.into(),
            sink: RwLock::new(None),
        }
    }

    pub fn set_secret(&self, secret: &[u8]) {
        if let Ok(mut slot) = self.key.write() {
            *slot = Some(hmac::Key::new(hmac::HMAC_SHA256, secret));
        }
    }

    pub fn is_keyed(&self) -> bool {
        self.key().is_some()
    }

    fn key(&self) -> Option<hmac::Key> {
        self.key.read().ok().and_then(|k| k.clone())
    }

    pub fn set_sink(&self, sink: Arc<dyn WebhookSink>) {
        if let Ok(mut slot) = self.sink.write() {
            *slot = Some(sink);
        }
    }

    pub fn sign(&self, body: &[u8], at_secs: u64) -> Option<SignedWebhook> {
        let key = self.key()?;
        let mut signed = at_secs.to_string().into_bytes();
        signed.push(b'.');
        signed.extend_from_slice(body);
        let tag = hmac::sign(&key, &signed);
        Some(SignedWebhook {
            headers: vec![(
                SIGNATURE_HEADER.to_owned(),
                format!("t={at_secs},v1={}", hex(tag.as_ref())),
            )],
            body: body.to_vec(),
        })
    }

    /// The hosted page: `Show` renders the session, with a Cancel link back to its return URL
    /// when it has one and the method it is restricted to; `Pay` marks it paid, sends the signed `paid` webhook and returns the
    /// customer to the return URL. Paying a paid session again changes nothing.
    pub async fn hosted_page(&self, session_id: &str, action: FakeAction) -> Result<HostedPage, Error> {
        let row: Option<HostedRow> = sqlx::query_as(SESSION_BY_ID_SQL)
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let Some(row) = row else {
            return Err(Error::not_found("no such checkout session"));
        };
        let return_url = row.7;
        match (action, row.4.as_str(), row.5) {
            (FakeAction::Show, "open", true) => Ok(HostedPage::Page(format!(
                "<!doctype html><title>Fake checkout</title><p>Order {} - {} minor units {}</p>{}\
                 <form method=\"post\" action=\"{}/store/pay/fake/{}\"><button>Pay</button></form>{}",
                row.1,
                row.2,
                row.3,
                row.6
                    .map(|method| format!("<p>Method: {method}</p>"))
                    .unwrap_or_default(),
                self.base_url,
                row.0,
                return_url
                    .map(|url| format!("<p><a href=\"{}\">Cancel</a></p>", attr(&url)))
                    .unwrap_or_default()
            ))),
            (FakeAction::Pay, "open", true) => {
                if !self.is_keyed() {
                    return Err(Error::unavailable("the fake provider has no webhook secret"));
                }
                let paid: Option<SessionRow> = sqlx::query_as(PAY_SESSION_SQL)
                    .bind(session_id)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(internal)?;
                if let Some(paid) = paid {
                    self.send(&paid, EventType::Paid, None).await;
                }
                Ok(paid_page(return_url))
            }
            (_, "paid", _) => Ok(paid_page(return_url)),
            _ => Err(Error::conflict("the checkout session is closed")),
        }
    }

    /// Simulates the card holder's bank reversing a payment; sends the signed `chargeback` webhook.
    pub async fn chargeback(&self, payment_ref: &str) -> Result<SignedWebhook, Error> {
        if !self.is_keyed() {
            return Err(Error::unavailable("the fake provider has no webhook secret"));
        }
        let id = payment_ref.strip_prefix(PAYMENT_PREFIX).unwrap_or_default();
        let row: Option<SessionRow> = sqlx::query_as(CHARGE_BACK_SESSION_SQL)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let Some(row) = row else {
            return Err(Error::conflict("no paid payment to charge back"));
        };
        let reversal_ref = reversal(&row, RefundReason::Chargeback).reversal_ref;
        self.send(&row, EventType::Chargeback, Some(reversal_ref))
            .await
            .ok_or_else(|| Error::unavailable("the fake provider has no webhook secret"))
    }

    async fn send(&self, row: &SessionRow, kind: EventType, reversal_ref: Option<String>) -> Option<SignedWebhook> {
        let method = if kind == EventType::Paid { row.6.clone() } else { None };
        let payload = Payload {
            event_id: format!(
                "evt_{}_{}",
                match kind {
                    EventType::Paid => "paid",
                    EventType::Refunded => "refunded",
                    EventType::Chargeback => "chargeback",
                    EventType::RefundMade | EventType::RefundFailed => "refund",
                },
                row.0
            ),
            kind,
            order_id: row.1.clone(),
            payment_ref: format!("{PAYMENT_PREFIX}{}", row.0),
            amount: row.2,
            currency: row.3.clone(),
            reversal_ref,
            refund_id: None,
            failure: None,
            method,
        };
        self.dispatch(&payload).await
    }

    pub(crate) async fn dispatch(&self, payload: &Payload) -> Option<SignedWebhook> {
        let body = serde_json::to_vec(payload).unwrap_or_default();
        let Some(hook) = self.sign(&body, now_secs()) else {
            tracing::warn!("store: the fake provider has no webhook secret; its webhook was not sent");
            return None;
        };
        let sink = self.sink.read().ok().and_then(|s| s.clone());
        if let Some(sink) = sink {
            if let Err(e) = sink.deliver(FAKE, &hook).await {
                tracing::warn!(error = %e, "store: the fake provider's webhook was not accepted; status() reconciles it");
            }
        }
        Some(hook)
    }
}

#[async_trait]
impl PaymentProvider for FakeProvider {
    fn name(&self) -> &str {
        FAKE
    }

    fn methods(&self) -> &'static [Method] {
        &[Method::Card, Method::Blik]
    }

    async fn create_checkout(
        &self,
        order: &CheckoutOrder,
        expires_at: SystemTime,
    ) -> Result<ProviderSession, ProviderError> {
        let expires = expires_at
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ProviderError::Rejected("expiry before the epoch".into()))?
            .as_secs_f64();
        let method = order.method.map(Method::word);
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(&order.order_id)
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        let open: Option<String> = sqlx::query_scalar(OPEN_SESSION_SQL)
            .bind(&order.order_id)
            .bind(method)
            .bind(order.amount)
            .fetch_optional(&mut *tx)
            .await
            .map_err(unavailable)?;
        let id = match open {
            Some(id) => id,
            None => sqlx::query_scalar(INSERT_SESSION_SQL)
                .bind(&order.order_id)
                .bind(order.amount)
                .bind(&order.currency)
                .bind(expires)
                .bind(&order.return_url)
                .bind(method)
                .fetch_one(&mut *tx)
                .await
                .map_err(unavailable)?,
        };
        tx.commit().await.map_err(unavailable)?;
        Ok(ProviderSession {
            redirect_url: format!("{}/store/pay/fake/{id}", self.base_url),
            session_id: id,
        })
    }

    async fn expire_checkout(&self, session_id: &str) -> Result<(), ProviderError> {
        sqlx::query(
            "UPDATE store.fake_sessions SET state = 'expired', updated_at = now() WHERE id = $1 AND state = 'open'",
        )
        .bind(session_id)
        .execute(&self.pool)
        .await
        .map_err(unavailable)?;
        Ok(())
    }

    fn verify_webhook(
        &self,
        headers: &[(String, String)],
        raw_body: &[u8],
    ) -> Result<Option<VerifiedEvent>, ProviderError> {
        let bad = || ProviderError::Rejected("bad webhook signature".into());
        let key = self.key().ok_or_else(bad)?;
        let value = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(SIGNATURE_HEADER))
            .map(|(_, v)| v.as_str())
            .ok_or_else(bad)?;
        let mut at = None;
        let mut tag = None;
        for part in value.split(',') {
            match part.trim().split_once('=') {
                Some(("t", v)) => at = v.parse::<u64>().ok(),
                Some(("v1", v)) => tag = unhex(v),
                _ => {}
            }
        }
        let (Some(at), Some(tag)) = (at, tag) else {
            return Err(bad());
        };
        if now_secs().abs_diff(at) > SIGNATURE_TOLERANCE_SECS {
            return Err(bad());
        }
        let mut signed = at.to_string().into_bytes();
        signed.push(b'.');
        signed.extend_from_slice(raw_body);
        // The signature is checked over the raw bytes before anything parses the body.
        hmac::verify(&key, &signed, &tag).map_err(|_| bad())?;
        let p: Payload = serde_json::from_slice(raw_body)
            .map_err(|e| ProviderError::Rejected(format!("malformed webhook body: {e}")))?;
        let fact = match p.kind {
            EventType::Paid => ProviderFact::Paid(VerifiedPayment {
                order_id: p.order_id,
                provider: FAKE.to_owned(),
                session_id: p.payment_ref.strip_prefix(PAYMENT_PREFIX).map(str::to_owned),
                payment_ref: p.payment_ref,
                amount: p.amount,
                currency: p.currency,
                // A word this version does not know is no reason to refuse the payment.
                method: p.method.as_deref().and_then(Method::of_word),
            }),
            EventType::Refunded | EventType::Chargeback => ProviderFact::Reversed(VerifiedReversal {
                order_id: p.order_id,
                provider: FAKE.to_owned(),
                payment_ref: p.payment_ref,
                reversal_ref: p
                    .reversal_ref
                    .ok_or_else(|| ProviderError::Rejected("a reversal without its reference".into()))?,
                reason: if p.kind == EventType::Refunded {
                    RefundReason::Refund
                } else {
                    RefundReason::Chargeback
                },
            }),
            EventType::RefundMade | EventType::RefundFailed => ProviderFact::Refund(ProviderRefund {
                refund_id: p.refund_id,
                provider_ref: p
                    .reversal_ref
                    .ok_or_else(|| ProviderError::Rejected("a refund without its reference".into()))?,
                payment_ref: p.payment_ref,
                amount: p.amount,
                currency: p.currency,
                standing: if p.kind == EventType::RefundMade {
                    RefundStanding::Made
                } else {
                    RefundStanding::Failed(p.failure.unwrap_or_default())
                },
            }),
        };
        Ok(Some(VerifiedEvent {
            event_id: p.event_id,
            fact,
            method_untold: false,
            of_payments: false,
        }))
    }

    async fn refund(&self, request: &RefundRequest) -> Result<String, ProviderError> {
        let id = request.payment_ref.strip_prefix(PAYMENT_PREFIX).unwrap_or_default();
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(&request.idempotency_key)
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        let stored: Option<(Option<String>, Option<String>)> =
            sqlx::query_as("SELECT reversal_ref, rejected FROM store.fake_refunds WHERE idempotency_key = $1")
                .bind(&request.idempotency_key)
                .fetch_optional(&mut *tx)
                .await
                .map_err(unavailable)?;
        if let Some(answer) = stored {
            return match answer {
                (Some(reversal_ref), _) => Ok(reversal_ref),
                (None, rejected) => Err(ProviderError::Rejected(rejected.unwrap_or_default())),
            };
        }
        // A partial refund holds this lock too; the update is a statement after it and sees the parts it made.
        sqlx::query("SELECT 1 FROM store.fake_sessions WHERE id = $1 FOR UPDATE")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(unavailable)?;
        let refunded: Option<SessionRow> = sqlx::query_as(REFUND_SESSION_SQL)
            .bind(id)
            .bind(request.amount)
            .bind(&request.currency)
            .fetch_optional(&mut *tx)
            .await
            .map_err(unavailable)?;
        let answer = match &refunded {
            Some(row) => Ok(reversal(row, RefundReason::Refund).reversal_ref),
            None => {
                let state: Option<String> = sqlx::query_scalar("SELECT state FROM store.fake_sessions WHERE id = $1")
                    .bind(id)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(unavailable)?;
                Err(match state {
                    Some(state) => format!("the payment is {state}, or the amount is not what is left of it"),
                    None => "no such payment".to_owned(),
                })
            }
        };
        sqlx::query(
            "INSERT INTO store.fake_refunds (idempotency_key, session_id, reversal_ref, rejected) VALUES ($1, $2, $3, $4)",
        )
        .bind(&request.idempotency_key)
        .bind(id)
        .bind(answer.as_ref().ok())
        .bind(answer.as_ref().err())
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?;
        tx.commit().await.map_err(unavailable)?;
        let reversal_ref = answer.map_err(ProviderError::Rejected)?;
        if let Some(row) = refunded {
            self.send(&row, EventType::Refunded, Some(reversal_ref.clone())).await;
        }
        Ok(reversal_ref)
    }

    async fn refund_part(&self, request: &RefundRequest) -> Result<ProviderRefund, PartRefusal> {
        self.make_part(request).await
    }

    async fn find_refund(&self, query: &RefundQuery) -> Result<Option<ProviderRefund>, ProviderError> {
        self.part_of(query).await
    }

    async fn list_refunds(&self, payment_ref: &str) -> Result<Vec<ProviderRefund>, ProviderError> {
        self.parts_of(payment_ref).await
    }

    async fn status(&self, query: &StatusQuery) -> Result<PaymentStatus, ProviderError> {
        let rows: Vec<SessionRow> = sqlx::query_as(SESSIONS_BY_ORDER_SQL)
            .bind(&query.order_id)
            .fetch_all(&self.pool)
            .await
            .map_err(unavailable)?;
        let wanted = query
            .payment_ref
            .as_deref()
            .map(|r| r.strip_prefix(PAYMENT_PREFIX).unwrap_or_default());
        let mut answer = PaymentStatus::Expired;
        for row in rows.iter().filter(|row| wanted.is_none_or(|id| row.0 == id)) {
            match session_standing(row) {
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
        let row: Option<SessionRow> = sqlx::query_as(SESSION_OF_ORDER_SQL)
            .bind(session_id)
            .bind(order_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(unavailable)?;
        Ok(row.as_ref().map_or(PaymentStatus::Expired, session_standing))
    }

    async fn session_state(&self, order_id: &str, session_id: &str) -> SessionState {
        let row: Result<Option<SessionRow>, sqlx::Error> = sqlx::query_as(SESSION_OF_ORDER_SQL)
            .bind(session_id)
            .bind(order_id)
            .fetch_optional(&self.pool)
            .await;
        match row {
            Err(e) => SessionState::Unknown(e.to_string()),
            Ok(None) => SessionState::Unknown("the fake provider knows no such session of the order".into()),
            Ok(Some(row)) => match session_standing(&row) {
                PaymentStatus::Open => SessionState::Open,
                PaymentStatus::Expired => SessionState::Expired,
                PaymentStatus::Paid(_) | PaymentStatus::Reversed(_) => SessionState::Paid,
            },
        }
    }

    async fn open_checkouts(&self, order_id: &str) -> Result<Option<Vec<String>>, ProviderError> {
        let ids: Vec<String> =
            sqlx::query_scalar("SELECT id FROM store.fake_sessions WHERE order_id = $1 AND state = 'open'")
                .bind(order_id)
                .fetch_all(&self.pool)
                .await
                .map_err(unavailable)?;
        Ok(Some(ids))
    }
}
