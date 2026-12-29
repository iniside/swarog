//! A payment on a Checkout page in `payment` mode, by a guest: no customer is made and no card is saved. The one payment of a
//! page carries our mark, so its charge, refunds and disputes are those of any other. What the page offers to pay with is set
//! in the Dashboard.

use super::*;
use crate::stripe_client::PAY_PAGE_VERSION;

fn path_of(page_ref: &str) -> String {
    format!("v1/checkout/sessions/{}", encode(page_ref))
}

fn with_payment() -> [(&'static str, String); 1] {
    [("expand[]", "payment_intent".to_owned())]
}

/// How the page `page_ref` stands, by its `session` with the payment. A declined try leaves the page open for another one;
/// after an end there is none.
fn state_of(session: &Value, page_ref: &str) -> Result<PayPageState, ProviderError> {
    if str_at(session, "id") != Some(page_ref) || str_at(session, "mode") != Some("payment") {
        return Err(unread("the answer is about another page"));
    }
    let intent = &session["payment_intent"];
    if !intent.is_null() {
        let held = charges::held_of(intent, true).ok_or_else(|| unread("a payment that cannot be read"))?;
        if held.state == ChargeState::Succeeded {
            return Ok(PayPageState::Paid(held));
        }
    }
    match (str_at(session, "status"), str_at(intent, "status")) {
        (Some("open"), _) => Ok(PayPageState::Open),
        (Some("complete"), Some("requires_payment_method" | "canceled")) => Ok(PayPageState::Ended),
        // A method that pays later, or a bank that has not answered.
        (Some("complete"), Some(_)) => Ok(PayPageState::Open),
        (Some("expired"), Some("processing" | "requires_capture")) => Ok(PayPageState::Open),
        (Some("expired"), _) => Ok(PayPageState::Ended),
        _ => Err(unread("a page with an unknown state")),
    }
}

impl StripeProvider {
    /// The same request every time under one key, so a repeat is given the page of the first one for a day, longer than a
    /// page lives. When no request arrived until half an hour before the end, Stripe refuses the page.
    pub(super) async fn open_pay_page(&self, request: &PayPageRequest) -> Result<OpenedPage, ProviderError> {
        charges::check_units(&request.currency)?;
        let params = [
            ("mode", "payment".to_owned()),
            ("line_items[0][quantity]", "1".to_owned()),
            (
                "line_items[0][price_data][currency]",
                request.currency.to_ascii_lowercase(),
            ),
            ("line_items[0][price_data][unit_amount]", request.amount.to_string()),
            ("line_items[0][price_data][product_data][name]", request.title.clone()),
            ("customer_email", request.email.clone()),
            ("locale", request.language.clone()),
            ("success_url", request.return_url.clone()),
            ("cancel_url", request.return_url.clone()),
            ("expires_at", request.expires_at.to_string()),
            // Else the payment could be in the currency of the person's country.
            ("adaptive_pricing[enabled]", "false".to_owned()),
            (&*format!("metadata[{CHARGE_MARK}]"), request.page_id.clone()),
            (
                &*format!("payment_intent_data[metadata][{CHARGE_MARK}]"),
                request.page_id.clone(),
            ),
        ];
        let key = format!("payments-page-{}", request.page_id);
        let session = self
            .client
            .post_in(PAY_PAGE_VERSION, "v1/checkout/sessions", &params, Some(key))
            .await?;
        let (Some(id), Some(url)) = (str_at(&session, "id"), str_at(&session, "url")) else {
            return Err(stuck("a page without an id or an address"));
        };
        check_address(url)?;
        Ok(OpenedPage {
            page_ref: id.to_owned(),
            url: url.to_owned(),
        })
    }

    pub(super) async fn pay_page(&self, page_ref: &str) -> Result<PayPageState, ProviderError> {
        let session = self.client.get(&path_of(page_ref), &with_payment()).await?;
        state_of(&session, page_ref)
    }

    /// Sent without a key: again it does no harm, and a key would bring an outage back for a day. Only an open page can be
    /// closed, so after a refusal the page itself tells.
    pub(super) async fn close_pay_page(&self, page_ref: &str) -> Result<PayPageState, ProviderError> {
        let path = format!("{}/expire", path_of(page_ref));
        match self.client.post(&path, &with_payment(), None).await {
            Ok(session) => state_of(&session, page_ref),
            Err(Failed {
                error: ProviderError::Refused(_),
                ..
            }) => self.pay_page(page_ref).await,
            Err(failed) => Err(failed.error),
        }
    }
}

#[cfg(test)]
#[path = "stripe_pages_tests.rs"]
mod tests;
