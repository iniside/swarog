//! A gift card that paid an order or a part of it, on the Orders page: what it paid and what became of it, its share of a
//! partial refund, and the operator's word that the card's part of a disputed order goes back to it.

use serde::Deserialize;

use super::*;
use crate::card_returns::DisputedCard;
use crate::order_cards::BY_CARD;
use crate::refund_problems::MAX_SETTLE_NOTE_BYTES;

pub(crate) const RETURN_CARD: &str = "return-gift-card";

/// The kind of a card's page, which `giftcards` declares.
const CARD_KIND: &str = "gift_card";

/// The state a disputed order is in.
const DISPUTED: &str = "chargeback";

const DISPUTE_SQL: &str = "\
SELECT state, currency, CASE WHEN paid_provider <> 'giftcards' THEN store.card_left(id) ELSE 0 END \
  FROM store.orders WHERE id = $1";

/// The card on an order, as `ORDERS_SQL` reads it.
#[derive(Debug, Deserialize)]
pub(super) struct OrderCard {
    card_id: String,
    number: Option<String>,
    amount: i64,
    state: String,
    /// What did not go back yet, beside a payment outside.
    left: i64,
    /// What goes back or went, by state.
    returns: Option<BTreeMap<String, i64>>,
}

/// How a return to a card stands.
fn return_words(state: &str) -> &str {
    match state {
        "waiting" => "goes back to it once the payment provider returned its part",
        "pending" => "is on its way back to it",
        "unclear" => "is not confirmed as given back",
        "returned" => "is back on it",
        "refused" => "cannot be given back to it",
        other => other,
    }
}

fn return_tone(state: &str) -> Option<Tone> {
    matches!(state, "unclear" | "refused").then_some(Tone::Err)
}

impl OrderCard {
    /// Whether the operator can give the card its part back: only a dispute leaves that to them.
    pub(super) fn waits_for_operator(&self, order_state: &str) -> bool {
        order_state == DISPUTED && self.left > 0
    }

    pub(super) fn cells(&self, order_state: &str, currency: &str) -> Vec<Cell> {
        let amount = money(self.amount, currency);
        let paid = match self.state.as_str() {
            "held" | "removing" => format!("{amount} held on a gift card"),
            _ => format!("{amount} from a gift card"),
        };
        let mut cells = vec![
            text(CellKind::Text, paid),
            Cell {
                link: Some(Link::Entity(EntityRef {
                    kind: CARD_KIND.to_string(),
                    id: self.card_id.clone(),
                })),
                ..text(
                    CellKind::Mono,
                    self.number.clone().unwrap_or_else(|| self.card_id.clone()),
                )
            },
        ];
        if self.state == "refused" {
            let words = "the gift cards do not confirm this payment";
            cells.push(toned(CellKind::Text, words, Some(Tone::Err)));
        }
        cells.extend(self.returns.iter().flatten().map(|(state, sum)| {
            let words = format!("{} {}", money(*sum, currency), return_words(state));
            toned(CellKind::Text, words, return_tone(state))
        }));
        if self.waits_for_operator(order_state) {
            let words = format!(
                "{} of it was not given back after the dispute",
                money(self.left, currency)
            );
            cells.push(toned(CellKind::Text, words, Some(Tone::Warn)));
        }
        cells
    }
}

/// The share of a partial refund that goes to the card, under the amount of the refund.
pub(super) fn share_cell(share: i64, state: &str, refund_state: &str, currency: &str) -> Cell {
    let share = money(share, currency);
    let words = match (state, refund_state) {
        ("waiting", "failed") => format!("{share} of it was for the gift card and did not go back"),
        _ => format!("{share} of it is the gift card's and {}", return_words(state)),
    };
    toned(CellKind::Text, words, return_tone(state))
}

pub(super) fn card_action() -> ActionDecl {
    ActionDecl {
        prepare: true,
        ..action(
            RETURN_CARD,
            ActionPoint::QueueRow(ORDERS.to_string()),
            "Give the gift card its part back…",
            "coins",
            30,
            Then::Form(form(Vec::new(), "Give back")),
        )
    }
}

impl StoreAdmin {
    pub(super) async fn return_card_form(&self, order_id: &str) -> Result<FormSpec, Error> {
        let order: Option<(String, String, Option<i64>)> = sqlx::query_as(DISPUTE_SQL)
            .bind(order_id)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        let (state, currency, left) = order.ok_or_else(|| Error::not_found("store: no such order"))?;
        let left = left.unwrap_or(0);
        if state != DISPUTED || left == 0 {
            return Err(Error::conflict(
                "store: nothing of a gift card is left to give back on this order, or it is not disputed",
            ));
        }
        Ok(FormSpec {
            title: Some("Give the gift card its part back".to_string()),
            note: Some(format!(
                "{} goes back to the gift card of the customer, once. The bank decides only about the part paid at the \
                 payment provider, and this does not change it.",
                money(left, &currency)
            )),
            reason: ReasonReq::Required,
            reason_label: Some("Why".to_string()),
            reason_hint: Some("Kept with the order and in the audit log. Write no personal details here.".to_string()),
            ..form(Vec::new(), "Give back")
        })
    }

    pub(super) async fn return_card(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let order_id = order_item(req.item.as_deref())?;
        if req.entity.as_ref().is_some_and(|e| e.id != order_id) {
            return Err(Error::invalid("store: the action names another order"));
        }
        let note = req.reason.as_deref().map(str::trim).unwrap_or_default();
        if note.is_empty() || note.len() > MAX_SETTLE_NOTE_BYTES {
            return Err(Error::invalid(format!(
                "store: say why in at most {MAX_SETTLE_NOTE_BYTES} bytes"
            )));
        }
        let nothing = match self.svc.return_card_of_dispute(order_id, &req.operator, note).await? {
            DisputedCard::Queued => return Ok(done("The gift card gets its part back")),
            DisputedCard::Refused => {
                "Refused: the gift cards do not confirm that this part was taken off the card, so nothing goes back to it. \
                 The order is among the refund problems"
            }
            DisputedCard::Standing => "Nothing more is to go back to the gift card; the order shows what became of its part",
            DisputedCard::NoCard => "No gift card paid a part of this order",
            DisputedCard::NotDisputed => "The order is not disputed; refund it instead",
        };
        Ok(InvokeOutcome::NoOp {
            message: nothing.to_string(),
        })
    }
}

/// Whether the payment came from a card alone; its reference is a key nobody knows it by.
pub(super) fn wholly_by_card(payment: &str) -> bool {
    payment.split_once(':').is_some_and(|(provider, _)| provider == BY_CARD)
}

#[cfg(test)]
#[path = "admin_order_cards_tests.rs"]
mod tests;
