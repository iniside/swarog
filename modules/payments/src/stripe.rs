//! Stripe behind the border: a card is saved on a Checkout page in `setup` mode for a customer made for the person and
//! charged later without the person (`charges`), a person pays once on a Checkout page in `payment` mode (`pages`), the money
//! can go back (`returns`), what was paid out is read (`payouts`), and cards and customers are removed again. What its documentation says of each call, and what only a real key can show, is in `docs/reference/payments.md`.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use reqwest::Url;
use ring::hmac;
use serde_json::Value;
use stripewire::{
    encode, id_of, metadata_at, str_at, verify_signature, CHARGE_MARK, REFUND_MARK, SAVING_MARK, SIGNATURE_HEADER,
};

use crate::border::*;
use crate::registry::{Kind, NoAccount, SecretField};
use crate::secrets::SealedSet;
use crate::stripe_client::{Client, Endpoint, Failed, MAX_PAGES};

#[path = "stripe_charges.rs"]
mod charges;
#[path = "stripe_pages.rs"]
mod pages;
#[path = "stripe_payouts.rs"]
mod payouts;
#[path = "stripe_returns.rs"]
mod returns;

pub(crate) const STRIPE: &str = "stripe";

pub(crate) const API_KEY: &str = "api_key";
pub(crate) const WEBHOOK_SECRET: &str = "webhook_secret";

const PAGE_HOST: &str = "checkout.stripe.com";

/// Its place among the providers.
#[derive(Default)]
pub(crate) struct Stripe {
    pub(crate) endpoint: Endpoint,
}

/// The mode of a secret key of one account, by its beginning; `None` for anything else, a key of an organization included.
fn mode_of(key: &str) -> Option<Mode> {
    let (kind, rest) = key.split_once('_')?;
    let (mode, rest) = rest.split_once('_')?;
    let plain = !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    match mode {
        _ if !plain || !matches!(kind, "sk" | "rk") => None,
        "test" => Some(Mode::Test),
        "live" => Some(Mode::Live),
        _ => None,
    }
}

#[async_trait]
impl Kind for Stripe {
    fn name(&self) -> &'static str {
        STRIPE
    }

    fn label(&self) -> &'static str {
        "Stripe"
    }

    fn pretended(&self) -> bool {
        false
    }

    fn secrets(&self) -> &'static [SecretField] {
        &[
            SecretField {
                name: API_KEY,
                label: "Secret key",
                help: "sk_test_… or sk_live_…, or a restricted key (rk_…) that may write customers, payment methods, setup \
                       intents, payment intents, refunds and Checkout sessions and read charges, disputes, payouts, the \
                       balance and its account.",
            },
            SecretField {
                name: WEBHOOK_SECRET,
                label: "Webhook signing secret",
                help: "whsec_… of an endpoint at Stripe of its own, not the one of the shop: https://<this host>/payments/\
                       webhooks/stripe with the events checkout.session.completed, checkout.session.expired, \
                       payment_method.detached, payment_method.updated, payment_method.automatically_updated, \
                       customer.deleted, payment_intent.succeeded, payment_intent.payment_failed, \
                       payment_intent.requires_action, payment_intent.canceled, refund.created, refund.updated, \
                       refund.failed, charge.refund.updated, charge.dispute.created, charge.dispute.updated, \
                       charge.dispute.closed, charge.dispute.funds_withdrawn, charge.dispute.funds_reinstated, \
                       payout.reconciliation_completed, payout.failed and payout.canceled.",
            },
        ]
    }

    async fn account_of(&self, secrets: &BTreeMap<String, String>) -> Result<ProviderAccount, NoAccount> {
        let refused = |field, why: &str| NoAccount::Refused {
            field,
            why: why.to_owned(),
        };
        let secret = |name| secrets.get(name).map_or("", String::as_str);
        let mode = mode_of(secret(API_KEY)).ok_or_else(|| {
            let why = "Enter a secret key of one account: sk_test_…, sk_live_…, rk_test_… or rk_live_…";
            refused(API_KEY, why)
        })?;
        if !secret(WEBHOOK_SECRET).starts_with("whsec_") {
            return Err(refused(
                WEBHOOK_SECRET,
                "Enter the signing secret of the endpoint, whsec_…",
            ));
        }
        let client = Client {
            endpoint: self.endpoint.clone(),
            key: secret(API_KEY).to_owned(),
        };
        let account = client
            .get("v1/account", &[])
            .await
            .map_err(|failed| match failed.status {
                401 => refused(API_KEY, "Stripe does not accept this key"),
                403 => refused(API_KEY, "This key may not read its own account at Stripe"),
                _ => NoAccount::Unavailable(format!("{:?}", failed.error)),
            })?;
        match str_at(&account, "id") {
            Some(id) if id.starts_with("acct_") => Ok(ProviderAccount {
                id: id.to_owned(),
                mode,
            }),
            _ => Err(NoAccount::Unavailable("the answer names no account".to_owned())),
        }
    }

    fn connect(&self, set: &SealedSet) -> Option<Arc<dyn PaymentProvider>> {
        Some(Arc::new(StripeProvider {
            client: Client {
                endpoint: self.endpoint.clone(),
                key: set.secrets.get(API_KEY)?.clone(),
            },
            webhook: hmac::Key::new(hmac::HMAC_SHA256, set.secrets.get(WEBHOOK_SECRET)?.as_bytes()),
            mode: set.account.mode,
        }))
    }
}

pub(crate) struct StripeProvider {
    client: Client,
    webhook: hmac::Key,
    mode: Mode,
}

fn unread(what: &str) -> ProviderError {
    ProviderError::Unclear(format!("stripe: {what}"))
}

/// An answer to a request with a key that cannot be read, which a repeat only brings again.
fn stuck(what: &str) -> ProviderError {
    ProviderError::Stuck(format!("stripe: {what}"))
}

fn now_secs() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs())
}

/// Whether `url` is a page of Stripe's own a person can be sent to.
fn is_stripes_page(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some(PAGE_HOST)
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

fn check_address(url: &str) -> Result<(), ProviderError> {
    if is_stripes_page(url) {
        return Ok(());
    }
    Err(ProviderError::Refused(format!(
        "stripe: the page is not at {PAGE_HOST}; a domain of one's own is not supported, and nobody was sent there"
    )))
}

/// What a card is shown by; `None` for another kind of method, or for what cannot be the label of a card.
fn card_of(method: &Value) -> Option<CardLabel> {
    let card = method.get("card")?;
    let number = |key: &str| card.get(key).and_then(Value::as_u64);
    let label = CardLabel {
        brand: str_at(card, "brand")?.to_owned(),
        last_four: str_at(card, "last4")?.to_owned(),
        expiry_month: number("exp_month")?.try_into().ok()?,
        expiry_year: number("exp_year")?.try_into().ok()?,
    };
    let good = str_at(method, "type") == Some("card")
        && (1..=32).contains(&label.brand.len())
        && label.last_four.len() == 4
        && label.last_four.bytes().all(|b| b.is_ascii_digit())
        && (1..=12).contains(&label.expiry_month)
        && (2000..=9999).contains(&label.expiry_year);
    good.then_some(label)
}

/// How the page `session`, asked for with its setup intent and method, stands.
fn state_of(session: &Value) -> Result<SavingState, ProviderError> {
    let intent = &session["setup_intent"];
    match str_at(session, "status") {
        Some("open") => Ok(SavingState::Open),
        // A declined card leaves the page open for another one, so only its end tells.
        Some("expired") if intent["last_setup_error"].is_object() => Ok(SavingState::Declined),
        Some("expired") => Ok(SavingState::Ended),
        Some("complete") if str_at(intent, "status") == Some("succeeded") => {
            let method = &intent["payment_method"];
            let method_ref = str_at(method, "id").ok_or_else(|| unread("a completed page without its method"))?;
            // Removed again since: there is nothing left to keep.
            let Some(customer_ref) = method.get("customer").and_then(id_of) else {
                return Ok(SavingState::Ended);
            };
            let card = card_of(method).ok_or_else(|| unread("the saved method is no card that can be read"))?;
            Ok(SavingState::Saved(SavedMethod {
                method_ref: method_ref.to_owned(),
                customer_ref: customer_ref.to_owned(),
                brand: card.brand,
                last_four: card.last_four,
                expiry_month: card.expiry_month,
                expiry_year: card.expiry_year,
            }))
        }
        Some("complete") if matches!(str_at(intent, "status"), Some("processing")) => Ok(SavingState::Open),
        _ => Err(unread("a page with an unknown state")),
    }
}

/// `None` for an event that tells nothing of what is ours; an error for one of ours that cannot be read.
fn fact_of(event: &Value) -> Result<Option<WebhookFact>, ProviderError> {
    let object = &event["data"]["object"];
    let (Some(kind), Some(id)) = (str_at(event, "type"), str_at(object, "id").map(str::to_owned)) else {
        return Ok(None);
    };
    Ok(match kind {
        "checkout.session.completed" | "checkout.session.expired" => {
            let ours = str_at(object, "mode") == Some("setup") && metadata_at(object, SAVING_MARK).is_some();
            ours.then_some(WebhookFact::Saving { saving_ref: id })
        }
        "payment_method.detached" => Some(WebhookFact::MethodRemoved { method_ref: id }),
        "customer.deleted" => Some(WebhookFact::CustomerRemoved { customer_ref: id }),
        "payment_method.updated" | "payment_method.automatically_updated" => {
            card_of(object).map(|card| WebhookFact::MethodUpdated { method_ref: id, card })
        }
        // One without our mark is of somebody else on the account, as the payments of the shop's checkout are. The payment of
        // a page of ours has the mark too, so the page itself has no word here.
        "payment_intent.succeeded"
        | "payment_intent.payment_failed"
        | "payment_intent.requires_action"
        | "payment_intent.canceled"
            if metadata_at(object, CHARGE_MARK).is_some() =>
        {
            let held = charges::held_of(object, false);
            Some(WebhookFact::Charge(
                held.ok_or_else(|| unread("a webhook of a payment that cannot be read"))?,
            ))
        }
        // Whose payment it is has no word here, as a refund made on Stripe's page has no mark: it is asked afterwards.
        "refund.created" | "refund.updated" | "refund.failed" | "charge.refund.updated"
            if returns::can_be_ours(object) =>
        {
            Some(WebhookFact::Refund(returns::held_refund(object)?))
        }
        "charge.dispute.created"
        | "charge.dispute.updated"
        | "charge.dispute.closed"
        | "charge.dispute.funds_withdrawn"
        | "charge.dispute.funds_reinstated"
            if returns::can_be_ours(object) =>
        {
            returns::held_dispute(object)?.map(WebhookFact::Dispute)
        }
        // Every payout is of the whole account, so it is ours whoever took the payments in it.
        "payout.reconciliation_completed" | "payout.failed" | "payout.canceled" => {
            Some(WebhookFact::Payout(payouts::held_payout(object)?))
        }
        _ => None,
    })
}

impl StripeProvider {
    async fn make_customer(&self, request: &SavingRequest) -> Result<String, ProviderError> {
        let params = [
            ("email", request.email.clone()),
            (&*format!("metadata[{SAVING_MARK}]"), request.saving_id.clone()),
        ];
        let key = format!("payments-saving-{}-customer", request.saving_id);
        let customer = self.client.post("v1/customers", &params, Some(key)).await?;
        let id = str_at(&customer, "id").filter(|id| !id.is_empty());
        id.map(str::to_owned).ok_or_else(|| stuck("a customer without an id"))
    }

    async fn open_saving_page(&self, request: &SavingRequest, customer_ref: &str) -> Result<SavingPage, ProviderError> {
        let params = [
            ("mode", "setup".to_owned()),
            ("payment_method_types[0]", "card".to_owned()),
            ("customer", customer_ref.to_owned()),
            ("locale", request.language.clone()),
            ("success_url", request.return_url.clone()),
            ("cancel_url", request.return_url.clone()),
            (&*format!("metadata[{SAVING_MARK}]"), request.saving_id.clone()),
            (
                &*format!("setup_intent_data[metadata][{SAVING_MARK}]"),
                request.saving_id.clone(),
            ),
        ];
        let key = format!("payments-saving-{}-page", request.saving_id);
        let session = self.client.post("v1/checkout/sessions", &params, Some(key)).await?;
        let (Some(id), Some(url)) = (str_at(&session, "id"), str_at(&session, "url")) else {
            return Err(stuck("a page without an id or an address"));
        };
        if session.get("customer").and_then(id_of) != Some(customer_ref) {
            return Err(stuck("a page of another customer"));
        }
        check_address(url)?;
        Ok(SavingPage {
            saving_ref: id.to_owned(),
            customer_ref: customer_ref.to_owned(),
            url: url.to_owned(),
        })
    }

    /// The end of a removal that was refused: whether what was to go is gone already, which no documented code of the
    /// refusal tells, is asked by `gone`.
    async fn or_gone(
        &self,
        refused: Failed,
        gone: impl Future<Output = Result<bool, ProviderError>>,
    ) -> Result<(), ProviderError> {
        if refused.missing || matches!(refused.error, ProviderError::Refused(_)) && gone.await? {
            return Ok(());
        }
        Err(refused.error)
    }
}

#[async_trait]
impl PaymentProvider for StripeProvider {
    /// Both requests are the same every time and have a key each, so a repeat within a day gets the same customer and page,
    /// or the same failure.
    async fn start_saving(&self, request: &SavingRequest) -> Result<SavingPage, ProviderError> {
        if let Some(customer_ref) = &request.customer_ref {
            return self.open_saving_page(request, customer_ref).await;
        }
        let customer_ref = self.make_customer(request).await?;
        match self.open_saving_page(request, &customer_ref).await {
            // The customer was made all the same, so this start did something until it is gone.
            Err(ProviderError::Refused(why)) => Err(match self.remove_customer(&customer_ref).await {
                Ok(()) => ProviderError::Refused(why),
                Err(_) => ProviderError::Unclear(why),
            }),
            Err(ProviderError::NotSent(why)) => Err(ProviderError::Unclear(why)),
            answer => answer,
        }
    }

    async fn saving_state(&self, saving_ref: &str) -> Result<SavingState, ProviderError> {
        let path = format!("v1/checkout/sessions/{}", encode(saving_ref));
        let expand = [("expand[]", "setup_intent.payment_method".to_owned())];
        let session = self.client.get(&path, &expand).await?;
        if str_at(&session, "id") != Some(saving_ref) || str_at(&session, "mode") != Some("setup") {
            return Err(unread("the answer is about another page"));
        }
        state_of(&session)
    }

    async fn charge(&self, request: &ChargeRequest) -> Result<HeldCharge, ProviderError> {
        self.make_payment(request).await
    }

    async fn find_charge(&self, query: &ChargeQuery) -> Result<Option<HeldCharge>, ProviderError> {
        match query {
            ChargeQuery::Payment { payment_ref } => self.payment(payment_ref).await,
            ChargeQuery::Mark {
                charge_id,
                customer_ref,
            } => self.marked_payment(charge_id, customer_ref).await,
        }
    }

    async fn cancel_charge(&self, payment_ref: &str) -> Result<HeldCharge, ProviderError> {
        self.cancel_payment(payment_ref).await
    }

    async fn refund(&self, request: &RefundRequest) -> Result<HeldRefund, ProviderError> {
        self.make_refund(request).await
    }

    async fn refunds_of(&self, payment_ref: &str) -> Result<Vec<HeldRefund>, ProviderError> {
        self.refunds_listed(payment_ref).await
    }

    async fn disputes_of(&self, payment_ref: &str) -> Result<Vec<HeldDispute>, ProviderError> {
        self.disputes_listed(payment_ref).await
    }

    /// Sent without a key: again it does no harm, and a key would bring an outage back for a day.
    async fn remove_method(&self, method_ref: &str) -> Result<(), ProviderError> {
        let path = format!("v1/payment_methods/{}", encode(method_ref));
        let Err(refused) = self.client.post(&format!("{path}/detach"), &[], None).await else {
            return Ok(());
        };
        let gone = async {
            match self.client.get(&path, &[]).await {
                Ok(method) => Ok(str_at(&method, "id") == Some(method_ref) && method["customer"].is_null()),
                Err(failed) if failed.missing => Ok(true),
                Err(failed) => Err(failed.error),
            }
        };
        self.or_gone(refused, gone).await
    }

    async fn holds_customer(&self, customer_ref: &str) -> Result<bool, ProviderError> {
        match self
            .client
            .get(&format!("v1/customers/{}", encode(customer_ref)), &[])
            .await
        {
            Ok(customer) if str_at(&customer, "id") != Some(customer_ref) => {
                Err(unread("the answer is about another customer"))
            }
            Ok(customer) => Ok(customer["deleted"] != true),
            Err(failed) if failed.missing => Ok(false),
            Err(failed) => Err(failed.error),
        }
    }

    async fn remove_customer(&self, customer_ref: &str) -> Result<(), ProviderError> {
        match self
            .client
            .delete(&format!("v1/customers/{}", encode(customer_ref)))
            .await
        {
            Ok(answer) if answer["deleted"] == true => Ok(()),
            Ok(_) => Err(unread("a deletion of a customer that is not confirmed")),
            Err(refused) => {
                let gone = async { self.holds_customer(customer_ref).await.map(|held| !held) };
                self.or_gone(refused, gone).await
            }
        }
    }

    async fn remove_lost_customer(&self, saving_id: &str) -> Result<bool, ProviderError> {
        let query = format!("metadata[\"{SAVING_MARK}\"]:\"{saving_id}\"");
        let found = self.client.get("v1/customers/search", &[("query", query)]).await;
        let found = found.map_err(|failed| match failed.error {
            // The key has no right to search, and waiting gives it none.
            ProviderError::NotSent(why) if failed.status == 403 => ProviderError::Refused(why),
            error => error,
        })?;
        let found = found["data"]
            .as_array()
            .ok_or_else(|| unread("a search without its list"))?;
        let mut removed = false;
        for customer in found.iter().filter(|c| metadata_at(c, SAVING_MARK) == Some(saving_id)) {
            let id = str_at(customer, "id").ok_or_else(|| unread("a customer without an id"))?;
            self.remove_customer(id).await?;
            removed = true;
        }
        Ok(removed)
    }

    async fn list_payouts(&self, since: i64, after: Option<&str>) -> Result<PayoutList, ProviderError> {
        self.payouts_listed(since, after).await
    }

    async fn payout_page(&self, payout_ref: &str, after: Option<&str>) -> Result<PayoutPage, ProviderError> {
        self.payout_lines(payout_ref, after).await
    }

    fn offers_pages(&self) -> bool {
        true
    }

    async fn open_page(&self, request: &PayPageRequest) -> Result<OpenedPage, ProviderError> {
        self.open_pay_page(request).await
    }

    async fn page_state(&self, page_ref: &str) -> Result<PayPageState, ProviderError> {
        self.pay_page(page_ref).await
    }

    async fn close_page(&self, page_ref: &str) -> Result<PayPageState, ProviderError> {
        self.close_pay_page(page_ref).await
    }

    fn read_webhook(
        &self,
        headers: &[(String, String)],
        raw_body: &[u8],
    ) -> Result<Option<WebhookEvent>, ProviderError> {
        let refused = |why: &str| ProviderError::Refused(why.to_owned());
        let signed = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(SIGNATURE_HEADER))
            .is_some_and(|(_, value)| verify_signature(&self.webhook, value, raw_body, now_secs()).is_ok());
        if !signed {
            return Err(refused("bad webhook signature"));
        }
        let event: Value = serde_json::from_slice(raw_body).map_err(|_| refused("the webhook is not JSON"))?;
        let event_id = str_at(&event, "id").filter(|id| !id.is_empty());
        let event_id = event_id.ok_or_else(|| refused("the webhook has no id"))?;
        let Some(fact) = fact_of(&event)? else { return Ok(None) };
        if event["livemode"] != (self.mode == Mode::Live) {
            return Err(refused("the endpoint is of another mode than the stored key"));
        }
        Ok(Some(WebhookEvent {
            event_id: event_id.to_owned(),
            fact,
        }))
    }
}

#[cfg(test)]
#[path = "stripe_tests.rs"]
pub(crate) mod tests;
