//! Charges at Stripe: each is one PaymentIntent, confirmed as it is made, with our mark in its metadata.

use super::*;

/// No request works on a payment any more that was made so long ago.
const OVER_SECS: u64 = 3600;

/// Without decimals by ISO 4217, but Stripe reads their amounts with two: 500 would charge 5.
const OTHER_UNITS: [&str; 2] = ["ISK", "UGX"];

const PAGE_LIMIT: usize = 100;

/// More payments of one customer are not listed, and then nobody is told that there is none.
const MAX_PAGES: usize = 10;

/// What the last failed try of a payment, an `error` of Stripe, means for the charge.
fn failure_of(error: &Value) -> ChargeState {
    let is = |words: &[&str]| {
        let told = ["decline_code", "code"].iter().filter_map(|key| str_at(error, key));
        told.into_iter().any(|word| words.contains(&word))
    };
    if is(&["authentication_required", "authentication_not_handled"]) {
        ChargeState::NeedsCustomer
    } else if is(&[
        "insufficient_funds",
        "withdrawal_count_limit_exceeded",
        "card_velocity_exceeded",
    ]) {
        ChargeState::Declined(DeclineReason::NoFunds)
    } else if is(&["expired_card", "expired_payment_method"]) {
        ChargeState::Declined(DeclineReason::Expired)
    } else {
        ChargeState::Declined(DeclineReason::Refused)
    }
}

/// `over`: no request works on the payment any more, so one that was never tried never will be.
fn charge_state(intent: &Value, over: bool) -> Option<ChargeState> {
    Some(match str_at(intent, "status")? {
        "succeeded" => ChargeState::Succeeded,
        "canceled" => ChargeState::Cancelled,
        "requires_action" => ChargeState::NeedsCustomer,
        "processing" | "requires_capture" => ChargeState::Pending,
        "requires_payment_method" | "requires_confirmation" => match &intent["last_payment_error"] {
            error if error.is_object() => failure_of(error),
            _ if over => ChargeState::Declined(DeclineReason::Refused),
            _ => ChargeState::Pending,
        },
        _ => return None,
    })
}

/// The payment as the border knows it; `None` when something it needs cannot be read.
pub(super) fn held_of(intent: &Value, answered: bool) -> Option<HeldCharge> {
    let made_at = intent["created"].as_u64();
    let over = answered || made_at.is_some_and(|at| at.saturating_add(OVER_SECS) <= now_secs());
    let state = charge_state(intent, over)?;
    let amount = match state {
        ChargeState::Succeeded => "amount_received",
        _ => "amount",
    };
    Some(HeldCharge {
        payment_ref: str_at(intent, "id").filter(|id| !id.is_empty())?.to_owned(),
        charge_id: metadata_at(intent, CHARGE_MARK).map(str::to_owned),
        amount: intent[amount].as_i64()?,
        currency: str_at(intent, "currency")?.to_ascii_uppercase(),
        state,
    })
}

fn path_of(payment_ref: &str) -> String {
    format!("v1/payment_intents/{}", encode(payment_ref))
}

impl StripeProvider {
    /// The same request every time under one key, so a repeat within a day is given the first answer again.
    pub(super) async fn make_payment(&self, request: &ChargeRequest) -> Result<HeldCharge, ProviderError> {
        if OTHER_UNITS.contains(&&*request.currency) {
            let why = format!("stripe: {} cannot be charged; nothing was sent", request.currency);
            return Err(ProviderError::Refused(why));
        }
        let params = [
            ("amount", request.amount.to_string()),
            ("currency", request.currency.to_ascii_lowercase()),
            ("customer", request.customer_ref.clone()),
            ("payment_method", request.method_ref.clone()),
            ("payment_method_types[0]", "card".to_owned()),
            ("off_session", "true".to_owned()),
            ("confirm", "true".to_owned()),
            ("statement_descriptor_suffix", request.statement.clone()),
            (&*format!("metadata[{CHARGE_MARK}]"), request.charge_id.clone()),
        ];
        let key = format!("payments-charge-{}", request.charge_id);
        let intent = match self.client.post("v1/payment_intents", &params, Some(key)).await {
            Ok(intent) => intent,
            // A declined payment was made all the same and comes with the error. After a 409 the first request is still
            // at work on it.
            Err(Failed {
                status,
                payment: Some(intent),
                ..
            }) if status != 409 => intent,
            Err(failed) => return Err(failed.error),
        };
        held_of(&intent, true)
            .filter(|held| held.charge_id.as_ref() == Some(&request.charge_id))
            .ok_or_else(|| stuck("a payment that cannot be read"))
    }

    /// `None` when Stripe holds no payment of this id.
    pub(super) async fn payment(&self, payment_ref: &str) -> Result<Option<HeldCharge>, ProviderError> {
        let intent = match self.client.get(&path_of(payment_ref), &[]).await {
            Ok(intent) => intent,
            Err(failed) if failed.missing => return Ok(None),
            Err(failed) => return Err(failed.error),
        };
        let held = held_of(&intent, false).filter(|held| held.payment_ref == payment_ref);
        held.map(Some).ok_or_else(|| unread("a payment that cannot be read"))
    }

    /// Listed and not searched: Stripe's search can lag behind by minutes and would miss a payment made just now.
    pub(super) async fn marked_payment(
        &self,
        charge_id: &str,
        customer_ref: &str,
    ) -> Result<Option<HeldCharge>, ProviderError> {
        let mut after: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut params = vec![("customer", customer_ref.to_owned()), ("limit", PAGE_LIMIT.to_string())];
            params.extend(after.take().map(|id| ("starting_after", id)));
            let page = self.client.get("v1/payment_intents", &params).await?;
            let listed = page["data"]
                .as_array()
                .ok_or_else(|| unread("a list without its data"))?;
            let marked = listed.iter().filter(|p| metadata_at(p, CHARGE_MARK) == Some(charge_id));
            let marked: Option<Vec<HeldCharge>> = marked.map(|intent| held_of(intent, false)).collect();
            let marked = marked.ok_or_else(|| unread("a payment that cannot be read"))?;
            // One is made for a charge. Of two, the money counts first.
            let found = marked.into_iter().max_by_key(|held| match held.state {
                ChargeState::Succeeded => 2,
                ChargeState::Cancelled => 0,
                _ => 1,
            });
            if found.is_some() {
                return Ok(found);
            }
            match (page["has_more"].as_bool(), listed.last().and_then(|p| str_at(p, "id"))) {
                (Some(false), _) => return Ok(None),
                (Some(true), Some(last)) => after = Some(last.to_owned()),
                _ => return Err(unread("a list that does not tell whether it goes on")),
            }
        }
        Err(unread("the customer has more payments than are listed"))
    }

    /// Sent without a key: again it does no harm, and a key would bring an outage back for a day. A payment that is paid or
    /// cancelled already is refused, so after a refusal the payment itself tells.
    pub(super) async fn cancel_payment(&self, payment_ref: &str) -> Result<HeldCharge, ProviderError> {
        let path = format!("{}/cancel", path_of(payment_ref));
        match self.client.post(&path, &[], None).await {
            Ok(intent) => held_of(&intent, false)
                .filter(|held| held.payment_ref == payment_ref)
                .ok_or_else(|| unread("a cancelled payment that cannot be read")),
            Err(Failed {
                error: error @ ProviderError::Refused(_),
                ..
            }) => self.payment(payment_ref).await?.ok_or(error),
            Err(failed) => Err(failed.error),
        }
    }
}

#[cfg(test)]
#[path = "stripe_charges_tests.rs"]
mod tests;
