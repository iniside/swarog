//! Money that goes back at Stripe: refunds, ours with our mark in their metadata, and disputes.

use super::*;

/// The id, payment, amount and currency of a refund or a dispute.
fn read_return(object: &Value) -> Option<(String, String, i64, String)> {
    Some((
        str_at(object, "id").filter(|id| !id.is_empty())?.to_owned(),
        object.get("payment_intent").and_then(id_of)?.to_owned(),
        object["amount"].as_i64().filter(|amount| *amount > 0)?,
        str_at(object, "currency")?.to_ascii_uppercase(),
    ))
}

/// The refund as the border knows it; `None` when something it needs cannot be read.
fn read_refund(refund: &Value) -> Option<HeldRefund> {
    let state = match str_at(refund, "status")? {
        "pending" | "requires_action" => RefundState::Pending,
        "succeeded" => RefundState::Made,
        "failed" | "canceled" => RefundState::Failed,
        _ => return None,
    };
    let (refund_ref, payment_ref, amount, currency) = read_return(refund)?;
    Some(HeldRefund {
        refund_ref,
        refund_id: metadata_at(refund, REFUND_MARK).map(str::to_owned),
        payment_ref,
        amount,
        currency,
        state,
    })
}

pub(super) fn held_refund(refund: &Value) -> Result<HeldRefund, ProviderError> {
    read_refund(refund).ok_or_else(|| unread("a refund that cannot be read"))
}

/// `Ok(None)` for one that has taken no money: a question of the bank, or what was settled before it became a dispute.
pub(super) fn held_dispute(dispute: &Value) -> Result<Option<HeldDispute>, ProviderError> {
    let unread = || unread("a dispute that cannot be read");
    let state = match str_at(dispute, "status").ok_or_else(unread)? {
        "warning_needs_response" | "warning_under_review" | "warning_closed" => return Ok(None),
        "needs_response" | "under_review" | "appeal_needs_response" | "appeal_under_review" => DisputeState::Opened,
        "won" => DisputeState::Won,
        "lost" => DisputeState::Lost,
        // The word does not say whether money was taken before, but its movements do.
        "prevented" => {
            let moves = dispute["balance_transactions"].as_array().ok_or_else(unread)?;
            let amounts: Option<Vec<i64>> = moves.iter().map(|m| m["amount"].as_i64()).collect();
            let amounts = amounts.ok_or_else(unread)?;
            match amounts.iter().sum::<i64>() {
                _ if amounts.is_empty() => return Ok(None),
                ..0 => DisputeState::Lost,
                _ => DisputeState::Won,
            }
        }
        _ => return Err(unread()),
    };
    let (dispute_ref, payment_ref, amount, currency) = read_return(dispute).ok_or_else(unread)?;
    Ok(Some(HeldDispute {
        dispute_ref,
        payment_ref,
        amount,
        currency,
        state,
    }))
}

/// Whether the refund or dispute can be one of a payment made here: each of those is a payment intent.
pub(super) fn can_be_ours(object: &Value) -> bool {
    object.get("payment_intent").and_then(id_of).is_some() || metadata_at(object, REFUND_MARK).is_some()
}

impl StripeProvider {
    /// The same request every time under one key, so a repeat within a day is given the first answer again.
    pub(super) async fn make_refund(&self, request: &RefundRequest) -> Result<HeldRefund, ProviderError> {
        let params = [
            ("payment_intent", request.payment_ref.clone()),
            ("amount", request.amount.to_string()),
            (&*format!("metadata[{REFUND_MARK}]"), request.refund_id.clone()),
        ];
        let key = format!("payments-refund-{}", request.refund_id);
        let refund = self.client.post("v1/refunds", &params, Some(key)).await?;
        read_refund(&refund)
            .filter(|held| {
                held.refund_id.as_ref() == Some(&request.refund_id) && held.payment_ref == request.payment_ref
            })
            .ok_or_else(|| stuck("a refund that cannot be read"))
    }

    /// Everything of the payment under `path`; an error unless the whole list was read.
    async fn all_of(&self, path: &str, payment_ref: &str) -> Result<Vec<Value>, ProviderError> {
        let mut all = Vec::new();
        let mut after = None;
        for _ in 0..MAX_PAGES {
            let (listed, next) = self.client.page(path, ("payment_intent", payment_ref), after).await?;
            if listed
                .iter()
                .any(|o| o.get("payment_intent").and_then(id_of) != Some(payment_ref))
            {
                return Err(unread("a list with something of another payment"));
            }
            all.extend(listed);
            if next.is_none() {
                return Ok(all);
            }
            after = next;
        }
        Err(unread("more went back of the payment than is listed"))
    }

    pub(super) async fn refunds_listed(&self, payment_ref: &str) -> Result<Vec<HeldRefund>, ProviderError> {
        let refunds = self.all_of("v1/refunds", payment_ref).await?;
        refunds.iter().map(held_refund).collect()
    }

    pub(super) async fn disputes_listed(&self, payment_ref: &str) -> Result<Vec<HeldDispute>, ProviderError> {
        let disputes = self.all_of("v1/disputes", payment_ref).await?;
        disputes.iter().filter_map(|d| held_dispute(d).transpose()).collect()
    }
}

#[cfg(test)]
#[path = "stripe_returns_tests.rs"]
mod tests;
