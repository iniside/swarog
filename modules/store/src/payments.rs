use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use opsapi::{Error, Identity};
use storeapi::CheckoutSession;
use storeevents::RefundReason;

use crate::card_on_order::{card_changing, nothing_to_pay};
use crate::method_change::{
    ask_state, session_paid, session_still_open, session_unknown, Asked, SessionState, MARK_CLOSING_SQL,
    REPLACE_SESSION_SQL,
};
use crate::order_cards::BY_CARD;
use crate::orders::{VerifiedPayment, CHECKOUT_TTL};
use crate::payment_methods::Method;
use crate::recurring_charges::{being_charged, CHARGED};
use crate::service::{caller, internal, Service};
use crate::session_end::{MOVE_EXPIRY_SQL, SESSION_LIFE};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderError {
    Rejected(String),
    Unavailable(String),
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProviderError::Rejected(m) => write!(f, "rejected by the payment provider: {m}"),
            ProviderError::Unavailable(m) => write!(f, "payment provider unavailable: {m}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckoutOrder {
    pub order_id: String,
    pub currency: String,
    /// What the session is to take, in minor units: the total of the order, less what a gift card pays.
    pub amount: i64,
    pub return_url: Option<String>,
    /// The one method the session is to take; `None` leaves the provider's own offer.
    pub method: Option<Method>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderSession {
    pub session_id: String,
    pub redirect_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedReversal {
    pub order_id: String,
    pub provider: String,
    pub payment_ref: String,
    pub reversal_ref: String,
    pub reason: RefundReason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderFact {
    Paid(VerifiedPayment),
    Reversed(VerifiedReversal),
    Refund(ProviderRefund),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedEvent {
    pub event_id: String,
    pub fact: ProviderFact,
    /// A payment for a session opened for one method, when the event does not say how it was made: `method_used` does.
    pub method_untold: bool,
    /// The event itself says that its payment is one of the module `payments` and names no order.
    pub of_payments: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefundRequest {
    pub order_id: String,
    pub payment_ref: String,
    pub amount: i64,
    pub currency: String,
    pub idempotency_key: String,
}

/// How one refund stands at the provider. `Pending` was accepted and may still be made or fail; a refund that
/// was `Made` can still turn `Failed`, which is final.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefundStanding {
    Pending,
    Made,
    Failed(String),
}

/// One refund the provider holds. `refund_id` is the store's id it was asked for with, `None` for a refund the
/// store did not ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderRefund {
    pub refund_id: Option<String>,
    pub provider_ref: String,
    pub payment_ref: String,
    pub amount: i64,
    pub currency: String,
    pub standing: RefundStanding,
}

impl ProviderRefund {
    pub(crate) fn stands(&self) -> bool {
        !matches!(self.standing, RefundStanding::Failed(_))
    }
}

/// An error when two standing refunds carry one id of the store: the money moved twice, which an operator must see.
/// The caller passes only refunds with ids of the store.
pub(crate) fn made_once<'a>(ours: impl Iterator<Item = &'a ProviderRefund>) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for id in ours.filter(|r| r.stands()).filter_map(|r| r.refund_id.as_ref()) {
        if !seen.insert(id) {
            return Err(format!("the provider holds more than one refund under {id}"));
        }
    }
    Ok(())
}

/// Why a partial refund has no answer. `Refused` says that this one request moved no money and never will, and
/// nothing of an earlier request under the same id; everything else, a lost answer included, is `Unclear`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PartRefusal {
    Refused(String),
    Unclear(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefundQuery {
    pub refund_id: String,
    pub payment_ref: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusQuery {
    pub order_id: String,
    pub payment_ref: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaymentStatus {
    Open,
    Expired,
    Paid(VerifiedPayment),
    Reversed(VerifiedReversal),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedWebhook {
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[async_trait]
pub trait WebhookSink: Send + Sync {
    async fn deliver(&self, provider: &str, hook: &SignedWebhook) -> Result<(), Error>;
}

fn parts_unsupported(provider: &str) -> String {
    format!("{provider}: partial refunds are not supported yet")
}

/// One payment provider. `create_checkout` is idempotent per order id, method and amount while the order's session
/// there for that method, or for none, is open; it never answers one of another method or amount. `refund` is so per `idempotency_key`: a replay returns the first answer.
#[async_trait]
pub trait PaymentProvider: Send + Sync {
    fn name(&self) -> &str;

    /// The methods `create_checkout` can restrict a session to; it is asked for no other.
    fn methods(&self) -> &'static [Method] {
        &[]
    }

    /// How the payment was really made; `None` when the provider does not tell or gives no answer.
    async fn method_used(&self, _payment_ref: &str) -> Option<Method> {
        None
    }

    /// Whether the payment carries the mark of the module `payments` and names no order, so it is surely not the
    /// store's. Any doubt is an error.
    async fn is_of_payments(&self, _payment_ref: &str) -> Result<bool, ProviderError> {
        Ok(false)
    }

    async fn create_checkout(
        &self,
        order: &CheckoutOrder,
        expires_at: SystemTime,
    ) -> Result<ProviderSession, ProviderError>;

    async fn expire_checkout(&self, session_id: &str) -> Result<(), ProviderError>;

    /// `Ok(None)` for a verified event the store does not act on.
    fn verify_webhook(
        &self,
        headers: &[(String, String)],
        raw_body: &[u8],
    ) -> Result<Option<VerifiedEvent>, ProviderError>;

    async fn refund(&self, request: &RefundRequest) -> Result<String, ProviderError>;

    /// Whether an accepted refund is made and a refused one never was, so that nothing is asked before it or after; a repeat
    /// under one key has the same answer.
    fn refunds_at_once(&self) -> bool {
        false
    }

    /// Refunds part of a payment. `idempotency_key` is the store's id of the refund: the provider keeps it with
    /// the refund, and a repeat under it answers the refund it already holds. A refusal binds this request only:
    /// an earlier one under the same id whose answer was lost may still land after it, so a refused repeat does not
    /// say that the refund was not made.
    async fn refund_part(&self, _request: &RefundRequest) -> Result<ProviderRefund, PartRefusal> {
        Err(PartRefusal::Refused(parts_unsupported(self.name())))
    }

    /// The refund the provider holds under the store's id. `Ok(None)` only when it surely holds none; any doubt
    /// is an error.
    async fn find_refund(&self, _query: &RefundQuery) -> Result<Option<ProviderRefund>, ProviderError> {
        Err(ProviderError::Rejected(parts_unsupported(self.name())))
    }

    /// Every refund of the payment, whoever asked for it.
    async fn list_refunds(&self, _payment_ref: &str) -> Result<Vec<ProviderRefund>, ProviderError> {
        Err(ProviderError::Rejected(parts_unsupported(self.name())))
    }

    /// With `payment_ref` `None`, the order's combined answer over all its sessions at this
    /// provider: `Paid` when any session is paid, else `Reversed` when any was reversed, else
    /// `Open` when any is open; `Expired` only when none is open. With `Some(ref)`, the same
    /// rule over the one session behind that payment only, `Expired` when the order has none.
    async fn status(&self, query: &StatusQuery) -> Result<PaymentStatus, ProviderError>;

    /// The same answer over this one checkout session of the order; `Expired` when the provider does not know it.
    async fn session_status(&self, order_id: &str, session_id: &str) -> Result<PaymentStatus, ProviderError>;

    /// How the session stands, for a caller that replaces it only when it is surely closed: `Expired` only when the
    /// provider's session itself says so, `Unknown` for a refused call and a session the provider does not know.
    async fn session_state(&self, _order_id: &str, _session_id: &str) -> SessionState {
        SessionState::Unknown(format!("{}: does not tell how a session stands", self.name()))
    }

    /// The ids of the order's open checkout sessions; `Ok(None)` when the provider cannot list them.
    async fn open_checkouts(&self, _order_id: &str) -> Result<Option<Vec<String>>, ProviderError> {
        Ok(None)
    }
}

/// How long a taken-over provider's own `create_checkout` may still be running before reconciliation lists
/// the order's sessions there.
pub(crate) const TAKEOVER_GRACE: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(crate) struct Providers {
    by_name: BTreeMap<String, Arc<dyn PaymentProvider>>,
    /// Answer for payments another module made, by their reserved names, and are no providers a customer can pay at.
    internal: BTreeMap<String, Arc<dyn PaymentProvider>>,
}

impl Providers {
    fn add(&mut self, provider: Arc<dyn PaymentProvider>) -> Result<(), Error> {
        let name = provider.name().to_owned();
        if name.is_empty() || name == CHARGED || name == BY_CARD || self.by_name.contains_key(&name) {
            return Err(Error::invalid(format!(
                "payment provider {name:?} is empty, reserved or already registered"
            )));
        }
        self.by_name.insert(name, provider);
        Ok(())
    }

    pub(crate) fn answer_inside(&mut self, provider: Arc<dyn PaymentProvider>) {
        self.internal.insert(provider.name().to_owned(), provider);
    }
}

pub(crate) fn provider_error(e: ProviderError) -> Error {
    match e {
        ProviderError::Rejected(m) => Error::invalid(format!("the payment provider refused: {m}")),
        ProviderError::Unavailable(m) => Error::unavailable(format!("the payment provider is unavailable: {m}")),
    }
}

const BEGIN_ORDER_SQL: &str = "\
SELECT user_id, state, currency, expires_at > now(), expires_at = 'infinity', \
       COALESCE((SELECT c.is_on FROM store.payment_method_choices c WHERE c.provider = $2), false) \
  FROM store.orders WHERE id = $1 FOR UPDATE";

const RECORD_TAKEOVER_SQL: &str = "\
INSERT INTO store.session_takeovers (order_id, provider, next_attempt_at) \
VALUES ($1, $2, now() + make_interval(secs => $3)) \
ON CONFLICT (order_id, provider) DO UPDATE SET next_attempt_at = EXCLUDED.next_attempt_at, attempts = 0";

/// Answers the recorded session and its method. The method `$5` is kept only for the session made now. One without
/// a method is kept too once the order has another known session there: when that one is paid, this one is expired.
/// A session that is recorded now though the store already asked to expire it, or already replaced it, is marked as
/// closing, so the next call asks the provider first. An order without a choice of methods gets no mark.
/// A session opened for another amount `$6` than is due now is not recorded. The last column: whether the recorded one is
/// for what is due. While the card of the order is being put on or taken off no amount is due yet, and none is recorded.
const RECORD_SESSION_SQL: &str = "\
WITH due AS ( \
  SELECT CASE WHEN NOT EXISTS (SELECT 1 FROM store.order_cards c \
                                WHERE c.order_id = $1 AND c.state IN ('asking', 'removing')) \
              THEN store.provider_due($1) END AS amount \
), before AS ( \
  SELECT b.session_id FROM store.payment_sessions b WHERE b.order_id = $1 AND b.provider = $2 \
), s AS ( \
  UPDATE store.payment_sessions p \
     SET session_id = COALESCE(p.session_id, CASE WHEN due.amount = $6 THEN $3 END), \
         redirect_url = COALESCE(p.redirect_url, CASE WHEN due.amount = $6 THEN $4 END) \
    FROM due WHERE p.order_id = $1 AND p.provider = $2 RETURNING p.order_id, p.provider, p.session_id, p.redirect_url \
), priced AS ( \
  INSERT INTO store.payment_session_amounts (order_id, provider, session_id, amount) \
  SELECT s.order_id, s.provider, s.session_id, $6 FROM s WHERE s.session_id = $3 \
  ON CONFLICT DO NOTHING \
), kept AS ( \
  INSERT INTO store.payment_session_methods (order_id, provider, session_id, method) \
  SELECT s.order_id, s.provider, s.session_id, $5 FROM s \
   WHERE s.session_id = $3 AND ($5::text IS NOT NULL OR EXISTS ( \
         SELECT 1 FROM store.payment_session_methods k WHERE k.order_id = s.order_id AND k.provider = s.provider)) \
  ON CONFLICT DO NOTHING \
), marked AS ( \
  INSERT INTO store.payment_session_closings (order_id, provider, session_id) \
  SELECT s.order_id, s.provider, s.session_id FROM s JOIN before ON before.session_id IS NULL \
   WHERE s.session_id = $3 AND EXISTS (SELECT 1 FROM store.order_cards c WHERE c.order_id = s.order_id) \
     AND (EXISTS (SELECT 1 FROM store.payment_jobs j \
                   WHERE j.kind = 'expire_checkout' AND j.provider = s.provider AND j.ref = s.session_id) \
          OR EXISTS (SELECT 1 FROM store.payment_session_amounts a \
                      WHERE a.order_id = s.order_id AND a.provider = s.provider AND a.session_id = s.session_id)) \
  UNION \
  SELECT s.order_id, s.provider, s.session_id FROM s JOIN before ON before.session_id IS NULL \
   WHERE s.session_id = $3 \
     AND (EXISTS (SELECT 1 FROM store.payment_jobs j \
                   WHERE j.kind = 'expire_checkout' AND j.provider = s.provider AND j.ref = s.session_id) \
          OR EXISTS (SELECT 1 FROM store.payment_session_methods k \
                      WHERE k.order_id = s.order_id AND k.provider = s.provider AND k.session_id = s.session_id)) \
     AND (EXISTS (SELECT 1 FROM store.payment_method_choices c WHERE c.provider = s.provider AND c.is_on) \
          OR EXISTS (SELECT 1 FROM store.payment_session_methods k \
                      WHERE k.order_id = s.order_id AND k.provider = s.provider)) \
  ON CONFLICT DO NOTHING \
) \
SELECT s.session_id, s.redirect_url, COALESCE(m.method, CASE WHEN s.session_id = $3 THEN $5::text END), \
       COALESCE(COALESCE(a.amount, CASE WHEN s.session_id = $3 THEN $6 END, o.total) = due.amount, false) \
  FROM due CROSS JOIN s JOIN store.orders o ON o.id = s.order_id \
  LEFT JOIN store.payment_session_methods m \
    ON m.order_id = s.order_id AND m.provider = s.provider AND m.session_id = s.session_id \
  LEFT JOIN store.payment_session_amounts a \
    ON a.order_id = s.order_id AND a.provider = s.provider AND a.session_id = s.session_id";

/// The recorded session, its address and method, and whether it is for what is due.
type RecordedRow = (Option<String>, Option<String>, Option<String>, bool);

const EXPIRE_SESSION_SQL: &str = "\
INSERT INTO store.payment_jobs (kind, order_id, provider, ref) VALUES ('expire_checkout', $1, $2, $3) \
ON CONFLICT DO NOTHING";

const TAKE_SESSION_SQL: &str = "\
UPDATE store.payment_sessions SET provider = $2 WHERE order_id = $1 AND session_id IS NULL";

/// What a provider is to be asked for the order, whether it ever had a gift card and one is being put on or taken off now, and
/// its session if it has one.
const HELD_SESSION_SQL: &str = "\
SELECT store.provider_due(o.id) AS due, \
       EXISTS (SELECT 1 FROM store.order_cards c WHERE c.order_id = o.id) AS carded, \
       EXISTS (SELECT 1 FROM store.order_cards c \
                WHERE c.order_id = o.id AND c.state IN ('asking', 'removing')) AS changing, \
       s.provider AS at, s.session_id, s.redirect_url, \
       (SELECT k.method FROM store.payment_session_methods k \
         WHERE k.order_id = s.order_id AND k.provider = s.provider AND k.session_id = s.session_id) AS method, \
       COALESCE((SELECT a.amount FROM store.payment_session_amounts a \
                  WHERE a.order_id = s.order_id AND a.provider = s.provider AND a.session_id = s.session_id), \
                o.total) AS amount, \
       ARRAY(SELECT m.payment_ref FROM store.mismatched_payments($1) m WHERE m.provider = s.provider) AS mismatched, \
       EXISTS (SELECT 1 FROM store.payment_session_closings c \
                WHERE c.order_id = s.order_id AND c.provider = s.provider AND c.session_id = s.session_id) AS closing, \
       COALESCE(e.ends_at, o.expires_at) <= now() AS ended, \
       to_char(COALESCE(e.ends_at, o.expires_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS ends_at \
  FROM store.orders o LEFT JOIN store.payment_sessions s ON s.order_id = o.id \
  LEFT JOIN store.payment_session_ends e ON e.order_id = o.id WHERE o.id = $1";

#[derive(sqlx::FromRow)]
struct HeldRow {
    due: i64,
    carded: bool,
    changing: bool,
    /// The provider of the session; `None` without one. What follows is about the session.
    at: Option<String>,
    session_id: Option<String>,
    redirect_url: Option<String>,
    method: Option<String>,
    amount: i64,
    /// The references of the mismatched payments the order got at that provider.
    mismatched: Vec<String>,
    closing: bool,
    ended: bool,
    ends_at: String,
}

/// What a begun payment finds under the order's lock.
enum Claim {
    /// The recorded session is still the order's.
    Held(CheckoutSession),
    /// The order got mismatched payments; only the provider can tell whether the recorded session brought one.
    Doubtful {
        at: String,
        session_id: String,
        mismatched: Vec<String>,
    },
    /// The recorded session, at the provider `at`, is marked as closing: that provider tells how it stands, after a
    /// request to expire it when `expire` is set.
    Closing {
        at: String,
        session_id: String,
        expire: bool,
    },
    /// The order's session is to be opened now.
    Open {
        currency: String,
        amount: i64,
        expires: SystemTime,
        expires_at: String,
    },
}

type BeginRow = (String, String, String, bool, bool, bool);

fn another_method() -> Error {
    Error::conflict("the order has a checkout open for another payment method")
}

fn another_amount() -> Error {
    Error::conflict("the amount to pay changed while the checkout was being opened; begin the payment again")
}

impl Service {
    pub fn add_provider(&self, provider: Arc<dyn PaymentProvider>) -> Result<(), Error> {
        self.providers.write().map_err(internal)?.add(provider)
    }

    /// A provider a customer can pay at.
    pub fn provider(&self, name: &str) -> Option<Arc<dyn PaymentProvider>> {
        self.providers.read().ok()?.by_name.get(name).cloned()
    }

    /// The provider that answers for a payment or session the store has recorded, the internal ones included.
    pub(crate) fn holder(&self, name: &str) -> Option<Arc<dyn PaymentProvider>> {
        let inside = self.providers.read().ok()?.internal.get(name).cloned();
        inside.or_else(|| self.provider(name))
    }

    pub fn provider_names(&self) -> Vec<String> {
        self.providers
            .read()
            .map(|p| p.by_name.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub(crate) async fn begin_payment(
        &self,
        identity: Identity,
        order_id: String,
        provider: String,
        return_url: Option<String>,
        method: Option<String>,
    ) -> Result<CheckoutSession, Error> {
        let user = caller(&identity, "begin payment")?;
        if let Some(url) = &return_url {
            self.return_origins.read().map_err(internal)?.check(url)?;
        }
        let Some(chosen) = self.provider(&provider) else {
            return Err(Error::invalid(format!("unknown payment provider {provider:?}")));
        };
        let method = match method {
            None => None,
            Some(word) => match Method::of_word(&word) {
                Some(method) => Some(method),
                None => return Err(Error::invalid("unknown payment method")),
            },
        };
        // No transaction is held across a provider call; the session row is claimed before one is opened.
        let mut asked: Option<Asked> = None;
        let (currency, amount, expires, expires_at) = loop {
            match self
                .claim_session(&user, &order_id, chosen.as_ref(), method, asked.as_ref())
                .await?
            {
                Claim::Held(session) => return Ok(session),
                Claim::Doubtful {
                    at,
                    session_id,
                    mismatched,
                } => {
                    let spent = self.is_spent(&order_id, &at, &session_id, &mismatched).await?;
                    asked = Some(Asked {
                        session_id,
                        spent: Some(spent),
                        state: None,
                        after_expiry: false,
                    });
                }
                Claim::Closing { at, session_id, expire } => {
                    let state = self.ask_holder(&at, &order_id, &session_id, expire).await;
                    asked = Some(Asked {
                        spent: asked.filter(|a| a.session_id == session_id).and_then(|a| a.spent),
                        session_id,
                        state: Some(state),
                        after_expiry: expire,
                    });
                }
                Claim::Open {
                    currency,
                    amount,
                    expires,
                    expires_at,
                } => break (currency, amount, expires, expires_at),
            }
        };
        let made = chosen
            .create_checkout(
                &CheckoutOrder {
                    order_id: order_id.clone(),
                    currency,
                    amount,
                    return_url,
                    method,
                },
                expires,
            )
            .await
            .map_err(provider_error)?;
        let (redirect_url, method) = self.record_session(&order_id, &provider, &made, method, amount).await?;
        Ok(CheckoutSession {
            order_id,
            provider,
            redirect_url,
            expires_at,
            method,
        })
    }

    /// [`ask_state`] at the provider `at`.
    pub(crate) async fn ask_holder(&self, at: &str, order_id: &str, session_id: &str, expire: bool) -> SessionState {
        match self.holder(at) {
            Some(holder) => ask_state(holder.as_ref(), order_id, session_id, expire).await,
            None => SessionState::Unknown(format!("payment provider {at:?} is not registered")),
        }
    }

    /// Whether the session brought one of the order's mismatched payments, so it can take no other.
    pub(crate) async fn is_spent(
        &self,
        order_id: &str,
        at: &str,
        session_id: &str,
        mismatched: &[String],
    ) -> Result<bool, Error> {
        let Some(provider) = self.holder(at) else {
            return Ok(false);
        };
        let status = provider.session_status(order_id, session_id).await;
        Ok(match status.map_err(provider_error)? {
            PaymentStatus::Paid(p) => mismatched.contains(&p.payment_ref),
            PaymentStatus::Reversed(r) => mismatched.contains(&r.payment_ref),
            PaymentStatus::Open | PaymentStatus::Expired => false,
        })
    }

    /// `asked` is what the provider last told about a session of the order.
    async fn claim_session(
        &self,
        user: &str,
        order_id: &str,
        chosen: &dyn PaymentProvider,
        method: Option<Method>,
        asked: Option<&Asked>,
    ) -> Result<Claim, Error> {
        let provider = chosen.name();
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let row: Option<BeginRow> = sqlx::query_as(BEGIN_ORDER_SQL)
            .bind(order_id)
            .bind(provider)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let Some((owner, state, currency, open, charging, choice_on)) = row else {
            return Err(Error::not_found("no such order"));
        };
        if owner != user {
            return Err(Error::not_found("no such order"));
        }
        if state != "pending" || !open {
            return Err(Error::conflict("the order is not pending"));
        }
        if charging {
            return Err(being_charged());
        }
        let held: HeldRow = sqlx::query_as(HELD_SESSION_SQL)
            .bind(order_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let due = held.due;
        if held.changing {
            return Err(card_changing());
        }
        if held.carded && due == 0 {
            return Err(nothing_to_pay());
        }
        if let Some(m) = method {
            if !choice_on || !chosen.methods().contains(&m) || !m.takes(&currency, due) {
                return Err(Error::conflict(format!(
                    "the payment method {} is not offered at {provider} for this order",
                    m.word()
                )));
            }
        }
        let mut spent = false;
        let mut closed = false;
        if let (Some(at), Some(session_id)) = (&held.at, &held.session_id) {
            let told = asked.filter(|a| a.session_id == *session_id);
            if !held.mismatched.is_empty() {
                match told.and_then(|a| a.spent) {
                    Some(answer) => spent = answer,
                    None => {
                        return Ok(Claim::Doubtful {
                            at: at.clone(),
                            session_id: session_id.clone(),
                            mismatched: held.mismatched.clone(),
                        })
                    }
                }
            }
            // One that ended, or takes another amount than is due, is replaced at any provider, once its own one says
            // that it is expired.
            let useless = held.ended || held.amount != due;
            if !spent && (at == provider || useless) {
                let another = at == provider && method.is_some_and(|m| held.method.as_deref() != Some(m.word()));
                let replace = another || useless;
                let state = told.and_then(|a| a.state.as_ref());
                match state {
                    Some(SessionState::Expired) => closed = true,
                    Some(SessionState::Paid) => return Err(session_paid()),
                    Some(SessionState::Unknown(_)) => return Err(session_unknown()),
                    Some(SessionState::Open) if replace && told.is_some_and(|a| a.after_expiry) => {
                        return Err(session_still_open());
                    }
                    // A session recorded while this call asked about the one before it is another call's.
                    _ if another && asked.is_some() && told.is_none() => return Err(another_method()),
                    None if held.closing => {
                        return Ok(Claim::Closing {
                            at: at.clone(),
                            session_id: session_id.clone(),
                            expire: false,
                        });
                    }
                    _ if replace => {
                        sqlx::query(MARK_CLOSING_SQL)
                            .bind(order_id)
                            .bind(at)
                            .bind(session_id)
                            .execute(&mut *tx)
                            .await
                            .map_err(internal)?;
                        tx.commit().await.map_err(internal)?;
                        return Ok(Claim::Closing {
                            at: at.clone(),
                            session_id: session_id.clone(),
                            expire: true,
                        });
                    }
                    _ => {}
                }
            }
        }
        let replaced = spent || closed;
        match (held.at, held.session_id, held.redirect_url) {
            (Some(_), ..) if replaced => {
                sqlx::query(REPLACE_SESSION_SQL)
                    .bind(order_id)
                    .bind(provider)
                    .bind(closed)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
            }
            (Some(other), Some(_), _) if other != provider => {
                return Err(Error::conflict(format!("the order has a checkout open at {other}")));
            }
            (Some(other), None, _) => {
                let taken = sqlx::query(TAKE_SESSION_SQL)
                    .bind(order_id)
                    .bind(provider)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?
                    .rows_affected();
                if taken != 1 {
                    return Err(Error::conflict("the order's checkout is being opened"));
                }
                // The call before this one may have opened a session for another method or, with a card, another amount.
                if other != provider || held.carded || (choice_on && !chosen.methods().is_empty()) {
                    sqlx::query(RECORD_TAKEOVER_SQL)
                        .bind(order_id)
                        .bind(&other)
                        .bind(TAKEOVER_GRACE.as_secs_f64())
                        .execute(&mut *tx)
                        .await
                        .map_err(internal)?;
                }
            }
            (Some(_), Some(_), Some(redirect_url)) => {
                tx.commit().await.map_err(internal)?;
                return Ok(Claim::Held(CheckoutSession {
                    order_id: order_id.to_owned(),
                    provider: provider.to_owned(),
                    redirect_url,
                    expires_at: held.ends_at,
                    method: held.method,
                }));
            }
            (Some(_), ..) => {}
            (None, ..) => {
                sqlx::query("INSERT INTO store.payment_sessions (order_id, provider) VALUES ($1, $2)")
                    .bind(order_id)
                    .bind(provider)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
            }
        }
        let (expires_epoch, expires_at): (f64, String) = sqlx::query_as(MOVE_EXPIRY_SQL)
            .bind(order_id)
            .bind(CHECKOUT_TTL.as_secs_f64())
            .bind(if replaced { 1.0 } else { 0.0 })
            .bind(SESSION_LIFE.as_secs_f64())
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(Claim::Open {
            currency,
            amount: due,
            expires: UNIX_EPOCH + Duration::from_secs_f64(expires_epoch.max(0.0)),
            expires_at,
        })
    }

    /// Records the session a provider opened for `method` and `amount` and returns where to send the customer, with the
    /// method of the recorded session. When the order stopped being pending during the provider's call, or another call's
    /// session was recorded first, or another amount is due by now, the session is queued for expiry. A caller that
    /// named a method never gets the address of a session of another one, and nobody that of one for another amount.
    async fn record_session(
        &self,
        order_id: &str,
        provider: &str,
        made: &ProviderSession,
        method: Option<Method>,
        amount: i64,
    ) -> Result<(String, Option<String>), Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let state: String = sqlx::query_scalar("SELECT state FROM store.orders WHERE id = $1 FOR UPDATE")
            .bind(order_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let recorded: Option<RecordedRow> = sqlx::query_as(RECORD_SESSION_SQL)
            .bind(order_id)
            .bind(provider)
            .bind(&made.session_id)
            .bind(&made.redirect_url)
            .bind(method.map(Method::word))
            .bind(amount)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let pending = state == "pending";
        let left_out = matches!(&recorded, Some((id, ..)) if id.as_ref() != Some(&made.session_id));
        if !pending || left_out {
            // The session just made, not the recorded one: a repeat of the call can open a second one.
            sqlx::query(EXPIRE_SESSION_SQL)
                .bind(order_id)
                .bind(provider)
                .bind(&made.session_id)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        match recorded {
            _ if !pending => Err(Error::conflict("the order is not pending")),
            Some((id, _, _, fits)) if id.is_none() || !fits => Err(another_amount()),
            Some((_, _, of_recorded, _)) if method.is_some_and(|m| of_recorded.as_deref() != Some(m.word())) => {
                Err(another_method())
            }
            Some((_, Some(url), of_recorded, _)) => Ok((url, of_recorded)),
            _ => Err(Error::conflict(format!(
                "the order's checkout is no longer at {provider}"
            ))),
        }
    }
}
