//! The Returns page: the queue of returns and the operator's moves, which the page of one return offers too. The
//! queue's Ref links to that page.

use super::return_order::{extras_of, EXTRAS_UNREAD, EXTRA_TEXTS_GONE};
use super::return_page::RETURN_MOVES;
use super::return_refund::{refund_action, refund_text, takes_refund, RefundOf, REFUND_RETURN};
use super::*;
use storeapi::Order;

use crate::order_mail_text::money;
use crate::returns::checked_text;
use crate::returns_operator::{Moved, ReturnMove, SeenReturn, MAX_RETURN_TEXT_BYTES};

pub(crate) const RETURNS_PAGE: &str = "returns";
pub(crate) const RETURNS: &str = "returns.queue";
pub(crate) const FIELD_TEXT: &str = "text";
const FIELD_PRODUCTS: &str = "products";
pub(crate) const FIELD_STATE: &str = "state";
pub(crate) const RETURN_KIND: &str = "return";
/// Before the id of a queue's action, the id of the same action on the page of one return.
const ON_PAGE: &str = "page-";

/// The most bytes of the products a form shows; its input is capped.
const MAX_PRODUCTS_BYTES: usize = 3_000;

pub(super) const ERP_NOTE: &str =
    "The ERP is not told about a return: make its return and its credit note by hand in the ERP.";

const ENDED: &str = "ended";
pub(crate) const RETURN_TABS: [(&str, &str); 5] = [
    ("requested", "To answer"),
    ("accepted", "Awaiting the parcel"),
    ("received", "Received"),
    ("refund_asked", "Refund asked for"),
    (ENDED, "Ended"),
];

const COUNTS_SQL: &str = "\
SELECT count(*) FILTER (WHERE state = 'requested'), count(*) FILTER (WHERE state = 'accepted'), \
       count(*) FILTER (WHERE state = 'received'), count(*) FILTER (WHERE state = 'refund_asked'), \
       count(*) FILTER (WHERE state NOT IN ('requested', 'accepted', 'received', 'refund_asked')) \
  FROM shipping.returns";

macro_rules! return_rows {
    ($rest:literal) => {
        concat!(
            "SELECT r.id, r.order_id, r.user_id, r.state, r.changes, r.reason, r.currency, \
                    r.delivery_price, l.pieces, l.value, x.refund_state, x.refund_answer, x.refund_error, \
                    x.refund_amount, \
                    shipping.given_back(r.id) AS refunded, \
                    k.lines_amount AS card_lines, k.delivery_amount AS card_delivery, \
                    EXISTS (SELECT 1 FROM shipping.purged_users p WHERE p.user_id = r.user_id) AS user_gone, \
                    to_char(r.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS asked, \
                    to_char(r.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS changed \
               FROM shipping.returns r \
              CROSS JOIN LATERAL shipping.left_on_card(r.id) k \
              CROSS JOIN LATERAL (SELECT COALESCE(sum(x.quantity), 0)::bigint AS pieces, \
                                         COALESCE(sum(x.quantity * x.unit_price), 0)::bigint AS value \
                                    FROM shipping.return_lines x WHERE x.return_id = r.id) l \
               LEFT JOIN LATERAL (SELECT p.state AS refund_state, p.last_answer AS refund_answer, \
                                         p.last_error AS refund_error, \
                                         p.lines_amount + p.delivery_amount AS refund_amount \
                                    FROM shipping.return_refunds p WHERE p.return_id = r.id \
                                   ORDER BY p.press DESC LIMIT 1) x ON true ",
            $rest
        )
    };
}

const RETURNS_SQL: &str = return_rows!(
    "WHERE CASE $1 WHEN 'ended' THEN r.state NOT IN ('requested', 'accepted', 'received', 'refund_asked') \
                   ELSE r.state = $1 END \
       AND ($2::text IS NULL OR r.id ILIKE $2 OR r.order_id ILIKE $2 OR r.user_id ILIKE $2) \
       AND ($3::text IS NULL OR (r.created_at, r.id) < \
            (SELECT c.created_at, c.id FROM shipping.returns c WHERE c.id = $3)) \
     ORDER BY r.created_at DESC, r.id DESC LIMIT $4"
);

const RETURN_SQL: &str = return_rows!("WHERE r.id = $1");

const LINES_SQL: &str = "\
SELECT line_index, title, quantity FROM shipping.return_lines WHERE return_id = $1 ORDER BY line_index";

#[derive(sqlx::FromRow)]
pub(super) struct ReturnRow {
    pub(super) id: String,
    pub(super) order_id: String,
    pub(super) user_id: String,
    pub(super) state: String,
    pub(super) changes: i32,
    pub(super) reason: String,
    pub(super) currency: String,
    pub(super) delivery_price: i64,
    pieces: i64,
    pub(super) value: i64,
    #[sqlx(flatten)]
    pub(super) refund: RefundOf,
    pub(super) user_gone: bool,
    pub(super) asked: String,
    pub(super) changed: String,
}

impl ReturnRow {
    /// For the products and for the delivery, without what failed refunds left on a gift card.
    pub(super) fn left_to_refund(&self) -> (i64, i64) {
        (
            self.value - self.refund.card_lines,
            self.delivery_price - self.refund.card_delivery,
        )
    }
}

pub(super) fn words(name: &str) -> String {
    name.replace('_', " ")
}

pub(super) fn price(minor: i64, currency: &str) -> String {
    money(i128::from(minor), currency, false)
}

pub(super) fn user_cell(user_id: &str, gone: bool) -> Cell {
    Cell {
        link: Some(Link::Entity(EntityRef {
            kind: "user".to_string(),
            id: user_id.to_string(),
        })),
        more: if gone {
            vec![toned(CellKind::Badge, "deleted", Some(Tone::Err))]
        } else {
            Vec::new()
        },
        ..text(CellKind::User, user_id)
    }
}

pub(crate) fn action_of(what: ReturnMove) -> &'static str {
    match what {
        ReturnMove::Accept => "accept-return",
        ReturnMove::Reject => "reject-return",
        ReturnMove::Receive => "receive-return",
        ReturnMove::Close => "close-return",
    }
}

pub(super) fn move_named(action: &str) -> Option<ReturnMove> {
    ReturnMove::ALL.into_iter().find(|m| action_of(*m) == action)
}

/// What can be pressed on a return in `state`, as the ids of the queue's actions.
fn offered(state: &str) -> impl Iterator<Item = &'static str> + '_ {
    let refund = takes_refund(state).then_some(REFUND_RETURN);
    let moves = ReturnMove::ALL
        .into_iter()
        .filter(move |m| m.takes(state))
        .map(action_of);
    refund.into_iter().chain(moves)
}

pub(super) fn offered_on_page(state: &str) -> Vec<String> {
    offered(state).map(|id| format!("{ON_PAGE}{id}")).collect()
}

/// The queue's id of an action pressed on a return, there or on the return's page.
pub(super) fn queue_action(action: &str) -> &str {
    action
        .strip_prefix(ON_PAGE)
        .filter(|id| *id == REFUND_RETURN || move_named(id).is_some())
        .unwrap_or(action)
}

fn submit_label(what: ReturnMove) -> &'static str {
    match what {
        ReturnMove::Accept => "Accept",
        ReturnMove::Reject => "Reject",
        ReturnMove::Receive => "Parcel received",
        ReturnMove::Close => "Close without a refund",
    }
}

pub(super) fn form(fields: Vec<Field>, submit_label: &str) -> FormSpec {
    FormSpec {
        fields,
        submit_label: submit_label.to_string(),
        title: None,
        ..mark_shipped_form()
    }
}

pub(super) fn field(key: &str, label: &str, kind: FieldKind) -> Field {
    Field {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        required: false,
        help: None,
        default: None,
        readonly: false,
        mono: false,
        placeholder: None,
    }
}

pub(super) fn return_actions() -> Vec<ActionDecl> {
    let mut actions = queue_actions();
    let on_page: Vec<ActionDecl> = actions
        .iter()
        .map(|a| ActionDecl {
            id: format!("{ON_PAGE}{}", a.id),
            point: ActionPoint::TableRow(RETURN_MOVES.to_string()),
            ..a.clone()
        })
        .collect();
    actions.extend(on_page);
    actions
}

fn queue_actions() -> Vec<ActionDecl> {
    ReturnMove::ALL
        .into_iter()
        .zip([10, 20, 30, 40])
        .map(|(what, order)| {
            let (label, icon) = match what {
                ReturnMove::Accept => ("Accept…", "check"),
                ReturnMove::Receive => ("Parcel received…", "download"),
                ReturnMove::Reject => ("Reject…", "x"),
                ReturnMove::Close => ("Close…", "x"),
            };
            ActionDecl {
                point: ActionPoint::QueueRow(RETURNS.to_string()),
                danger: matches!(what, ReturnMove::Reject | ReturnMove::Close),
                prepare: true,
                ..action(
                    action_of(what),
                    label,
                    icon,
                    order,
                    Then::Form(form(Vec::new(), submit_label(what))),
                )
            }
        })
        .chain([refund_action()])
        .collect()
}

pub(super) fn returns_queue() -> ContributionDecl {
    ContributionDecl {
        point: Point::Page(RETURNS_PAGE.to_string()),
        ..contribution(RETURNS, 0, "Returns")
    }
}

pub(super) fn returns_page() -> PageDecl {
    PageDecl {
        id: RETURNS_PAGE.to_string(),
        title: "Returns".to_string(),
        subtitle: "What customers send back: accept or reject, receive the parcel, then refund it.".to_string(),
        head_actions: Vec::new(),
        tiles: Vec::new(),
        layout: Layout::Stack(vec![RETURNS.to_string()]),
        params: Vec::new(),
    }
}

pub(super) fn return_ref(id: &str) -> EntityRef {
    EntityRef {
        kind: RETURN_KIND.to_string(),
        id: id.to_string(),
    }
}

fn return_item(r: ReturnRow) -> QueueItem {
    let actions = offered(&r.state).map(str::to_string).collect();
    let refund = refund_text(&r.refund, &r.order_id, &r.currency).map_or_else(dash, |t| text(CellKind::Text, t));
    let pieces = Noun::new("piece", "pieces");
    QueueItem {
        // Links to the return's page and names the return in the audit row of its moves.
        entity: Some(return_ref(&r.id)),
        state: words(&r.state),
        attempts: 0,
        max_attempts: 0,
        next_attempt_at: None,
        last_error: None,
        payload_preview: None,
        actions,
        cells: vec![
            text(
                CellKind::Text,
                format!("{} {}", thousands(r.pieces), pieces.of(r.pieces.max(0) as u64)),
            ),
            text(CellKind::Mono, price(r.value, &r.currency)),
            text(CellKind::Text, words(&r.reason)),
            text(CellKind::Mono, r.order_id),
            refund,
            user_cell(&r.user_id, r.user_gone),
            text(CellKind::Time, r.asked),
            text(CellKind::Time, r.changed),
        ],
        id: r.id,
    }
}

fn customer_text(what: ReturnMove) -> Field {
    let label = match what {
        ReturnMove::Accept => "How and where to send the parcel",
        _ => "Reason",
    };
    Field {
        required: true,
        help: Some(format!(
            "The customer reads this text with the return. At most {MAX_RETURN_TEXT_BYTES} bytes."
        )),
        ..field(FIELD_TEXT, label, FieldKind::Text)
    }
}

/// The text of a textarea, whose line breaks a browser sends as CRLF.
pub(super) fn typed(req: &InvokeCall, key: &str) -> String {
    req.input.get(key).map_or(String::new(), |t| t.replace("\r\n", "\n"))
}

pub(super) fn field_error(key: &str, message: impl Into<String>) -> InvokeOutcome {
    InvokeOutcome::FieldErrors(BTreeMap::from([(key.to_string(), message.into())]))
}

fn picked_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|s| !s.is_empty())
        .ok_or_else(|| Error::invalid("shipping: this action needs a return"))
}

impl ShippingAdmin {
    pub(super) async fn find_return(&self, id: &str) -> Result<Option<ReturnRow>, Error> {
        sqlx::query_as(RETURN_SQL)
            .bind(id)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)
    }

    pub(super) async fn returns(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let needle = req.search.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(like);
        let selected = match req.queue_state.as_deref() {
            None => 0,
            Some(key) => RETURN_TABS
                .iter()
                .position(|(k, _)| *k == key)
                .ok_or_else(|| Error::invalid(format!("shipping: unknown return state {key:?}")))?,
        };
        let tab = RETURN_TABS[selected].0;
        let counts: (i64, i64, i64, i64, i64) = sqlx::query_as(COUNTS_SQL)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        let counts = [counts.0, counts.1, counts.2, counts.3, counts.4];
        let mut rows: Vec<ReturnRow> = sqlx::query_as(RETURNS_SQL)
            .bind(tab)
            .bind(needle.as_deref())
            .bind(req.cursor.as_deref())
            .bind(PAGE_SIZE as i64 + 1)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let next_cursor = if rows.len() > PAGE_SIZE {
            rows.truncate(PAGE_SIZE);
            rows.last().map(|r| r.id.clone())
        } else {
            None
        };
        let queue = WorkQueue {
            states: RETURN_TABS
                .iter()
                .zip(counts)
                .map(|((key, label), count)| QueueState {
                    key: key.to_string(),
                    label: label.to_string(),
                    count: count.max(0) as u64,
                    tone: None,
                })
                .collect(),
            selected: tab.to_string(),
            items: rows.into_iter().map(return_item).collect(),
            item_label: "Return".to_string(),
            item_noun: Noun::new("return", "returns"),
            columns: vec![
                column("products", "Products", CellKind::Text, Align::Left),
                column("value", "Value", CellKind::Mono, Align::Right),
                column("reason", "Reason", CellKind::Text, Align::Left),
                column("order", "Order", CellKind::Mono, Align::Left),
                Column {
                    wrap: true,
                    ..column("refund", "Refund", CellKind::Text, Align::Left)
                },
                column("buyer", "Buyer", CellKind::User, Align::Left),
                column("asked", "Asked", CellKind::Time, Align::Left),
                column("changed", "Changed", CellKind::Time, Align::Left),
            ],
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total: needle.is_none().then(|| counts[selected].max(0) as u64),
            },
            filters: Vec::new(),
            search_placeholder: Some("Return id, order id or user".to_string()),
            selectable: false,
        };
        let mut body = PanelBody::new(Primitive::WorkQueue(queue));
        body.foot = Some(ERP_NOTE.to_string());
        Ok(body)
    }

    /// The return behind a form that `takes` its state, the field that shows its products with their extras, and the
    /// order as store has it, `None` when store does not tell.
    pub(super) async fn return_for_form(
        &self,
        item: Option<&str>,
        takes: impl Fn(&str) -> bool,
    ) -> Result<(ReturnRow, Field, Option<Order>), Error> {
        let id = picked_item(item)?;
        let r = self
            .find_return(id)
            .await?
            .ok_or_else(|| Error::not_found("shipping: no such return"))?;
        if !takes(&r.state) {
            return Err(Error::conflict(format!(
                "shipping: the return is {} now; reload the page",
                words(&r.state)
            )));
        }
        let lines = sqlx::query_as(LINES_SQL).bind(id).fetch_all(&self.svc.pool);
        let (lines, order) = tokio::join!(lines, self.order_behind(&r));
        let lines: Vec<(i32, String, i64)> = lines.map_err(internal)?;
        let mut products = lines
            .iter()
            .map(|(index, title, quantity)| {
                let extras = order.as_ref().map_or(Vec::new(), |o| extras_of(o, &r, *index));
                [vec![format!("{quantity} × {title}")], extras].concat().join(", ")
            })
            .collect::<Vec<_>>()
            .join("\n");
        if products.len() > MAX_PRODUCTS_BYTES {
            products.truncate(products.floor_char_boundary(MAX_PRODUCTS_BYTES));
            products.push('…');
        }
        let shown = Field {
            readonly: true,
            default: Some(products),
            help: match &order {
                None => Some(EXTRAS_UNREAD.to_string()),
                Some(o) if r.user_gone && o.extras_total.is_some() => Some(EXTRA_TEXTS_GONE.to_string()),
                Some(_) => None,
            },
            ..field(FIELD_PRODUCTS, "Products", FieldKind::Text)
        };
        Ok((r, shown, order))
    }

    pub(super) async fn move_form(&self, what: ReturnMove, item: Option<&str>) -> Result<FormSpec, Error> {
        let (r, products, _) = self.return_for_form(item, |state| what.takes(state)).await?;
        let mut fields = vec![products];
        if what.needs_text() && !r.user_gone {
            fields.push(customer_text(what));
        }
        let mut notes = vec![match what {
            ReturnMove::Accept => "The customer is asked to send the parcel.",
            ReturnMove::Reject => "The return ends, and its pieces can be asked for again.",
            ReturnMove::Receive => "Confirms that the parcel is back. No money moves.",
            ReturnMove::Close => "The return ends without a refund, and its pieces can be asked for again.",
        }];
        if r.user_gone {
            notes.push("The customer's account was deleted, so no text is kept or shown.");
        }
        if what == ReturnMove::Receive {
            notes.push(ERP_NOTE);
        }
        Ok(FormSpec {
            hidden: BTreeMap::from([(FIELD_STATE.to_string(), r.state)]),
            revision: Some(r.changes.max(0) as u64),
            note: Some(notes.join(" ")),
            ..form(fields, submit_label(what))
        })
    }

    pub(super) async fn move_return(&self, what: ReturnMove, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let seen = seen_return(req)?;
        let words = match customer_words(req) {
            Ok(words) => words.filter(|_| what.needs_text()),
            Err(why) => return Ok(field_error(FIELD_TEXT, why)),
        };
        let moved = self
            .svc
            .move_return(what, &seen, &req.operator, words.as_deref())
            .await?;
        let mut message = format!("The return is {}", what.to());
        if matches!(moved, Moved::Done { user_gone: true }) && words.is_some() {
            message.push_str(". The customer's account was deleted, so the text was not kept");
        }
        Ok(moved_outcome(moved, message))
    }
}

/// The return an action was pressed on, as its form showed it.
pub(super) fn seen_return(req: &InvokeCall) -> Result<SeenReturn<'_>, Error> {
    let id = picked_item(req.item.as_deref())?;
    if req.entity.as_ref().is_some_and(|e| e.kind != RETURN_KIND || e.id != id) {
        return Err(Error::invalid("shipping: the action names another return"));
    }
    Ok(SeenReturn {
        id,
        state: req.input.get(FIELD_STATE).map_or("", String::as_str),
        changes: req
            .expected_revision
            .and_then(|r| i32::try_from(r).ok())
            .ok_or_else(|| Error::invalid("shipping: the form carries no revision"))?,
    })
}

/// What the operator wrote to the customer, or why it is refused.
pub(super) fn customer_words(req: &InvokeCall) -> Result<Option<String>, String> {
    let raw = typed(req, FIELD_TEXT);
    checked_text("the text", MAX_RETURN_TEXT_BYTES, Some(&raw))
        .map(|words| words.map(str::to_owned))
        .map_err(|e| e.msg)
}

/// The answer to a press; `message` is for one that was done.
pub(super) fn moved_outcome(moved: Moved, message: String) -> InvokeOutcome {
    match moved {
        Moved::Done { .. } => done(message),
        Moved::Stale { changes } => InvokeOutcome::Conflict {
            current_revision: changes.max(0) as u64,
        },
        Moved::Stopped => InvokeOutcome::NoOp {
            message: "The whole payment of this order was given back, so the return is stopped".to_string(),
        },
    }
}

#[cfg(test)]
#[path = "admin_returns_tests.rs"]
mod tests;
