//! The operator's side of partial refunds on the Orders page: their list, the lookup of a parked one, the refund of
//! an amount, and the word that a refund problem was dealt with.

use std::time::Duration;

use controlplane::decode_money;
use storeapi::RefundRefusal;

use super::order_cards::share_cell;
use super::refund_extras::{RefundableExtras, FIELD_EXTRAS, REFUND_ORDER_AMOUNT};
use super::*;
use crate::partial_refunds::{NotAsked, PartialRefundRequest, PartialRefundState};
use crate::refund_problems::{OpenProblems, RefundProblem, SettleOutcome, MAX_SETTLE_NOTE_BYTES};

pub(super) const PARTIALS: &str = "orders.partial-refunds";
pub(crate) const REFUND_AMOUNT: &str = "refund-amount";
pub(crate) const LOOK_UP_REFUND: &str = "look-up-refund";
pub(crate) const SETTLE_PROBLEMS: &str = "settle-refund-problems";

pub(crate) const FIELD_SUM: &str = "sum";
const FIELD_OPEN: &str = "open";
pub(crate) const FIELD_SEEN: &str = "seen";

pub(super) const ORDER_KIND: &str = "order";
const KEY_PREFIX: &str = "admin:";

/// A provider call may take longer than the portal waits for the answer.
const LOOK_UP_DEADLINE: Duration = Duration::from_secs(8);

/// The most bytes of the open problems a form shows; its input is capped.
const MAX_OPEN_TEXT_BYTES: usize = 3_000;

const LIST_NOTE: &str = "A parked refund keeps its amount taken until the provider says what became of it. Refunds of \
                         an amount are on the newest refund of each order; the first one of an order with extras is on \
                         the order.";

const PARTIALS_SQL: &str = "\
SELECT r.id, r.order_id, n.number, r.lines_amount + r.delivery_amount, r.currency, r.state, \
       to_char(r.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
       to_char(r.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), r.last_error, \
       o.state IN ('paid', 'fulfilled') \
         AND NOT EXISTS (SELECT 1 FROM store.partial_refunds l \
                          WHERE l.order_id = r.order_id AND (l.created_at, l.id) > (r.created_at, r.id)) \
         AND o.total > (SELECT p.taken FROM store.refunded_in_parts(o.id) p), \
       count(*) OVER (), t.amount, t.state \
  FROM store.partial_refunds r JOIN store.orders o ON o.id = r.order_id \
  LEFT JOIN store.card_returns t ON t.order_id = r.order_id AND t.part = r.id \
  LEFT JOIN store.order_numbers n ON n.order_id = o.id \
 WHERE $1::text IS NULL OR o.id ILIKE $1 OR n.number ILIKE $1 OR o.user_id ILIKE $1 OR r.payment_ref ILIKE $1 \
 ORDER BY r.state = 'parked' DESC, r.created_at DESC, r.id DESC LIMIT $2";

type PartialRow = (
    String,
    String,
    Option<String>,
    i64,
    String,
    String,
    String,
    String,
    Option<String>,
    bool,
    i64,
    Option<i64>,
    Option<String>,
);

/// The order itself, or the one behind the partial refund, with what is left to refund, what the provider returned
/// outside the store, and what of the payment at the provider and of the gift card beside it is left.
const ORDER_OF_REFUND_SQL: &str = "\
SELECT o.id, n.number, o.currency, \
       (o.total - (SELECT p.taken FROM store.refunded_in_parts(o.id) p))::bigint, \
       COALESCE((SELECT t.outside_amount FROM store.returned_payments t \
                  WHERE t.provider = o.paid_provider AND t.payment_ref = o.payment_ref), 0), \
       p.provider_left, p.card_left \
  FROM store.orders o \
  LEFT JOIN LATERAL store.left_of_parts(o.id, '') p ON true \
  LEFT JOIN store.order_numbers n ON n.order_id = o.id \
 WHERE o.id = CASE WHEN $2 THEN $1 ELSE (SELECT r.order_id FROM store.partial_refunds r WHERE r.id = $1) END";

struct RefundedOrder {
    id: String,
    name: String,
    currency: String,
    left: i64,
    outside: i64,
    /// Of the payment at the provider and of the card beside it; without a card there is none of these.
    parts: Option<(i64, i64)>,
    extras: Option<RefundableExtras>,
}

pub(super) fn refund_actions() -> [ActionDecl; 4] {
    let refund_amount = |id: &str, point: ActionPoint, order: i32| ActionDecl {
        danger: true,
        prepare: true,
        ..action(
            id,
            point,
            "Refund an amount…",
            "coins",
            order,
            Then::Form(form(Vec::new(), "Refund")),
        )
    };
    [
        refund_amount(REFUND_AMOUNT, ActionPoint::TableRow(PARTIALS.to_string()), 10),
        refund_amount(REFUND_ORDER_AMOUNT, ActionPoint::QueueRow(ORDERS.to_string()), 30),
        action(
            LOOK_UP_REFUND,
            ActionPoint::TableRow(PARTIALS.to_string()),
            "Look up at the provider",
            "refresh",
            20,
            Then::Invoke,
        ),
        ActionDecl {
            prepare: true,
            ..action(
                SETTLE_PROBLEMS,
                ActionPoint::QueueRow(ORDERS.to_string()),
                "Refund problem handled…",
                "check",
                20,
                Then::Form(form(Vec::new(), "Mark as handled")),
            )
        },
    ]
}

/// An amount above zero as typed, in units with at most two decimals, as minor units.
pub(crate) fn minor_units(raw: &str) -> Option<i64> {
    typed_units(raw).filter(|n| *n > 0)
}

/// As [`minor_units`], and zero too.
pub(super) fn typed_units(raw: &str) -> Option<i64> {
    let (whole, cents) = raw.trim().split_once('.').unwrap_or((raw.trim(), ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(cents) || cents.len() > 2 {
        return None;
    }
    let minor = whole.parse::<i64>().ok()?.checked_mul(100)?;
    minor.checked_add(format!("{cents:0<2}").parse().ok()?)
}

fn problem_line(p: &RefundProblem) -> String {
    let amount = match (p.amount, &p.currency) {
        (Some(a), Some(c)) => money(a, c),
        _ => "an unknown amount".to_string(),
    };
    let what = match p.kind.as_str() {
        "part_unclear" => format!("Partial refund of {amount}: it is not clear whether the provider made it."),
        "part_failed" => format!("Partial refund of {amount}: failed, and not repeated."),
        "whole_parked" => format!("Refund of the whole payment, {amount}: not confirmed."),
        "rest_left" => format!(
            "A part was refunded, so the refund of the whole payment cannot be made. {amount} is left; refund it as an \
             amount."
        ),
        "mismatch_parked" => format!("Refund of a mismatched payment, {amount}: not confirmed."),
        "outside" => format!("The provider returned {amount} outside the store's refunds."),
        "returned_unclear" => {
            format!("The provider reports the payment of {amount} as returned, and its refunds cannot be read.")
        }
        "card_refused" => {
            format!(
                "A gift card paid {amount} of the order, but the gift cards do not say that it was taken off the card."
            )
        }
        "card_kept" => {
            format!("The provider returned its part of the payment. {amount} paid with a gift card was not given back.")
        }
        "card_return_refused" => {
            format!("{amount} of the order was paid with a gift card and cannot be given back to it.")
        }
        "card_return_unclear" => format!(
            "{amount} of the order is to go back to a gift card, and the gift cards do not confirm it. They are asked again until \
             this is marked as handled, so check the card before paying it another way."
        ),
        "card_not_released" => {
            format!("A gift card is not on the order any more, but the gift cards say that {amount} was taken off it for good.")
        }
        other => format!("{other}: {amount}."),
    };
    match p.detail.as_deref().filter(|d| !d.is_empty()) {
        Some(detail) => format!("{what} Last answer: {detail}"),
        None => what,
    }
}

fn open_text(problems: &[RefundProblem]) -> String {
    if problems.is_empty() {
        return "Nothing is open any more; saving only clears the flag.".to_string();
    }
    shortened(problems.iter().map(problem_line).collect::<Vec<_>>().join("\n"))
}

pub(super) fn shortened(mut out: String) -> String {
    if out.len() > MAX_OPEN_TEXT_BYTES {
        out.truncate(out.floor_char_boundary(MAX_OPEN_TEXT_BYTES));
        out.push('…');
    }
    out
}

fn settle_form(open: &OpenProblems) -> FormSpec {
    let shown = Field {
        kind: FieldKind::Text,
        required: false,
        readonly: true,
        mono: false,
        default: Some(open_text(&open.problems)),
        ..string_field(FIELD_OPEN, "Open now")
    };
    FormSpec {
        hidden: BTreeMap::from([(FIELD_SEEN.to_string(), open.seen.clone())]),
        note: Some(
            "This moves no money and frees none: a parked refund keeps its amount taken. A gift card that did not answer \
             is not asked again. A problem that changes later is shown again."
                .to_string(),
        ),
        reason: ReasonReq::Required,
        reason_label: Some("What was done".to_string()),
        reason_hint: Some("Kept with the order and in the audit log. Write no personal details here.".to_string()),
        ..form(vec![shown], "Mark as handled")
    }
}

fn refund_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|s| !s.is_empty())
        .ok_or_else(|| Error::invalid("store: this action needs a partial refund"))
}

impl StoreAdmin {
    pub(super) async fn partial_refunds(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let rows: Vec<PartialRow> = sqlx::query_as(PARTIALS_SQL)
            .bind(search(req).as_deref())
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let total = rows.first().map_or(0, |r| r.10);
        let table = DataTable {
            columns: vec![
                column("order", "Order", CellKind::Mono, Align::Left),
                column("amount", "Amount", CellKind::Mono, Align::Right),
                column("state", "State", CellKind::Badge, Align::Left),
                column("requested", "Requested", CellKind::Time, Align::Left),
                column("changed", "Changed", CellKind::Time, Align::Left),
                Column {
                    wrap: true,
                    ..column("error", "Failure", CellKind::Mono, Align::Left)
                },
            ],
            rows: rows.into_iter().map(partial_row).collect(),
            page: PageInfo {
                next_cursor: None,
                size: LIST_CAP as u32,
                total: Some(total.max(0) as u64),
            },
            filters: Vec::new(),
            search_placeholder: Some("Order id or number, user or payment ref".to_string()),
            selectable: false,
            list_columns_for: None,
            list_columns_at: 0,
            item_noun: Some(Noun::new("refund", "refunds")),
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.foot = Some(LIST_NOTE.to_string());
        Ok(body)
    }

    /// The order the action `by` refunds an amount of: its item is the order or one of its partial refunds.
    async fn order_to_refund(&self, by: &str, item: &str) -> Result<RefundedOrder, Error> {
        type OrderOfRefund = (String, Option<String>, String, i64, i64, Option<i64>, Option<i64>);
        let by_order = by == REFUND_ORDER_AMOUNT;
        let row: Option<OrderOfRefund> = sqlx::query_as(ORDER_OF_REFUND_SQL)
            .bind(item)
            .bind(by_order)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        let (id, number, currency, left, outside, at_provider, on_card) =
            row.ok_or_else(|| Error::not_found("store: no such order or partial refund"))?;
        let extras = self.refundable_extras(&id).await?;
        if by_order && extras.is_none() {
            return Err(Error::conflict(
                "store: an order without extras is refunded by amount only beside a partial refund",
            ));
        }
        Ok(RefundedOrder {
            name: number.unwrap_or_else(|| id.clone()),
            id,
            currency,
            left,
            outside,
            parts: at_provider.zip(on_card).filter(|(_, on_card)| *on_card > 0),
            extras,
        })
    }

    pub(super) async fn refund_amount_form(&self, by: &str, item: Option<&str>) -> Result<FormSpec, Error> {
        let order = self.order_to_refund(by, refund_item(item)?).await?;
        if order.left <= 0 {
            return Err(Error::conflict("store: nothing is left to refund on this order"));
        }
        let outside = if order.outside > 0 {
            format!(
                " The provider also returned {} outside the store; it refuses more than it still holds.",
                money(order.outside, &order.currency)
            )
        } else {
            String::new()
        };
        let parts = match order.parts {
            None => String::new(),
            Some((0, on_card)) => format!(" It goes to the gift card, up to {}.", money(on_card, &order.currency)),
            Some((at_provider, on_card)) => format!(
                " The payment provider gives back the first {}, and what is above that, up to {}, goes to the gift card.",
                money(at_provider, &order.currency),
                money(on_card, &order.currency)
            ),
        };
        let mut fields = vec![
            Field {
                kind: FieldKind::Money(vec![order.currency.clone()]),
                help: Some(format!("At most {}.{parts}", money(order.left, &order.currency))),
                ..string_field(FIELD_SUM, "Amount")
            },
            Field {
                kind: FieldKind::RequestId,
                required: false,
                readonly: true,
                ..string_field("request_id", "Request id")
            },
        ];
        let mut sold = String::new();
        if let Some(extras) = &order.extras {
            fields.insert(1, extras.field(&order.currency));
            sold = extras.note(&order.currency);
        }
        Ok(FormSpec {
            title: Some(format!("Refund an amount of order {}", order.name)),
            note: Some(format!(
                "The amount names no products, and the parcel and the ERP order stay as they are. One form is one \
                 refund, also when it is sent twice.{outside}{sold}"
            )),
            reason: ReasonReq::Optional,
            reason_label: Some("Why".to_string()),
            reason_hint: Some("Kept in the audit log. Write no personal details here.".to_string()),
            ..form(fields, "Refund")
        })
    }

    /// Asks for the refund under the form's key. The store keeps a refusal under that key, so the outcome of one
    /// ends the form: the next one opens with a new key.
    pub(super) async fn refund_amount(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let request_id = req
            .request_id
            .as_deref()
            .filter(|r| !r.is_empty())
            .ok_or_else(|| Error::invalid("store: a refund needs the request id of its form"))?;
        let order = self
            .order_to_refund(&req.action, refund_item(req.item.as_deref())?)
            .await?;
        if req
            .entity
            .as_ref()
            .is_some_and(|e| e.kind != ORDER_KIND || e.id != order.id)
        {
            return Err(Error::invalid("store: the refund belongs to another order"));
        }
        let wrong =
            |field: &str, words: String| Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(field.to_string(), words)])));
        let refused = |words: String| wrong(FIELD_SUM, words);
        let Ok((typed, currency)) = decode_money(req.input.get(FIELD_SUM).map_or("", String::as_str)) else {
            return refused("Enter the amount".to_string());
        };
        if currency != order.currency {
            return refused(format!("The order was paid in {}", order.currency));
        }
        let Some(amount) = minor_units(&typed) else {
            return refused("Enter an amount above zero with at most two decimals, such as 19.00".to_string());
        };
        let extras = order.extras.as_ref();
        let extras_amount = match extras.map(|e| e.typed(&req.input, amount, &currency)).transpose() {
            Ok(extras_amount) => extras_amount,
            Err(words) => return wrong(FIELD_EXTRAS, words),
        };
        let request = PartialRefundRequest {
            order_id: order.id,
            key: format!("{KEY_PREFIX}{request_id}"),
            lines: Vec::new(),
            lines_amount: amount,
            delivery_amount: 0,
            extras_amount,
        };
        let shown = money(amount, &currency);
        match self.svc.request_partial_refund(&request).await {
            Ok(_) => Ok(done(format!("Refund of {shown} of order {} requested", order.name))),
            Err(NotAsked::Refused {
                reason: RefundRefusal::KeyUsed,
                ..
            }) => Ok(InvokeOutcome::NoOp {
                message:
                    "This form was already used for another amount, so nothing new was asked for. Open the form again"
                        .to_string(),
            }),
            Err(NotAsked::Refused { words, .. }) => Ok(InvokeOutcome::NoOp {
                message: format!("{shown} was not refunded: {words}. Open the form again to ask for another amount"),
            }),
            Err(e) => Err(e.into()),
        }
    }

    pub(super) async fn look_up_refund(&self, item: Option<&str>) -> Result<InvokeOutcome, Error> {
        let look_up = self.svc.look_up_parked_refund(refund_item(item)?);
        let Ok(found) = tokio::time::timeout(LOOK_UP_DEADLINE, look_up).await else {
            return Err(Error::unavailable(
                "store: the payment provider did not answer in time; the refund stays as it was",
            ));
        };
        let nothing_new = |message: &str| {
            Ok(InvokeOutcome::NoOp {
                message: message.to_string(),
            })
        };
        match found?.state {
            PartialRefundState::Done => Ok(done("The provider made this refund")),
            PartialRefundState::Sent | PartialRefundState::Pending => Ok(done(
                "The provider accepted this refund and has not finished it; it is followed again",
            )),
            PartialRefundState::Failed => Ok(done(
                "The provider did not make this refund; its amount can be refunded again",
            )),
            PartialRefundState::Parked => {
                nothing_new("Still not clear; the list shows the provider's answer. The amount stays taken")
            }
        }
    }

    pub(super) async fn settle_problems_form(&self, order_id: &str) -> Result<FormSpec, Error> {
        Ok(settle_form(&self.svc.open_refund_problems(order_id).await?))
    }

    pub(super) async fn settle_problems(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let order_id = order_item(req.item.as_deref())?;
        if req
            .entity
            .as_ref()
            .is_some_and(|e| e.kind != ORDER_KIND || e.id != order_id)
        {
            return Err(Error::invalid("store: the action names another order"));
        }
        let note = req.reason.as_deref().map(str::trim).unwrap_or_default();
        if note.is_empty() || note.len() > MAX_SETTLE_NOTE_BYTES {
            return Err(Error::invalid(format!(
                "store: say what was done in at most {MAX_SETTLE_NOTE_BYTES} bytes"
            )));
        }
        let seen = req.input.get(FIELD_SEEN).map_or("", String::as_str);
        match self
            .svc
            .settle_refund_problems(order_id, seen, &req.operator, note)
            .await?
        {
            SettleOutcome::Settled => Ok(done("Refund problem marked as handled")),
            SettleOutcome::Changed => Ok(InvokeOutcome::NoOp {
                message: "Nothing was marked: the refunds of this order changed meanwhile. Open the form again"
                    .to_string(),
            }),
        }
    }
}

fn partial_row(r: PartialRow) -> Row {
    let (
        id,
        order_id,
        number,
        amount,
        currency,
        state,
        requested,
        changed,
        last_error,
        newest_with_rest,
        _,
        share,
        share_state,
    ) = r;
    let shared = share.zip(share_state);
    let shared = shared.map(|(share, stands)| share_cell(share, &stands, &state, &currency));
    let tone = match state.as_str() {
        "done" => Tone::Ok,
        "failed" | "parked" => Tone::Err,
        _ => Tone::Info,
    };
    let mut actions = Vec::new();
    if newest_with_rest {
        actions.push(REFUND_AMOUNT.to_string());
    }
    if state == "parked" {
        actions.push(LOOK_UP_REFUND.to_string());
    }
    let order = match number {
        Some(number) => Cell {
            more: vec![text(CellKind::Mono, order_id.clone())],
            ..text(CellKind::Mono, number)
        },
        None => text(CellKind::Mono, order_id.clone()),
    };
    Row {
        // Names the order in the audit row of the actions; no module declares the kind, so nothing links to it.
        entity: Some(EntityRef {
            kind: ORDER_KIND.to_string(),
            id: order_id,
        }),
        cells: vec![
            order,
            Cell {
                more: shared.into_iter().collect(),
                ..text(CellKind::Mono, money(amount, &currency))
            },
            toned(CellKind::Badge, state, Some(tone)),
            text(CellKind::Time, requested),
            text(CellKind::Time, changed),
            last_error
                .filter(|e| !e.is_empty())
                .map_or_else(dash, |e| text(CellKind::Mono, e)),
        ],
        highlight: false,
        item: Some(id),
        actions,
    }
}

#[cfg(test)]
#[path = "admin_refunds_tests.rs"]
mod tests;
