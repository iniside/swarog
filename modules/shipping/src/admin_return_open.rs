//! The form on a delivered shipment that opens a return for its customer.

use shippingapi::{ReturnPieces, ReturnReason, ReturnRequest, MAX_RETURN_NOTE_BYTES};

use super::return_page::return_link;
use super::returns::{field, field_error, form, typed};
use super::*;
use crate::order_mail_text::money;
use crate::returns::{checked_text, reason_text};
use crate::returns_operator::Opened;

pub(crate) const OPEN_RETURN: &str = "open-return";
pub(crate) const FIELD_REASON: &str = "why";
pub(crate) const FIELD_NOTE: &str = "note";
pub(crate) const LINE_PREFIX: &str = "line-";
const SUBMIT: &str = "Open the return";
const ORDER_KIND: &str = "order";

const REASONS: [ReturnReason; 7] = [
    ReturnReason::ChangedMind,
    ReturnReason::TooSmall,
    ReturnReason::TooLarge,
    ReturnReason::NotAsDescribed,
    ReturnReason::Damaged,
    ReturnReason::WrongItem,
    ReturnReason::Other,
];

pub(super) fn open_action() -> ActionDecl {
    ActionDecl {
        prepare: true,
        ..action(
            OPEN_RETURN,
            "Open a return…",
            "refresh",
            30,
            Then::Form(form(Vec::new(), SUBMIT)),
        )
    }
}

/// Names the order in the audit row of the return opened for it.
pub(super) fn order_ref(order_id: &str) -> EntityRef {
    EntityRef {
        kind: ORDER_KIND.to_string(),
        id: order_id.to_string(),
    }
}

impl ShippingAdmin {
    pub(super) async fn open_return_form(&self, item: Option<&str>) -> Result<FormSpec, Error> {
        let order = self.svc.openable(order_item(item)?).await?;
        let mut fields: Vec<Field> = order
            .lines
            .iter()
            .map(|l| Field {
                default: Some("0".to_string()),
                help: Some(format!(
                    "{} of {} bought can be returned. Paid {} each.{}",
                    l.free,
                    l.bought,
                    money(i128::from(l.paid), &order.currency, false),
                    l.extras
                )),
                ..field(&format!("{LINE_PREFIX}{}", l.index), &l.title, FieldKind::Int)
            })
            .collect();
        let reasons = REASONS.map(|r| reason_text(r).to_string()).to_vec();
        fields.push(Field {
            required: true,
            default: Some(reason_text(ReturnReason::Other).to_string()),
            ..field(FIELD_REASON, "Reason", FieldKind::Enum(reasons))
        });
        fields.push(Field {
            help: Some(format!(
                "Optional. The customer reads it with the return. At most {MAX_RETURN_NOTE_BYTES} bytes."
            )),
            ..field(FIELD_NOTE, "Note", FieldKind::Text)
        });
        Ok(FormSpec {
            revision: Some(order.returns.max(0) as u64),
            note: Some(format!(
                "Opens a return as if the customer had asked for it; accept or reject it on the Returns page. The \
                 customer can ask until {} (UTC); you can also after that day.",
                order.last_day
            )),
            ..form(fields, SUBMIT)
        })
    }

    pub(super) async fn open_return(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let order_id = order_item(req.item.as_deref())?;
        if req.entity.as_ref().is_some_and(|e| *e != order_ref(order_id)) {
            return Err(Error::invalid("shipping: the action names another order"));
        }
        let seen = req
            .expected_revision
            .and_then(|r| i64::try_from(r).ok())
            .ok_or_else(|| Error::invalid("shipping: the form carries no revision"))?;
        let mut lines = Vec::new();
        let mut line_key = FIELD_REASON;
        for (key, raw) in &req.input {
            let Some(index) = key.strip_prefix(LINE_PREFIX) else {
                continue;
            };
            line_key = key;
            let index = index
                .parse()
                .map_err(|_| Error::invalid("shipping: the form names no line of the order"))?;
            match raw.parse::<i64>() {
                Ok(0) => {}
                Ok(quantity) if quantity > 0 => lines.push(ReturnPieces { index, quantity }),
                _ => return Ok(field_error(key, "Enter a number of pieces, 0 or more")),
            }
        }
        if lines.is_empty() {
            return Ok(field_error(line_key, "Enter at least one piece to return"));
        }
        let picked = req.input.get(FIELD_REASON).map_or("", String::as_str);
        let Some(reason) = REASONS.into_iter().find(|r| reason_text(*r) == picked) else {
            return Ok(field_error(FIELD_REASON, "Pick a reason"));
        };
        let note = typed(req, FIELD_NOTE);
        if let Err(e) = checked_text("the note", MAX_RETURN_NOTE_BYTES, Some(&note)) {
            return Ok(field_error(FIELD_NOTE, e.msg));
        }
        let request = ReturnRequest {
            lines,
            reason,
            note: Some(note),
        };
        let opened = self
            .svc
            .open_for_customer(order_id, seen, &request, &req.operator)
            .await?;
        Ok(match opened {
            Opened::Done(made) => InvokeOutcome::Ok {
                message: "The return is open".to_string(),
                reveal: None,
                redirect: Some(return_link(&made.id)),
            },
            Opened::Stale { returns } => InvokeOutcome::Conflict {
                current_revision: returns.max(0) as u64,
            },
            Opened::Short { index, free } => field_error(
                &format!("{LINE_PREFIX}{index}"),
                format!("Only {free} can be returned now"),
            ),
        })
    }
}

#[cfg(test)]
#[path = "admin_return_open_tests.rs"]
mod tests;
