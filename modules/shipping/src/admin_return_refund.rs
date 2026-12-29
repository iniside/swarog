//! The refund of a return on the Returns page and on the return's own: the operator's press and how far each refund got.

use controlplane::{decode_money, encode_field, FieldValue};

use super::return_page::whole_table;
use super::returns::{customer_words, field, field_error, form, moved_outcome, price, seen_return, words, RETURNS};
use super::*;
use crate::order_mail_text::minor_digits;
use crate::return_refunds::{RefundAmounts, REFUNDABLE};
use crate::returns_operator::{Moved, MAX_RETURN_TEXT_BYTES};

pub(crate) const RETURN_REFUNDS: &str = "return.refunds";
pub(crate) const REFUND_RETURN: &str = "refund-return";
pub(crate) const FIELD_AMOUNT: &str = "amount";
pub(crate) const FIELD_DELIVERY: &str = "delivery";
const SUBMIT: &str = "Refund";
const GIVEN_BACK_UNREAD: &str =
    " Store did not tell about the order now, so it is not known here whether a part of it \
                                 was already given back: look at its partial refunds on Shop → Orders.";

const PRESSES_SQL: &str = "\
SELECT x.state, x.last_answer, x.last_error, x.lines_amount, x.delivery_amount, \
       (SELECT s.lines_amount + s.delivery_amount FROM shipping.return_refund_card_shares s \
         WHERE s.return_id = x.return_id AND s.press = x.press AND x.state = 'failed') AS on_card, \
       to_char(x.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS asked, \
       to_char(x.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS changed \
  FROM shipping.return_refunds x WHERE x.return_id = $1 ORDER BY x.press DESC";

#[derive(sqlx::FromRow)]
struct PressRow {
    state: String,
    last_answer: Option<String>,
    last_error: Option<String>,
    lines_amount: i64,
    delivery_amount: i64,
    /// What a failed refund left on the gift card.
    on_card: Option<i64>,
    asked: String,
    changed: String,
}

/// What a return is worth and how its refunds stand: the newest press, and what the customer has back.
#[derive(sqlx::FromRow)]
pub(super) struct RefundOf {
    refund_state: Option<String>,
    refund_answer: Option<String>,
    refund_error: Option<String>,
    refund_amount: Option<i64>,
    refunded: Option<i64>,
    /// What failed refunds left on a gift card, for the products and for the delivery.
    pub(super) card_lines: i64,
    pub(super) card_delivery: i64,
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
        "lines_amount" => {
            "a part of what these pieces and their extras cost is already refunded or in a refund that is not settled; \
             look at the order's partial refunds on Shop → Orders and give back less"
                .into()
        }
        "delivery_amount" => "it is more than is left of the delivery price".into(),
        "amount" => "it is more than is left of the payment".into(),
        other => format!("store answered {:?}", words(other)),
    }
}

/// What became of one press of the refund, of `sum` in all.
fn press_text(state: &str, answer: Option<&str>, error: Option<&str>, sum: &str, order_id: &str) -> String {
    let answer = answer.unwrap_or_default();
    match state {
        "made" => format!("{sum} refunded."),
        "asking" => match error {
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
        "failed" => format!("The refund of {sum} failed, as store last reported."),
        "refused" => format!("{sum} was not refunded: {}.", refusal_text(answer)),
        other => format!("{sum}: {other}"),
    }
}

/// How far the refund of a return got; `None` while none was asked for.
pub(super) fn refund_text(r: &RefundOf, order_id: &str, currency: &str) -> Option<String> {
    let made = r.refunded.map(|sum| format!("{} refunded.", price(sum, currency)));
    let state = r.refund_state.as_deref()?;
    if state == "made" {
        return made;
    }
    let sum = price(r.refund_amount.unwrap_or(0), currency);
    let newest = press_text(
        state,
        r.refund_answer.as_deref(),
        r.refund_error.as_deref(),
        &sum,
        order_id,
    );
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

fn press_tone(state: &str) -> Tone {
    match state {
        "made" => Tone::Ok,
        "failed" | "refused" => Tone::Err,
        "parked" => Tone::Warn,
        _ => Tone::Info,
    }
}

impl ShippingAdmin {
    /// Every refund asked for the return, the newest first.
    pub(super) async fn return_refunds(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let r = self.shown_return(req).await?;
        let presses: Vec<PressRow> = sqlx::query_as(PRESSES_SQL)
            .bind(&r.id)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        if presses.is_empty() {
            return Ok(PanelBody::new(Primitive::Empty {
                title: "No refund asked for".to_string(),
                detail: "A return can be refunded once its parcel is received.".to_string(),
            }));
        }
        let rows = presses
            .into_iter()
            .map(|p| {
                let sum = price(p.lines_amount + p.delivery_amount, &r.currency);
                let mut what = press_text(
                    &p.state,
                    p.last_answer.as_deref(),
                    p.last_error.as_deref(),
                    &sum,
                    &r.order_id,
                );
                if let Some(on_card) = p.on_card.filter(|n| *n > 0) {
                    what.push_str(&format!(
                        " {} of it stays on the gift card.",
                        price(on_card, &r.currency)
                    ));
                }
                Row {
                    entity: None,
                    cells: vec![
                        toned(CellKind::Badge, words(&p.state), Some(press_tone(&p.state))),
                        text(CellKind::Mono, price(p.lines_amount, &r.currency)),
                        text(CellKind::Mono, price(p.delivery_amount, &r.currency)),
                        text(CellKind::Text, what),
                        text(CellKind::Time, p.asked),
                        text(CellKind::Time, p.changed),
                    ],
                    highlight: false,
                    item: None,
                    actions: Vec::new(),
                }
            })
            .collect();
        let columns = vec![
            column("state", "State", CellKind::Badge, Align::Left),
            column("products", "For the products", CellKind::Mono, Align::Right),
            column("delivery", "For the delivery", CellKind::Mono, Align::Right),
            Column {
                wrap: true,
                ..column("what", "What became of it", CellKind::Text, Align::Left)
            },
            column("asked", "Asked", CellKind::Time, Align::Left),
            column("changed", "Changed", CellKind::Time, Align::Left),
        ];
        Ok(whole_table(columns, rows, Some(Noun::new("refund", "refunds"))))
    }

    pub(super) async fn refund_form(&self, item: Option<&str>) -> Result<FormSpec, Error> {
        let (r, products, order) = self.return_for_form(item, takes_refund).await?;
        let kind = FieldKind::Money(vec![r.currency.clone()]);
        let (lines_left, delivery_left) = r.left_to_refund();
        let outside = match &order {
            Some(order) => self.given_back_outside(order).await?,
            None => 0,
        };
        // A return of all that was paid, without a delivery price, can have only what is left of the payment. For any
        // other one shipping does not know what the money given back was for.
        let holds_all = order.as_ref().is_some_and(|o| o.total == r.value);
        let proposed = if holds_all {
            (lines_left - outside).max(0)
        } else {
            lines_left
        };
        let worth = price(lines_left, &r.currency);
        let most = price(proposed, &r.currency);
        let amount = FieldValue::Money {
            amount: most.split(' ').next().unwrap_or_default().to_string(),
            currency: r.currency.clone(),
        };
        let already = if r.refund.card_lines + r.refund.card_delivery > 0 {
            " without what is already back on the gift card"
        } else {
            ""
        };
        let mut fields = vec![
            products,
            Field {
                default: Some(encode_field(&kind, &amount)),
                help: Some(format!(
                    "At most {most}, what the products cost with their extras{already}."
                )),
                ..field(FIELD_AMOUNT, "For the products", kind.clone())
            },
        ];
        if delivery_left > 0 {
            fields.push(Field {
                help: Some(format!(
                    "The customer paid {} for the delivery{already}. Leave it empty to give none of it back.",
                    price(delivery_left, &r.currency)
                )),
                ..field(FIELD_DELIVERY, "For the delivery", kind)
            });
        }
        let mut note =
            "The money goes back to the customer the way they paid. The return is refunded once the payment \
                        provider confirms it."
                .to_string();
        if order.is_none() {
            note.push_str(GIVEN_BACK_UNREAD);
        }
        if outside > 0 {
            note.push_str(&format!(
                " {} of this order was already given back outside its returns: look at its partial refunds on \
                 Shop → Orders.",
                price(outside, &r.currency)
            ));
            note.push_str(if holds_all {
                " The amount proposed for the products is what is left of the payment."
            } else {
                " If it was for these products or their extras, give back that much less: store refuses the full price."
            });
        }
        if r.user_gone {
            note.push_str(" The customer's account was deleted, so no text is kept or shown.");
        } else {
            fields.push(Field {
                required: proposed < lines_left,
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
        let (lines_left, delivery_left) = r.left_to_refund();
        let lines = match amount_in(req, FIELD_AMOUNT, &r.currency, lines_left) {
            Ok(lines) => lines,
            Err(why) => return Ok(field_error(FIELD_AMOUNT, why)),
        };
        let delivery = match amount_in(req, FIELD_DELIVERY, &r.currency, delivery_left) {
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
        if lines < lines_left && text.is_none() && !r.user_gone {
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
