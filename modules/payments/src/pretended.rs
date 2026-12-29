//! The pretended provider behind the border. It keeps what it knows in tables of its own (`fake_schema`), and the
//! card a person chose on its page (`fake_page`) decides how it answers.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use ring::hmac;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use sqlx::postgres::PgArguments;
use sqlx::query::QueryScalar;
use sqlx::{PgPool, Postgres};

use crate::border::*;

/// The header a webhook is signed in, as `t=<secs>,v1=<hex>`.
pub(crate) const SIGNATURE_HEADER: &str = "pretended-signature";

/// Where the pages are, without their references.
pub(crate) const PAGE_PREFIX: &str = "/payments/pretended";

const CALL_LIMIT: Duration = Duration::from_secs(10);

const MAX_RETURN_URL_BYTES: usize = 2048;

/// How a saved card behaves in every later payment. A refund and a cancellation of its payment lose their answers in
/// the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Card {
    Good,
    Declined,
    NeedsCustomer,
    /// Undecided for half a minute, then paid.
    PendingFirst,
    /// The payment is made and the answer lost. A repeat under the same key is answered.
    LostMade,
    /// Every request is lost on its way.
    LostUnmade,
}

impl Card {
    pub(crate) const ALL: [Card; 6] = [
        Card::Good,
        Card::Declined,
        Card::NeedsCustomer,
        Card::PendingFirst,
        Card::LostMade,
        Card::LostUnmade,
    ];

    pub(crate) fn word(self) -> &'static str {
        match self {
            Card::Good => "good",
            Card::Declined => "declined",
            Card::NeedsCustomer => "needs_customer",
            Card::PendingFirst => "pending_first",
            Card::LostMade => "lost_made",
            Card::LostUnmade => "lost_unmade",
        }
    }

    pub(crate) fn last_four(self) -> &'static str {
        match self {
            Card::Good => "0001",
            Card::Declined => "0002",
            Card::NeedsCustomer => "0003",
            Card::LostMade => "0004",
            Card::LostUnmade => "0005",
            Card::PendingFirst => "0006",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer<T> {
    Ok(T),
    Refused(String),
    Lost(String),
}

#[derive(Deserialize)]
struct Page {
    r#ref: String,
    customer_ref: String,
}

#[derive(Deserialize)]
struct Method {
    r#ref: String,
    customer_ref: String,
    card: Card,
    expiry_month: u8,
    expiry_year: u16,
}

#[derive(Deserialize)]
struct Saving {
    state: SavingWord,
    method: Option<Method>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SavingWord {
    Open,
    Saved,
    Declined,
    Ended,
}

#[derive(Deserialize)]
pub(crate) struct Payment {
    r#ref: String,
    charge_id: Option<String>,
    amount: i64,
    currency: String,
    state: PaymentWord,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum PaymentWord {
    Pending,
    Succeeded,
    Declined,
    NeedsCustomer,
    Cancelled,
}

#[derive(Deserialize)]
struct Refund {
    r#ref: String,
    refund_id: Option<String>,
    payment_ref: String,
    amount: i64,
    currency: String,
    state: RefundWord,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RefundWord {
    Pending,
    Made,
    Failed,
}

#[derive(Deserialize)]
struct Dispute {
    r#ref: String,
    payment_ref: String,
    amount: i64,
    currency: String,
    state: DisputeWord,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum DisputeWord {
    Opened,
    Won,
    Lost,
}

#[derive(Deserialize)]
struct Reference {
    r#ref: String,
}

#[derive(Deserialize)]
struct Told {
    id: String,
    kind: String,
    data: serde_json::Value,
}

impl From<Method> for SavedMethod {
    fn from(m: Method) -> SavedMethod {
        SavedMethod {
            method_ref: m.r#ref,
            customer_ref: m.customer_ref,
            brand: "pretended".to_owned(),
            last_four: m.card.last_four().to_owned(),
            expiry_month: m.expiry_month,
            expiry_year: m.expiry_year,
        }
    }
}

impl From<Payment> for HeldCharge {
    fn from(p: Payment) -> HeldCharge {
        HeldCharge {
            payment_ref: p.r#ref,
            charge_id: p.charge_id,
            amount: p.amount,
            currency: p.currency,
            state: match p.state {
                PaymentWord::Pending => ChargeState::Pending,
                PaymentWord::Succeeded => ChargeState::Succeeded,
                PaymentWord::Declined => ChargeState::Declined(DeclineReason::NoFunds),
                PaymentWord::NeedsCustomer => ChargeState::NeedsCustomer,
                PaymentWord::Cancelled => ChargeState::Cancelled,
            },
        }
    }
}

impl From<Refund> for HeldRefund {
    fn from(r: Refund) -> HeldRefund {
        HeldRefund {
            refund_ref: r.r#ref,
            refund_id: r.refund_id,
            payment_ref: r.payment_ref,
            amount: r.amount,
            currency: r.currency,
            state: match r.state {
                RefundWord::Pending => RefundState::Pending,
                RefundWord::Made => RefundState::Made,
                RefundWord::Failed => RefundState::Failed,
            },
        }
    }
}

impl From<Dispute> for HeldDispute {
    fn from(d: Dispute) -> HeldDispute {
        HeldDispute {
            dispute_ref: d.r#ref,
            payment_ref: d.payment_ref,
            amount: d.amount,
            currency: d.currency,
            state: match d.state {
                DisputeWord::Opened => DisputeState::Opened,
                DisputeWord::Won => DisputeState::Won,
                DisputeWord::Lost => DisputeState::Lost,
            },
        }
    }
}

/// A webhook as it goes out.
pub(crate) struct SignedWebhook {
    pub event_id: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub(crate) struct Pretended {
    pub(crate) pool: PgPool,
    key: hmac::Key,
}

type Asked<'q> = QueryScalar<'q, Postgres, String, PgArguments>;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn read<T: DeserializeOwned>(text: &str) -> Result<T, ProviderError> {
    serde_json::from_str(text).map_err(|e| ProviderError::Unclear(format!("the answer cannot be read: {e}")))
}

/// Whether a person can be sent back to `url`: an absolute http(s) address with nothing in it that needs quoting.
pub(crate) fn can_return_to(url: &str) -> bool {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    url.len() <= MAX_RETURN_URL_BYTES
        && rest.is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
        && url.bytes().all(|b| b.is_ascii_graphic() && !b"\"'<>\\".contains(&b))
}

impl Pretended {
    pub(crate) fn new(pool: PgPool, webhook_secret: &str) -> Pretended {
        Pretended {
            pool,
            key: hmac::Key::new(hmac::HMAC_SHA256, webhook_secret.as_bytes()),
        }
    }

    pub(crate) async fn ask(&self, question: Asked<'_>) -> Result<Option<String>, ProviderError> {
        match tokio::time::timeout(CALL_LIMIT, question.fetch_optional(&self.pool)).await {
            Ok(answer) => answer.map_err(|e| ProviderError::Unclear(e.to_string())),
            Err(_) => Err(ProviderError::Unclear(format!("no answer within {CALL_LIMIT:?}"))),
        }
    }

    pub(crate) async fn request<T: DeserializeOwned>(&self, question: Asked<'_>) -> Result<T, ProviderError> {
        let answer = self.ask(question).await?.unwrap_or_default();
        match read(&answer)? {
            Answer::Ok(done) => Ok(done),
            Answer::Refused(why) => Err(ProviderError::Refused(why)),
            Answer::Lost(why) => Err(ProviderError::Unclear(why)),
        }
    }

    pub(crate) async fn list<T: DeserializeOwned>(&self, question: Asked<'_>) -> Result<Vec<T>, ProviderError> {
        read(&self.ask(question).await?.unwrap_or_default())
    }

    pub(crate) fn sign(&self, event_id: String, body: Vec<u8>, at_secs: u64) -> SignedWebhook {
        let signature = stripewire::signature(&self.key, &body, at_secs);
        SignedWebhook {
            event_id,
            headers: vec![(SIGNATURE_HEADER.to_owned(), signature)],
            body,
        }
    }

    /// The oldest webhooks that were not taken yet, signed now with the secret of today. Each comes again until
    /// [`Pretended::taken`] names it.
    pub(crate) async fn unsent(&self, limit: i64) -> Result<Vec<SignedWebhook>, sqlx::Error> {
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT event_id, body FROM payments.fake_unsent($1)")
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        let at = now_secs();
        Ok(rows
            .into_iter()
            .map(|(id, body)| self.sign(id, body.into_bytes(), at))
            .collect())
    }

    pub(crate) async fn taken(&self, event_ids: &[String]) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE payments.fake_events SET sent_at = now() WHERE id = ANY($1) AND sent_at IS NULL")
            .bind(event_ids)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[async_trait]
impl PaymentProvider for Pretended {
    /// The page expires together with the key, after a day, so a later repeat opens a new one.
    async fn start_saving(&self, request: &SavingRequest) -> Result<SavingPage, ProviderError> {
        if !can_return_to(&request.return_url) {
            return Err(ProviderError::Refused(
                "the return address is no http(s) address".into(),
            ));
        }
        let page: Page = self
            .request(
                sqlx::query_scalar("SELECT payments.fake_start_saving($1, $2, $3, $4)::text")
                    .bind(&request.saving_id)
                    .bind(&request.customer_ref)
                    .bind(&request.return_url)
                    .bind(&request.language),
            )
            .await?;
        Ok(SavingPage {
            url: format!("{PAGE_PREFIX}/{}", page.r#ref),
            saving_ref: page.r#ref,
            customer_ref: page.customer_ref,
        })
    }

    async fn saving_state(&self, saving_ref: &str) -> Result<SavingState, ProviderError> {
        let found = self
            .ask(
                sqlx::query_scalar(
                    "SELECT jsonb_build_object('method', to_jsonb(m), 'state', \
                            CASE WHEN s.state = 'open' AND s.expires_at <= now() THEN 'ended' ELSE s.state END)::text \
                       FROM payments.fake_savings s LEFT JOIN payments.fake_methods m ON m.ref = s.method_ref \
                      WHERE s.ref = $1",
                )
                .bind(saving_ref),
            )
            .await?;
        let Some(found) = found else {
            return Err(ProviderError::Refused("no such saving".into()));
        };
        let saving: Saving = read(&found)?;
        Ok(match (saving.state, saving.method) {
            (SavingWord::Open, _) => SavingState::Open,
            (SavingWord::Saved, Some(method)) => SavingState::Saved(method.into()),
            (SavingWord::Declined, _) => SavingState::Declined,
            // A saved method that was removed since: there is nothing left to keep.
            (SavingWord::Saved, None) | (SavingWord::Ended, _) => SavingState::Ended,
        })
    }

    async fn charge(&self, request: &ChargeRequest) -> Result<HeldCharge, ProviderError> {
        let payment: Payment = self
            .request(
                sqlx::query_scalar("SELECT payments.fake_charge($1, $2, $3, $4, $5, $6)::text")
                    .bind(&request.charge_id)
                    .bind(&request.customer_ref)
                    .bind(&request.method_ref)
                    .bind(request.amount)
                    .bind(&request.currency)
                    .bind(&request.statement),
            )
            .await?;
        Ok(payment.into())
    }

    /// A key that was forgotten can have made two payments with one mark: then the paid one, else the last one.
    async fn find_charge(&self, query: &ChargeQuery) -> Result<Option<HeldCharge>, ProviderError> {
        const SQL: &str = "SELECT found::text FROM payments.fake_look_up($1, $2, $3) found WHERE found IS NOT NULL";
        let (payment, charge, customer) = match query {
            ChargeQuery::Payment { payment_ref } => (Some(payment_ref), None, None),
            ChargeQuery::Mark {
                charge_id,
                customer_ref,
            } => (None, Some(charge_id), Some(customer_ref)),
        };
        let question = sqlx::query_scalar(SQL).bind(payment).bind(charge).bind(customer);
        let found = self.ask(question).await?;
        found.map(|p| read::<Payment>(&p).map(HeldCharge::from)).transpose()
    }

    async fn cancel_charge(&self, payment_ref: &str) -> Result<HeldCharge, ProviderError> {
        let payment: Payment = self
            .request(sqlx::query_scalar("SELECT payments.fake_cancel($1)::text").bind(payment_ref))
            .await?;
        Ok(payment.into())
    }

    async fn refund(&self, request: &RefundRequest) -> Result<HeldRefund, ProviderError> {
        let refund: Refund = self
            .request(
                sqlx::query_scalar("SELECT payments.fake_refund($1, $2, $3, $4)::text")
                    .bind(&request.refund_id)
                    .bind(&request.payment_ref)
                    .bind(request.amount)
                    .bind(&request.currency),
            )
            .await?;
        Ok(refund.into())
    }

    async fn refunds_of(&self, payment_ref: &str) -> Result<Vec<HeldRefund>, ProviderError> {
        let refunds: Vec<Refund> = self
            .list(
                sqlx::query_scalar(
                    "SELECT COALESCE(jsonb_agg(to_jsonb(r) ORDER BY created_at, ref), '[]')::text \
                       FROM payments.fake_refunds r WHERE payment_ref = $1",
                )
                .bind(payment_ref),
            )
            .await?;
        Ok(refunds.into_iter().map(HeldRefund::from).collect())
    }

    async fn disputes_of(&self, payment_ref: &str) -> Result<Vec<HeldDispute>, ProviderError> {
        let disputes: Vec<Dispute> = self
            .list(
                sqlx::query_scalar(
                    "SELECT COALESCE(jsonb_agg(to_jsonb(d) ORDER BY created_at, ref), '[]')::text \
                       FROM payments.fake_disputes d WHERE payment_ref = $1",
                )
                .bind(payment_ref),
            )
            .await?;
        Ok(disputes.into_iter().map(HeldDispute::from).collect())
    }

    async fn remove_method(&self, method_ref: &str) -> Result<(), ProviderError> {
        self.request(sqlx::query_scalar("SELECT payments.fake_remove_method($1)::text").bind(method_ref))
            .await
    }

    async fn holds_customer(&self, customer_ref: &str) -> Result<bool, ProviderError> {
        let held = "SELECT 'held' FROM payments.fake_customers WHERE ref = $1";
        Ok(self.ask(sqlx::query_scalar(held).bind(customer_ref)).await?.is_some())
    }

    /// Payments and refunds stay, and a refund of an old payment still works.
    async fn remove_customer(&self, customer_ref: &str) -> Result<(), ProviderError> {
        self.request(sqlx::query_scalar("SELECT payments.fake_remove_customer($1)::text").bind(customer_ref))
            .await
    }

    async fn list_payouts(&self, since: i64, after: Option<&str>) -> Result<PayoutList, NoPayouts> {
        Ok(self.payouts_since(since, after).await?)
    }

    async fn payout_page(&self, payout_ref: &str, after: Option<&str>) -> Result<PayoutPage, NoPayouts> {
        Ok(self.lines_of(payout_ref, after).await?)
    }

    fn offers_pages(&self) -> bool {
        true
    }

    async fn open_page(&self, request: &PayPageRequest) -> Result<OpenedPage, ProviderError> {
        self.open_pay_page(request).await
    }

    async fn page_state(&self, page_ref: &str) -> Result<PayPageState, ProviderError> {
        self.pay_page_state(page_ref, false).await
    }

    async fn close_page(&self, page_ref: &str) -> Result<PayPageState, ProviderError> {
        self.pay_page_state(page_ref, true).await
    }

    fn read_webhook(
        &self,
        headers: &[(String, String)],
        raw_body: &[u8],
    ) -> Result<Option<WebhookEvent>, ProviderError> {
        let signed = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(SIGNATURE_HEADER))
            .is_some_and(|(_, value)| stripewire::verify_signature(&self.key, value, raw_body, now_secs()).is_ok());
        if !signed {
            return Err(ProviderError::Refused("bad webhook signature".into()));
        }
        let unread = |e: serde_json::Error| ProviderError::Refused(format!("the webhook cannot be read: {e}"));
        let told: Told = serde_json::from_slice(raw_body).map_err(unread)?;
        let fact = match told.kind.as_str() {
            "saving" => {
                serde_json::from_value(told.data).map(|s: Reference| WebhookFact::Saving { saving_ref: s.r#ref })
            }
            "charge" => serde_json::from_value(told.data).map(|p: Payment| WebhookFact::Charge(p.into())),
            "refund" => serde_json::from_value(told.data).map(|r: Refund| WebhookFact::Refund(r.into())),
            "dispute" => serde_json::from_value(told.data).map(|d: Dispute| WebhookFact::Dispute(d.into())),
            "payout" => serde_json::from_value(told.data).map(WebhookFact::Payout),
            "method_removed" => {
                serde_json::from_value(told.data).map(|m: Reference| WebhookFact::MethodRemoved { method_ref: m.r#ref })
            }
            _ => return Ok(None),
        };
        Ok(Some(WebhookEvent {
            event_id: told.id,
            fact: fact.map_err(unread)?,
        }))
    }
}

/// What happens at the provider without the module asking for it.
#[cfg(test)]
#[path = "pretended_outside.rs"]
pub(crate) mod outside;

#[cfg(test)]
#[path = "pretended_tests.rs"]
mod tests;
