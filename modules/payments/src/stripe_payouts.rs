//! What Stripe pays out to the bank account. The lines of a payout are the balance transactions it lists for one made by its
//! schedule, each asked for together with the payment, refund or dispute it is of. One made by hand has no such list.

use super::*;
use crate::stripe_client::PAYOUT_LINES_VERSION;

/// A line comes with its whole payment, refund or dispute, some kilobytes each, and an answer is read up to 1 MiB. With the
/// 1000 pages a reading may have, a payout can have 50 000 lines; a longer one stays open and says `no_end`.
const LINES: usize = 50;

/// The payout as the border knows it. One that is not by hand and has no list yet is not ready.
pub(super) fn held_payout(payout: &Value) -> Result<HeldPayout, ProviderError> {
    let read = || {
        let state = match str_at(payout, "status")? {
            "failed" | "canceled" => PayoutState::Failed,
            _ if str_at(payout, "reconciliation_status") == Some("completed") => PayoutState::Ready,
            _ => PayoutState::NotReady,
        };
        Some(HeldPayout {
            payout_ref: str_at(payout, "id").filter(|id| !id.is_empty())?.to_owned(),
            net: payout["amount"].as_i64()?,
            currency: str_at(payout, "currency")?.to_ascii_uppercase(),
            arrives_at: payout["arrival_date"].as_i64()?,
            state,
            by_hand: !payout["automatic"].as_bool()?,
        })
    };
    read().ok_or_else(|| unread("a payout that cannot be read"))
}

/// By Stripe's `reporting_category`, as a dispute, a won one and some failed refunds all have the type `adjustment`. The type,
/// with what the movement is of and its direction, tells only when the category has no word here.
fn kind_of(moved: &Value) -> PayoutLineKind {
    use PayoutLineKind::*;
    match str_at(moved, "reporting_category").unwrap_or_default() {
        "charge" => return Payment,
        "refund" => return Refund,
        "refund_failure" => return RefundFailed,
        "dispute" => return Dispute,
        "dispute_reversal" => return DisputeReturned,
        "fee" | "tax" => return Fee,
        // Of the type `refund` or `payment_failure_refund`, but nobody was given a refund.
        "partial_capture_reversal" | "charge_failure" => return Other,
        _ => {}
    }
    let back = moved["amount"].as_i64().is_some_and(|amount| amount > 0);
    let of = str_at(&moved["source"], "object").unwrap_or_default();
    match (str_at(moved, "type").unwrap_or_default(), of) {
        ("charge" | "payment", _) => Payment,
        ("refund" | "payment_refund", _) if !back => Refund,
        ("refund" | "payment_refund" | "refund_failure", _) | ("adjustment", "refund") => RefundFailed,
        ("adjustment", "dispute") if back => DisputeReturned,
        ("adjustment", "dispute") => Dispute,
        ("stripe_fee" | "stripe_fx_fee" | "tax_fee", _) => Fee,
        _ => Other,
    }
}

/// Whether the movement is a line of the payout: one of the balance that is paid out, and not the payout itself. Another
/// payout can be a line, as one by hand that left before.
fn is_line(moved: &Value, payout_ref: &str) -> bool {
    let kind = str_at(moved, "type");
    let paid_out = match str_at(moved, "balance_type") {
        Some(balance) => balance == "payments",
        None => !matches!(kind, Some("reserve_hold" | "reserve_release")),
    };
    let itself = kind == Some("payout") && id_of(&moved["source"]).is_none_or(|id| id == payout_ref);
    paid_out && !itself
}

/// Whether `id`, all that came of a source, names a charge, refund or dispute, which all have a payment.
fn has_payment(id: &str) -> bool {
    ["ch_", "py_", "re_", "pyr_", "dp_", "du_"]
        .iter()
        .any(|kind| id.starts_with(kind))
}

fn line_of(moved: &Value) -> Result<PayoutLine, NoPayouts> {
    let source = &moved["source"];
    let kind = kind_of(moved);
    // Closed without its payment, the line would never find its order.
    let bare = source.as_str().is_some_and(|id| match kind {
        PayoutLineKind::Fee => false,
        PayoutLineKind::Other => has_payment(id),
        _ => true,
    });
    if bare {
        let why = "a line came without its payment, refund or dispute; the key has to read charges and disputes";
        return Err(NoPayouts {
            trouble: PayoutTrouble::NoRight,
            error: unread(why),
        });
    }
    let object = str_at(source, "object").filter(|object| matches!(*object, "charge" | "refund" | "dispute"));
    let of = object.map(|_| source);
    let read = || {
        let category = str_at(moved, "reporting_category").unwrap_or("no category");
        Some(PayoutLine {
            line_ref: str_at(moved, "id").filter(|id| !id.is_empty())?.to_owned(),
            kind,
            provider_kind: format!("{} ({category})", str_at(moved, "type")?),
            amount: moved["amount"].as_i64()?,
            fee: moved["fee"].as_i64()?,
            net: moved["net"].as_i64()?,
            own_amount: of.and_then(|of| of["amount"].as_i64()?.checked_abs()),
            own_currency: of.and_then(|of| str_at(of, "currency")).map(str::to_ascii_uppercase),
            payment_ref: of.and_then(|of| id_of(&of["payment_intent"])).map(str::to_owned),
            refund_ref: of
                .filter(|_| object == Some("refund"))
                .and_then(id_of)
                .map(str::to_owned),
            charge_id: of.and_then(|of| metadata_at(of, CHARGE_MARK)).map(str::to_owned),
            made_at: moved["created"].as_i64()?,
        })
    };
    read().ok_or_else(|| unread("a line of a payout that cannot be read").into())
}

impl StripeProvider {
    pub(super) async fn payouts_listed(&self, since: i64, after: Option<&str>) -> Result<PayoutList, NoPayouts> {
        let since = since.to_string();
        let of = ("created[gte]", since.as_str());
        let (listed, next) = self.client.page("v1/payouts", of, after.map(str::to_owned)).await?;
        let payouts = listed.iter().map(held_payout).collect::<Result<_, _>>()?;
        Ok(PayoutList { payouts, next })
    }

    pub(super) async fn payout_lines(&self, payout_ref: &str, after: Option<&str>) -> Result<PayoutPage, NoPayouts> {
        let of = vec![
            ("payout", payout_ref.to_owned()),
            ("expand[]", "data.source".to_owned()),
        ];
        let path = "v1/balance_transactions";
        let after = after.map(str::to_owned);
        let asked = self.client.page_in(PAYOUT_LINES_VERSION, path, of, LINES, after);
        let (moved, next) = asked.await?;
        let lines = moved.iter().filter(|moved| is_line(moved, payout_ref));
        let lines = lines.map(line_of).collect::<Result<_, _>>()?;
        Ok(PayoutPage { lines, next })
    }
}

#[cfg(test)]
#[path = "stripe_payouts_tests.rs"]
mod tests;
