//! The refund of a return on the Returns page: the operator's press and how far each refund got.

use controlplane::{decode_money, encode_field, FieldValue};

use super::returns::{customer_words, field, field_error, form, moved_outcome, price, seen_return, words, RETURNS};
use super::*;
use crate::order_mail_text::{minor_digits, money};
use crate::return_refunds::{RefundAmounts, REFUNDABLE};
use crate::returns_operator::{Moved, MAX_RETURN_TEXT_BYTES};

pub(crate) const REFUND_RETURN: &str = "refund-return";
pub(crate) const FIELD_AMOUNT: &str = "amount";
pub(crate) const FIELD_DELIVERY: &str = "delivery";
const SUBMIT: &str = "Refund";

/// What a return is worth and how its refunds stand: the newest press, and the sum of those that were made.
#[derive(sqlx::FromRow)]
pub(super) struct RefundOf {
    delivery_price: i64,
    refund_state: Option<String>,
    refund_answer: Option<String>,
    refund_error: Option<String>,
    refund_amount: Option<i64>,
    refunded: Option<i64>,
}

pub(super) fn refund_action() -> ActionDecl {
    ActionDecl {
        point: ActionPoint::QueueRow(RETURNS.to_string()),
        danger: true,
        prepare: true,
        ..action(
            REFUND_RETURN,
            "Refund…",
            "coins",
            25,
            Then::Form(form(Vec::new(), SUBMIT)),
        )
    }
}

pub(super) fn takes_refund(state: &str) -> bool {
    state == REFUNDABLE
}

/// Why store asks for nothing, as the operator reads it.
fn refusal_text(why: &str) -> String {
    match why {
        "charged_back" => "the payment was charged back".into(),
        "whole_refund" => "a refund of the whole payment was requested".into(),
        "given_back" => "the whole payment was given back".into(),
        "not_paid" => "the order is not paid".into(),
        "unknown_order" => "store does not know the order".into(),
        "quantity" => {
            "some of these pieces are already refunded or in a refund that is not settled; look at the order's \
                       partial refunds on Shop → Orders"
                .into()
        }
        "delivery_amount" => "it is more than is left of the delivery price".into(),
        "amount" => "it is more than is left of the payment".into(),
        other => format!("store answered {:?}", words(other)),
    }
}

/// How far the refund of a return got; `None` while none was asked for.
pub(super) fn refund_text(r: &RefundOf, order_id: &str, currency: &str) -> Option<String> {
    let made = r.refunded.map(|sum| format!("{} refunded.", price(sum, currency)));
    let sum = price(r.refund_amount.unwrap_or(0), currency);
    let answer = r.refund_answer.as_deref().unwrap_or_default();
    let newest = match r.refund_state.as_deref()? {
        "made" => return made,
        "asking" => match &r.refund_error {
            None => format!("{sum} asked for; store has not answered yet."),
            Some(e) => format!("{sum} asked for; store does not answer and is asked again. Last error: {e}"),
        },
        "asked" if matches!(answer, "made" | "failed") => {
            format!("{sum} {answer} as store has it; the return follows with store's event.")
        }
        "asked" => format!("{sum} accepted by store, which waits for the payment provider."),
        "parked" => format!(
            "{sum} waits for an operator: it is not known whether the provider made it. Look it up on Shop → Orders, \
             Partial refunds, order {order_id}."
        ),
        "failed" => format!("The refund of {sum} failed, and no money was given back by it."),
        "refused" => format!("{sum} was not refunded: {}.", refusal_text(answer)),
        other => format!("{sum}: {other}"),
    };
    Some(match made {
        Some(made) => format!("{made} {newest}"),
        None => newest,
    })
}

/// An amount as typed, in units of `currency`, as its minor units.
pub(crate) fn typed_minor(raw: &str, currency: &str) -> Option<i64> {
    let digits = minor_digits(currency);
    let (whole, part) = raw.trim().split_once('.').unwrap_or((raw.trim(), ""));
    let numeric = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !numeric(whole) || !numeric(part) || part.len() > digits as usize {
        return None;
    }
    let part: i64 = format!("{part:0<width$}0", width = digits as usize).parse().ok()?;
    whole
        .parse::<i64>()
        .ok()?
        .checked_mul(10i64.pow(digits))?
        .checked_add(part / 10)
}

/// The amount in a money field; a blank one is zero.
fn amount_in(req: &InvokeCall, key: &str, currency: &str, most: i64) -> Result<i64, String> {
    let Some(raw) = req.input.get(key).filter(|raw| !raw.is_empty()) else {
        return Ok(0);
    };
    let (typed, paid_in) = decode_money(raw).map_err(|_| "Enter the amount".to_string())?;
    if paid_in != currency {
        return Err(format!("The order was paid in {currency}"));
    }
    typed_minor(&typed, currency)
        .filter(|n| *n <= most)
        .ok_or_else(|| format!("Enter an amount from 0 to {}", price(most, currency)))
}

impl ShippingAdmin {
    pub(super) async fn refund_form(&self, item: Option<&str>) -> Result<FormSpec, Error> {
        let (r, products) = self.return_for_form(item, takes_refund).await?;
        let kind = FieldKind::Money(vec![r.currency.clone()]);
        let worth = money(i128::from(r.value), &r.currency, false);
        let full = FieldValue::Money {
            amount: worth.split(' ').next().unwrap_or_default().to_string(),
            currency: r.currency.clone(),
        };
        let mut fields = vec![
            products,
            Field {
                default: Some(encode_field(&kind, &full)),
                help: Some(format!("At most {worth}, what the products cost.")),
                ..field(FIELD_AMOUNT, "For the products", kind.clone())
            },
        ];
        if r.refund.delivery_price > 0 {
            fields.push(Field {
                help: Some(format!(
                    "The customer paid {} for the delivery. Leave it empty to give none of it back.",
                    price(r.refund.delivery_price, &r.currency)
                )),
                ..field(FIELD_DELIVERY, "For the delivery", kind)
            });
        }
        let mut note =
            "The money goes back to the customer the way they paid. The return is refunded once the payment \
                        provider confirms it."
                .to_string();
        if r.user_gone {
            note.push_str(" The customer's account was deleted, so no text is kept or shown.");
        } else {
            fields.push(Field {
                help: Some(format!(
                    "Required when the amount for the products is lower than {worth}. The customer reads this text \
                     with the return. At most {MAX_RETURN_TEXT_BYTES} bytes."
                )),
                ..field(returns::FIELD_TEXT, "Reason for a lower amount", FieldKind::Text)
            });
        }
        Ok(FormSpec {
            hidden: BTreeMap::from([(returns::FIELD_STATE.to_string(), r.state)]),
            revision: Some(r.changes.max(0) as u64),
            note: Some(note),
            ..form(fields, SUBMIT)
        })
    }

    pub(super) async fn refund_return(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let seen = seen_return(req)?;
        let r = self
            .find_return(seen.id)
            .await?
            .ok_or_else(|| Error::not_found("shipping: no such return"))?;
        let lines = match amount_in(req, FIELD_AMOUNT, &r.currency, r.value) {
            Ok(lines) => lines,
            Err(why) => return Ok(field_error(FIELD_AMOUNT, why)),
        };
        let delivery = match amount_in(req, FIELD_DELIVERY, &r.currency, r.refund.delivery_price) {
            Ok(delivery) => delivery,
            Err(why) => return Ok(field_error(FIELD_DELIVERY, why)),
        };
        if lines == 0 && delivery == 0 {
            return Ok(field_error(FIELD_AMOUNT, "Enter an amount above zero"));
        }
        let text = match customer_words(req) {
            Ok(text) => text,
            Err(why) => return Ok(field_error(returns::FIELD_TEXT, why)),
        };
        if lines < r.value && text.is_none() && !r.user_gone {
            return Ok(field_error(
                returns::FIELD_TEXT,
                "A lower amount needs a reason, which the customer reads",
            ));
        }
        let amounts = RefundAmounts { lines, delivery };
        let moved = self
            .svc
            .press_refund(&seen, amounts, &req.operator, text.as_deref())
            .await?;
        let mut message = format!("A refund of {} is asked for", price(lines + delivery, &r.currency));
        if matches!(moved, Moved::Done { user_gone: true }) && text.is_some() {
            message.push_str(". The customer's account was deleted, so the text was not kept");
        }
        Ok(moved_outcome(moved, message))
    }
}

#[cfg(test)]
#[path = "admin_return_refund_tests.rs"]
mod tests;
