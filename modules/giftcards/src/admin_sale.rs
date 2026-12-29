//! The sale of a card on its page, where an operator takes it back, and the sales whose money is not back yet on the page Gift
//! cards, where a refund that failed is tried again.

use super::card::{or_dash, plain_row, table, wide};
use super::*;
use crate::telling;
use controlplane::Row;

pub(crate) const SALE: &str = "card.sale";
pub(crate) const RETURNS: &str = "cards.returns";
pub(crate) const TAKE_BACK: &str = "take-back-gift-card-sale";
pub(crate) const REPEAT: &str = "repeat-gift-card-refund";

const TAKE_BACK_NOTE: &str =
    "The card is blocked and emptied at once, also when somebody added it to an account, and then the buyer gets the whole price \
    back the way it was paid and is told by mail. Only for a card that paid for nothing yet. It cannot be undone.";
const REPEAT_NOTE: &str =
    "The payment provider is asked again for what is not back yet. The buyer never gets more than was paid. If it fails again, \
    look at the payment at the provider first: the bank may have given the money back meanwhile.";

const SALE_SQL: &str = "\
SELECT p.id, p.state, to_char(p.paid_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS paid, \
       to_char(p.sent_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS sent, p.sendings, p.currency, r.state AS money, \
       r.last_error, \
       (SELECT string_agg(v.kind || ' ' || v.state, ', ' ORDER BY v.created_at, v.reference) \
          FROM giftcards.sale_reversals v WHERE v.purchase_id = p.id) AS went_back, \
       (SELECT COALESCE(-sum(m.amount), 0)::bigint FROM giftcards.movements m \
         WHERE m.card_id = p.card_id AND m.kind IN ('paid', 'released', 'returned')) AS spent \
  FROM giftcards.purchases p LEFT JOIN giftcards.sale_returns r ON r.purchase_id = p.id WHERE p.card_id = $1";

/// Those that failed first, then the oldest.
const RETURNS_SQL: &str = "\
SELECT r.purchase_id, p.card_id, c.number, r.amount, r.asked, p.currency, r.why, r.state, r.last_error, \
       to_char(r.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS since \
  FROM giftcards.sale_returns r JOIN giftcards.purchases p ON p.id = r.purchase_id JOIN giftcards.cards c ON c.id = p.card_id \
 WHERE r.state <> 'made' ORDER BY r.state = 'failed' DESC, r.created_at, r.purchase_id LIMIT $1";

const REPEAT_SQL: &str = "\
UPDATE giftcards.sale_returns \
   SET state = 'waiting', attempt = attempt + 1, asked = amount, turn = turn + 1, due_at = now(), last_error = NULL, ended_at = NULL \
 WHERE purchase_id = $1 AND state = 'failed' AND attempt = $2";

#[derive(sqlx::FromRow)]
struct SaleRow {
    id: String,
    state: String,
    paid: Option<String>,
    sent: Option<String>,
    sendings: i32,
    currency: String,
    money: Option<String>,
    last_error: Option<String>,
    went_back: Option<String>,
    spent: i64,
}

#[derive(sqlx::FromRow)]
struct ReturnRow {
    purchase_id: String,
    card_id: String,
    number: String,
    amount: i64,
    asked: i64,
    currency: String,
    why: String,
    state: String,
    last_error: Option<String>,
    since: String,
}

/// How the money of a sale that was taken back stands, with the reason when it is late.
pub(super) fn money_cell(state: &str, last_error: Option<String>) -> Cell {
    let shown = match state {
        "made" => badge("given back", Some(Tone::Ok)),
        "failed" => badge("failed", Some(Tone::Err)),
        _ => badge("on its way", Some(Tone::Info)),
    };
    let why = last_error.map(|why| text(CellKind::Dim, why));
    Cell {
        more: why.into_iter().collect(),
        ..shown
    }
}

pub(super) fn actions() -> [ActionDecl; 2] {
    let row = |panel: &str| ActionPoint::TableRow(panel.to_owned());
    [
        ActionDecl {
            danger: true,
            ..form_action(TAKE_BACK, row(SALE), "Take the sale back…", "refresh", take_back_form())
        },
        form_action(REPEAT, row(RETURNS), "Try again…", "refresh", repeat_form(1)),
    ]
}

fn take_back_form() -> FormSpec {
    let form = FormSpec {
        title: Some("Take the sale back".to_owned()),
        ..form(Vec::new(), "Take back and refund", TAKE_BACK_NOTE)
    };
    with_reason(form, "The buyer chose the wrong amount")
}

fn repeat_form(attempt: i32) -> FormSpec {
    FormSpec {
        title: Some("Give the money back again".to_owned()),
        revision: Some(attempt.max(0).unsigned_abs().into()),
        ..form(Vec::new(), "Try again", REPEAT_NOTE)
    }
}

fn item(item: Option<&str>) -> Result<&str, Error> {
    let id = item.filter(|id| can_be_a_card(id));
    id.ok_or_else(|| Error::invalid("giftcards: this action needs a sale"))
}

impl GiftcardsAdmin {
    pub(super) async fn sale(&self, card: &str) -> Result<PanelBody, Error> {
        let sale: Option<SaleRow> = sqlx::query_as(SALE_SQL)
            .bind(card)
            .fetch_optional(&self.pool)
            .await
            .map_err(unavailable)?;
        let Some(s) = sale else {
            return Ok(PanelBody::new(Primitive::Empty {
                title: "The card was not sold".to_owned(),
                detail: String::new(),
            }));
        };
        let state = match s.state.as_str() {
            "paid" => badge("waits for its day", Some(Tone::Info)),
            "sent" => badge("sent", Some(Tone::Ok)),
            "stranded" => badge("cannot be sent", Some(Tone::Warn)),
            "taken_back" => badge("taken back", None),
            other => badge(other, None),
        };
        let sent = Cell {
            more: (s.sendings > 1)
                .then(|| text(CellKind::Dim, format!("the last of {}", s.sendings)))
                .into_iter()
                .collect(),
            ..or_dash(CellKind::Time, s.sent)
        };
        let went_back = match s.went_back {
            Some(what) => badge(&what, Some(Tone::Warn)),
            None => or_dash(CellKind::Text, None),
        };
        let money = match &s.money {
            Some(state) => money_cell(state, s.last_error),
            None => or_dash(CellKind::Text, None),
        };
        let can_go_back = matches!(s.state.as_str(), "paid" | "sent") && s.spent == 0;
        let row = Row {
            item: Some(s.id.clone()),
            actions: can_go_back.then(|| TAKE_BACK.to_owned()).into_iter().collect(),
            ..plain_row(vec![
                text(CellKind::Mono, s.id),
                state,
                or_dash(CellKind::Time, s.paid),
                sent,
                sum(s.spent, &s.currency),
                went_back,
                money,
            ])
        };
        let columns = vec![
            column("sale", "Key of the payment", CellKind::Mono),
            column("state", "Sale", CellKind::Badge),
            column("paid", "Paid (UTC)", CellKind::Time),
            column("sent", "Code sent (UTC)", CellKind::Time),
            column("spent", "Used for orders", CellKind::Mono),
            wide("went_back", "Disputes and refunds at the provider"),
            wide("money", "Money of the sale"),
        ];
        let page = PageInfo {
            next_cursor: None,
            size: 1,
            total: Some(1),
        };
        let mut body = table(columns, vec![row], page, Noun::new("sale", "sales"));
        body.note = Some(
            "A dispute, or a refund made at the provider, blocks the card. When the bank keeps the money, what was used for orders is \
             the shop's loss. After a won dispute the card can be unblocked."
                .to_owned(),
        );
        Ok(body)
    }

    pub(super) async fn returns(&self) -> Result<PanelBody, Error> {
        let rows: Vec<ReturnRow> = sqlx::query_as(RETURNS_SQL)
            .bind(PAGE_SIZE as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(unavailable)?;
        if rows.is_empty() {
            return Ok(PanelBody::new(Primitive::Empty {
                title: "No money of a sale waits to go back".to_owned(),
                detail: String::new(),
            }));
        }
        let rows = rows.into_iter().map(|r| Row {
            actions: (r.state == "failed").then(|| REPEAT.to_owned()).into_iter().collect(),
            item: Some(r.purchase_id),
            ..plain_row(vec![
                Cell {
                    link: Some(Link::Entity(card_ref(&r.card_id))),
                    ..text(CellKind::Mono, r.number)
                },
                Cell {
                    more: (r.asked < r.amount)
                        .then(|| text(CellKind::Dim, format!("of {}", sum(r.amount, &r.currency).value)))
                        .into_iter()
                        .collect(),
                    ..sum(r.asked, &r.currency)
                },
                text(
                    CellKind::Text,
                    match r.why.as_str() {
                        "stranded" => "the buyer's account was deleted before the day",
                        "operator" => "taken back by an operator",
                        other => other,
                    },
                ),
                text(CellKind::Time, r.since),
                money_cell(&r.state, r.last_error),
            ])
        });
        let columns = vec![
            column("number", "Card", CellKind::Mono),
            column("amount", "To give back", CellKind::Mono),
            wide("why", "Why"),
            column("since", "Since (UTC)", CellKind::Time),
            wide("money", "Money"),
        ];
        let page = PageInfo {
            next_cursor: None,
            size: PAGE_SIZE as u32,
            total: None,
        };
        let mut body = table(columns, rows.collect(), page, Noun::new("sale", "sales"));
        body.note = Some(format!("At most {PAGE_SIZE}, those that failed first"));
        Ok(body)
    }

    /// The form of an action of this file; `None` for another action.
    pub(super) async fn sale_form(&self, req: &PrepareCall) -> Result<Option<FormSpec>, Error> {
        match req.action.as_str() {
            TAKE_BACK => Ok(Some(take_back_form())),
            REPEAT => {
                let attempt: Option<i32> =
                    sqlx::query_scalar("SELECT attempt FROM giftcards.sale_returns WHERE purchase_id = $1")
                        .bind(item(req.item.as_deref())?)
                        .fetch_optional(&self.pool)
                        .await
                        .map_err(unavailable)?;
                let attempt = attempt.ok_or_else(|| Error::not_found("giftcards: this sale was not taken back"))?;
                Ok(Some(repeat_form(attempt)))
            }
            _ => Ok(None),
        }
    }

    pub(super) async fn take_sale_back(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let id = item(req.item.as_deref())?;
        let reason = match reason(req) {
            Ok(reason) => reason,
            Err(wrong) => return Ok(InvokeOutcome::FieldErrors(wrong)),
        };
        let buyer = telling::buyer_of(&self.pool, &self.contacts, id).await?;
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        let outcome: String = sqlx::query_scalar("SELECT giftcards.take_sale_back($1, 'operator', $2, $3)")
            .bind(id)
            .bind(reason)
            .bind(&req.operator)
            .fetch_one(&mut *tx)
            .await
            .map_err(unavailable)?;
        match outcome.as_str() {
            "done" => {
                let told = match (buyer, &self.shop) {
                    (Some(buyer), Some(shop)) => telling::taken_back(&mut tx, &self.bus, shop, id, buyer)
                        .await
                        .map_err(|e| {
                            tracing::error!(purchase = id, error = %e, "giftcards: a sale was not taken back");
                            Error::unavailable("the sale was not taken back, try again in a moment")
                        })?,
                    _ => false,
                };
                tx.commit().await.map_err(unavailable)?;
                let told = match told {
                    true => "The buyer is told by mail.",
                    false => "The buyer could not be told by mail.",
                };
                Ok(done(
                    format!("The card is blocked and empty, and its price goes back to the buyer. {told}"),
                    None,
                ))
            }
            "already" => Ok(InvokeOutcome::NoOp {
                message: "This sale was taken back before".to_owned(),
            }),
            "used" => Err(Error::conflict(
                "giftcards: an order holds or used money of this card, or its balance was corrected, so the sale cannot be taken back",
            )),
            "closed" => Err(Error::conflict("giftcards: this card is closed for good, so the sale cannot be taken back")),
            "no such sale" => Err(Error::not_found("giftcards: no such paid sale")),
            other => {
                tracing::error!(outcome = other, "giftcards: take_sale_back gave an unknown answer");
                Err(Error::internal("giftcards: the sale was not taken back"))
            }
        }
    }

    pub(super) async fn repeat_refund(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let written = sqlx::query(REPEAT_SQL)
            .bind(item(req.item.as_deref())?)
            .bind(i32::try_from(seen(req)?).unwrap_or(0))
            .execute(&self.pool)
            .await
            .map_err(unavailable)?;
        Ok(match written.rows_affected() {
            0 => InvokeOutcome::NoOp {
                message: "Nothing to try again: this refund was tried again or is on its way already".to_owned(),
            },
            _ => done("The payment provider is asked again".to_owned(), None),
        })
    }
}

#[cfg(test)]
#[path = "admin_sale_tests.rs"]
mod tests;
