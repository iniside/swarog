//! The Orders page: the queue, the payment mismatches, the refund history and the refund actions.

use super::delivery::vat_label;
use super::order_cards::{wholly_by_card, OrderCard, RETURN_CARD};
use super::refund_extras::REFUND_ORDER_AMOUNT;
use super::refunds::ORDER_KIND;
use super::*;
use serde::Deserialize;
use sqlx::types::Json;

use crate::vat::{breakdown, Taxed};

/// The payment a refund of an order takes: the order's own payment while it is paid, else
/// its one mismatched payment or the one whose refund failed after it was made.
pub(super) struct RefundTarget {
    provider: String,
    payment_ref: String,
    amount: i64,
    currency: String,
    mismatch: bool,
    /// Its refund failed after it was made, so the order is no longer a paid one.
    failed: bool,
    /// What goes back to a gift card beside this payment.
    to_card: i64,
}

fn order_tone(state: &str) -> Option<Tone> {
    match state {
        "pending" => Some(Tone::Info),
        "paid" | "fulfilled" => Some(Tone::Ok),
        "chargeback" => Some(Tone::Err),
        _ => None,
    }
}

fn reason_tone(reason: &str) -> Tone {
    if reason == "out_of_stock" {
        Tone::Warn
    } else {
        Tone::Err
    }
}

/// Only a paid order's customer still waits; the choice stays on the order after it.
fn choice_label(choice: &str, state: &str) -> &'static str {
    match (choice, state) {
        ("wait", "paid") => "customer waits",
        ("wait", _) => "customer chose to wait",
        _ => "customer asked for money back",
    }
}

pub(super) fn order_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|s| !s.is_empty())
        .ok_or_else(|| Error::invalid("store: this action needs an order"))
}

/// A mismatch row's item, `<provider>:<payment ref>`.
pub(crate) fn payment_item(item: Option<&str>) -> Result<(&str, &str), Error> {
    item.and_then(|s| s.split_once(':'))
        .filter(|(p, r)| !p.is_empty() && !r.is_empty())
        .ok_or_else(|| Error::invalid("store: this action needs a payment as provider:ref"))
}

pub(super) fn refund_by_ref_form() -> FormSpec {
    form(
        vec![
            Field {
                default: Some(FAKE.to_string()),
                ..string_field(FIELD_PROVIDER, "Provider")
            },
            Field {
                help: Some("The payment to refund; it may belong to an order or sit in the mismatch list.".to_string()),
                ..string_field(FIELD_PAYMENT_REF, "Payment ref")
            },
            Field {
                required: false,
                readonly: true,
                mono: false,
                default: Some("full payment".to_string()),
                help: Some("The store refunds the whole payment.".to_string()),
                ..string_field(FIELD_AMOUNT, "Amount")
            },
        ],
        "Request refund",
    )
}

pub(super) fn refund_confirm(t: &RefundTarget, order_id: &str) -> ConfirmSpec {
    let body = if t.mismatch {
        format!(
            "Refunds by payment ref, with the payment provider {}. After the provider verifies the refund, the \
             payment_mismatch reason on {order_id} is cleared and its mismatch row is removed. The refund stays in \
             the refund history.",
            t.provider
        )
    } else {
        format!(
            "Refunds by payment ref, with the payment provider {}. The store refunds the whole payment.",
            t.provider
        )
    };
    let mut impact = vec![
        ("Provider".to_string(), text(CellKind::Mono, t.provider.clone())),
        ("Payment ref".to_string(), text(CellKind::Mono, t.payment_ref.clone())),
        ("Order".to_string(), text(CellKind::Mono, order_id)),
        ("Amount".to_string(), text(CellKind::Mono, money(t.amount, &t.currency))),
    ];
    if t.to_card > 0 {
        let to_card = text(CellKind::Mono, money(t.to_card, &t.currency));
        impact.push(("Back to the gift card".to_string(), to_card));
    }
    ConfirmSpec {
        title: format!("Refund payment {}?", t.payment_ref),
        body,
        tone: ConfirmTone::Danger,
        impact,
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: "Request refund".to_string(),
    }
}

/// Exact counts: no index covers the attention rows by order nor orders by state, which the
/// store reads this way only here.
const ORDER_COUNTS_SQL: &str = "\
SELECT (SELECT count(DISTINCT order_id) FROM store.order_attention), \
       count(*) FILTER (WHERE state = 'pending'), count(*) FILTER (WHERE state = 'paid'), \
       count(*) FILTER (WHERE state = 'fulfilled'), \
       count(*) FILTER (WHERE state IN ('refunded', 'chargeback', 'cancelled')) \
  FROM store.orders";

/// The extras of `store.orders o` as [`SoldExtra`]s, by line, price and key; `NULL` for an order without one.
macro_rules! sold_extras_json {
    () => {
        "(SELECT json_agg(json_build_object('line', format('%s × %s', l.quantity, l.external_ref), 'quantity', l.quantity, \
                                            'name', x.name_en, 'price', x.price, 'vat_rate_bp', x.vat_rate_bp, 'text', x.text) \
                          ORDER BY x.idx, x.price, x.extra_key COLLATE \"C\") \
            FROM store.order_line_extras x JOIN store.order_lines l ON l.order_id = x.order_id AND l.idx = x.idx \
           WHERE x.order_id = o.id)"
    };
}
pub(super) use sold_extras_json;

const ORDERS_SQL: &str = concat!(
    "\
SELECT o.id, o.user_id, o.state, o.total, o.currency, o.paid_provider || ':' || o.payment_ref AS payment, \
       (SELECT format('handled %s by %s: %s', to_char(s.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
                      s.operator, s.note) \
          FROM store.refund_settlements s WHERE s.order_id = o.id ORDER BY s.created_at DESC LIMIT 1) AS handled, \
       to_char(o.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS created, \
       ARRAY(SELECT a.reason FROM store.order_attention a WHERE a.order_id = o.id ORDER BY a.since, a.reason) AS reasons, \
       ARRAY(SELECT to_char(a.since AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') FROM store.order_attention a \
              WHERE a.order_id = o.id ORDER BY a.since, a.reason) AS sinces, \
       EXISTS (SELECT 1 FROM store.payment_mismatches m WHERE m.order_id = o.id) AS has_mismatch, \
       pm.method AS paid_method, n.number, d.name_en AS delivery_name, d.price AS delivery_price, \
       sc.choice, to_char(sc.chosen_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS chosen_at, \
       (SELECT sum(l.quantity * l.unit_price)::bigint FROM store.order_lines l WHERE l.order_id = o.id) AS lines_total, \
       CASE WHEN o.state = 'pending' AND o.expires_at > now() AND isfinite(o.expires_at) \
            THEN to_char(o.expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') END AS payable_until, \
       pc.code, pc.percent AS code_percent, pc.taken_off AS code_taken_off, \
       ARRAY(SELECT format('%s -%s%% × %s', s.name_pl, s.percent, s.times) FROM store.order_sets s \
              WHERE s.order_id = o.id ORDER BY s.set_id) AS set_names, \
       ARRAY(SELECT s.taken_off FROM store.order_sets s WHERE s.order_id = o.id ORDER BY s.set_id) AS set_taken_off, \
       ARRAY(SELECT format('%s × %s in %s', l.quantity, l.external_ref, s.name_pl) FROM store.order_line_sets ls \
               JOIN store.order_lines l ON l.order_id = ls.order_id AND l.idx = ls.idx \
               JOIN store.order_sets s ON s.order_id = ls.order_id AND s.set_id = ls.set_id \
              WHERE ls.order_id = o.id ORDER BY ls.idx) AS set_lines, \
       ARRAY(SELECT ls.list_price FROM store.order_line_sets ls WHERE ls.order_id = o.id ORDER BY ls.idx) AS set_from, \
       ARRAY(SELECT COALESCE(p.list_price, l.unit_price) FROM store.order_line_sets ls \
               JOIN store.order_lines l ON l.order_id = ls.order_id AND l.idx = ls.idx \
               LEFT JOIN store.order_line_list_prices p ON p.order_id = ls.order_id AND p.idx = ls.idx \
              WHERE ls.order_id = o.id ORDER BY ls.idx) AS set_to, \
       ARRAY(SELECT format('%s × %s', l.quantity, l.external_ref) FROM store.order_line_list_prices p \
               JOIN store.order_lines l ON l.order_id = p.order_id AND l.idx = p.idx \
              WHERE p.order_id = o.id AND p.list_price <> l.unit_price ORDER BY p.idx) AS cut_lines, \
       ARRAY(SELECT p.list_price FROM store.order_line_list_prices p \
               JOIN store.order_lines l ON l.order_id = p.order_id AND l.idx = p.idx \
              WHERE p.order_id = o.id AND p.list_price <> l.unit_price ORDER BY p.idx) AS cut_from, \
       ARRAY(SELECT l.unit_price FROM store.order_line_list_prices p \
               JOIN store.order_lines l ON l.order_id = p.order_id AND l.idx = p.idx \
              WHERE p.order_id = o.id AND p.list_price <> l.unit_price ORDER BY p.idx) AS cut_to, \
",
    sold_extras_json!(),
    " AS extras, \
       EXISTS (SELECT 1 FROM store.partial_refunds r WHERE r.order_id = o.id) AS refunded_in_part, \
       ARRAY(SELECT v.rate_bp FROM store.order_lines l \
               LEFT JOIN store.order_line_vat_rates v ON v.order_id = l.order_id AND v.idx = l.idx \
              WHERE l.order_id = o.id ORDER BY l.idx) AS line_rates, \
       ARRAY(SELECT l.quantity * l.unit_price FROM store.order_lines l WHERE l.order_id = o.id ORDER BY l.idx) AS line_sums, \
       dv.rate_bp AS delivery_rate, co.name AS company_name, co.tax_number AS company_number, \
       concat_ws(', ', NULLIF(co.line1, ''), NULLIF(co.line2, ''), \
                 NULLIF(concat_ws(' ', NULLIF(co.postal_code, ''), NULLIF(co.city, '')), ''), \
                 NULLIF(co.country, '')) AS company_address, rc.percent AS recurring_percent, \
       CASE WHEN ch.state IN ('asked', 'standing', 'cancelling') THEN ch.state END AS charge, \
       to_char(ch.asked_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS charge_asked, ch.last_error AS charge_error, \
       (SELECT jsonb_build_object('card_id', c.card_id, 'number', c.card_number, 'amount', c.amount, 'state', c.state, \
               'left', CASE WHEN o.paid_provider <> 'giftcards' THEN store.card_left(o.id) ELSE 0 END, \
               'returns', (SELECT jsonb_object_agg(t.state, t.sum) FROM ( \
                   SELECT r.state, sum(r.amount) FROM store.card_returns r \
                    WHERE r.order_id = o.id AND NOT (r.state = 'waiting' AND EXISTS ( \
                          SELECT 1 FROM store.partial_refunds f WHERE f.id = r.part AND f.state = 'failed')) \
                    GROUP BY r.state) t)) \
          FROM store.order_cards c \
         WHERE c.order_id = o.id AND c.state NOT IN ('asking', 'releasing', 'released')) AS card \
  FROM store.orders o \
  LEFT JOIN store.recurring_orders rc ON rc.order_id = o.id \
  LEFT JOIN store.recurring_charges ch ON ch.order_id = o.id \
  LEFT JOIN store.order_companies co ON co.order_id = o.id \
  LEFT JOIN store.order_delivery_vat_rates dv ON dv.order_id = o.id \
  LEFT JOIN store.order_promo_codes pc ON pc.order_id = o.id \
  LEFT JOIN store.order_numbers n ON n.order_id = o.id \
  LEFT JOIN store.order_deliveries d ON d.order_id = o.id \
  LEFT JOIN store.stock_choices sc ON sc.order_id = o.id \
  LEFT JOIN store.payment_methods pm ON pm.provider = o.paid_provider AND pm.payment_ref = o.payment_ref \
 WHERE CASE $1 WHEN 'attention' THEN EXISTS (SELECT 1 FROM store.order_attention a WHERE a.order_id = o.id) \
               WHEN 'closed' THEN o.state IN ('refunded', 'chargeback', 'cancelled') \
               ELSE o.state = $1 END \
   AND ($2::text IS NULL OR o.id ILIKE $2 OR n.number ILIKE $2 OR o.user_id ILIKE $2 OR o.payment_ref ILIKE $2 \
        OR EXISTS (SELECT 1 FROM store.payment_mismatches m WHERE m.order_id = o.id AND m.payment_ref ILIKE $2)) \
   AND ($3::text IS NULL OR (o.created_at, o.id) < \
        (SELECT c.created_at, c.id FROM store.orders c WHERE c.id = $3)) \
   AND (NOT $5 OR (o.state = 'paid' AND sc.choice = 'wait')) \
 ORDER BY o.created_at DESC, o.id DESC LIMIT $4"
);

/// An extra of an order line, whose pieces and product `line` names.
#[derive(Deserialize)]
pub(super) struct SoldExtra {
    line: String,
    quantity: i64,
    name: String,
    /// For one piece.
    pub(super) price: i64,
    vat_rate_bp: i32,
    /// `Some("")` once the account that wrote it is deleted.
    text: Option<String>,
}

impl SoldExtra {
    fn total(&self) -> i64 {
        self.price * self.quantity
    }

    pub(super) fn cell(&self, currency: &str) -> Cell {
        let text_of = match self.text.as_deref() {
            None => String::new(),
            Some("") => ", its text went with the account".to_string(),
            Some(written) => format!(", text: {written}"),
        };
        let Self { line, name, .. } = self;
        text(
            CellKind::Text,
            format!("{line}: {name} {}{text_of}", money(self.total(), currency)),
        )
    }
}

#[derive(sqlx::FromRow)]
struct OrderRow {
    id: String,
    user_id: String,
    state: String,
    total: i64,
    currency: String,
    payment: Option<String>,
    handled: Option<String>,
    created: String,
    reasons: Vec<String>,
    sinces: Vec<String>,
    has_mismatch: bool,
    /// How the order was paid, as the provider told it.
    paid_method: Option<String>,
    number: Option<String>,
    delivery_name: Option<String>,
    delivery_price: Option<i64>,
    lines_total: Option<i64>,
    /// The row of `store.stock_choices`, which outlives a refund.
    choice: Option<String>,
    chosen_at: Option<String>,
    payable_until: Option<String>,
    code: Option<String>,
    code_percent: Option<i32>,
    code_taken_off: Option<i64>,
    /// The lines a code made cheaper, with the price of a piece before and after.
    cut_lines: Vec<String>,
    cut_from: Vec<i64>,
    cut_to: Vec<i64>,
    /// The sets of the order with what each took off.
    set_names: Vec<String>,
    set_taken_off: Vec<i64>,
    /// The lines in a set, with the price of a piece before the set and in it, the latter before any code.
    set_lines: Vec<String>,
    set_from: Vec<i64>,
    set_to: Vec<i64>,
    /// By line, price and key.
    extras: Option<Json<Vec<SoldExtra>>>,
    /// Some partial refund was asked for, whatever became of it.
    refunded_in_part: bool,
    /// Of every line, in the same order: its VAT rate and its sum.
    line_rates: Vec<Option<i32>>,
    line_sums: Vec<i64>,
    delivery_rate: Option<i32>,
    /// The company as the order keeps it; a private order has none.
    company_name: Option<String>,
    company_number: Option<String>,
    company_address: String,
    /// The discount of an order a subscription made; any other has none.
    recurring_percent: Option<i32>,
    /// The state of its charge through `payments` while that has not ended, and when it was asked for last.
    charge: Option<String>,
    charge_asked: Option<String>,
    charge_error: Option<String>,
    card: Option<sqlx::types::Json<OrderCard>>,
}

/// The tab that lists an order of the state.
pub(super) fn tab_of(state: &str) -> &str {
    match state {
        "refunded" | "chargeback" | "cancelled" => "closed",
        other => other,
    }
}

/// The state of the one order with the id or the number.
const STATE_OF_SQL: &str = "\
SELECT o.state FROM store.orders o \
 WHERE o.id IN (SELECT $1 UNION ALL SELECT n.order_id FROM store.order_numbers n WHERE n.number = $1) LIMIT 1";

const MISMATCHES_SQL: &str = "\
SELECT m.provider, m.payment_ref, m.order_id, m.amount, m.currency, store.payment_amount(o.id, m.provider), o.total, o.currency, \
       to_char(m.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
       to_char(r.asked_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), count(*) OVER () \
  FROM store.payment_mismatches m JOIN store.orders o ON o.id = m.order_id \
  LEFT JOIN store.mismatch_returns r ON r.provider = m.provider AND r.payment_ref = m.payment_ref \
 ORDER BY m.created_at DESC, m.provider, m.payment_ref LIMIT $1";

type MismatchRow = (
    String,
    String,
    String,
    i64,
    String,
    i64,
    i64,
    String,
    String,
    Option<String>,
    i64,
);

const MISMATCH_SQL: &str = "\
SELECT order_id, amount, currency FROM store.payment_mismatches WHERE provider = $1 AND payment_ref = $2";

const ORDER_MISMATCHES_SQL: &str = "\
SELECT provider, payment_ref, amount, currency, true FROM store.payment_mismatches WHERE order_id = $1 \
UNION ALL \
SELECT provider, payment_ref, amount, currency, false FROM store.failed_returns WHERE order_id = $1 \
 ORDER BY 1, 2";

const REFUND_ORDER_SQL: &str = "\
SELECT state, paid_provider, payment_ref, store.payment_amount(id, paid_provider), currency, \
       CASE WHEN paid_provider <> 'giftcards' THEN store.card_left(id) END \
  FROM store.orders WHERE id = $1";

type RefundOrderRow = (String, Option<String>, Option<String>, i64, String, Option<i64>);

/// A done refund of a payment that is not its order's own paid payment was a mismatch
/// refund, whose verification cleared the mismatch row.
const REFUNDS_SQL: &str = "\
SELECT j.provider, j.ref, j.order_id, j.amount, j.currency, j.state, \
       to_char(j.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), j.last_error, \
       j.state = 'done' AND (o.paid_provider IS DISTINCT FROM j.provider OR o.payment_ref IS DISTINCT FROM j.ref), \
       count(*) OVER () \
  FROM store.payment_jobs j JOIN store.orders o ON o.id = j.order_id \
 WHERE j.kind = 'refund' \
 ORDER BY j.created_at DESC, j.id DESC LIMIT $1";

type RefundRow = (
    String,
    String,
    String,
    Option<i64>,
    Option<String>,
    String,
    String,
    Option<String>,
    bool,
    i64,
);

impl StoreAdmin {
    /// The tab of the order whose id or number is searched for; a link names only the order, whose state changes.
    async fn tab_searched(&self, req: &PanelQuery) -> Result<Option<String>, Error> {
        let Some(order) = req.search.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let state: Option<String> = sqlx::query_scalar(STATE_OF_SQL)
            .bind(order)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        Ok(state.map(|s| tab_of(&s).to_string()))
    }

    pub(super) async fn orders(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let chosen = match &req.queue_state {
            None => self.tab_searched(req).await?,
            some => some.clone(),
        };
        let selected = match chosen.as_deref() {
            None => 0,
            Some(key) => TABS
                .iter()
                .position(|(k, _)| *k == key)
                .ok_or_else(|| Error::invalid(format!("store: unknown order state {key:?}")))?,
        };
        let tab = TABS[selected].0;
        let needle = search(req);
        let waiting = match param(req, FILTER_CUSTOMER) {
            None => false,
            Some(CUSTOMER_WAITS) => true,
            Some(other) => return Err(Error::invalid(format!("store: unknown customer filter {other:?}"))),
        };
        let counts: (i64, i64, i64, i64, i64) = sqlx::query_as(ORDER_COUNTS_SQL)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        let counts = [counts.0, counts.1, counts.2, counts.3, counts.4];
        let mut rows: Vec<OrderRow> = sqlx::query_as(ORDERS_SQL)
            .bind(tab)
            .bind(needle.as_deref())
            .bind(req.cursor.as_deref())
            .bind(PAGE_SIZE as i64 + 1)
            .bind(waiting)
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
            states: TABS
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
            items: rows.into_iter().map(order_item_row).collect(),
            item_label: "Order".to_string(),
            item_noun: Noun::new("order", "orders"),
            columns: vec![
                column("number", "Number", CellKind::Mono, Align::Left),
                column("user", "User", CellKind::User, Align::Left),
                column("state", "State", CellKind::Badge, Align::Left),
                Column {
                    wrap: true,
                    ..column("attention", "Needs attention", CellKind::Badge, Align::Left)
                },
                column("delivery", "Delivery", CellKind::Text, Align::Left),
                column("total", "Total", CellKind::Mono, Align::Right),
                column("payment", "Payment", CellKind::Ref, Align::Left),
                column("created", "Created", CellKind::Time, Align::Left),
            ],
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total: (needle.is_none() && !waiting).then(|| counts[selected].max(0) as u64),
            },
            filters: vec![FilterDef {
                key: FILTER_CUSTOMER.to_string(),
                label: "Customer".to_string(),
                kind: FilterKind::Select(vec![CUSTOMER_WAITS.to_string()]),
            }],
            search_placeholder: Some("Order id or number, user or payment ref".to_string()),
            selectable: false,
        };
        let mut body = PanelBody::new(Primitive::WorkQueue(queue));
        body.meta = Some("attention queue".to_string());
        body.foot = Some(WAIT_NOTE.to_string());
        Ok(body)
    }

    pub(super) async fn mismatches(&self) -> Result<PanelBody, Error> {
        let rows: Vec<MismatchRow> = sqlx::query_as(MISMATCHES_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let total = rows.first().map_or(0, |r| r.10);
        let table = DataTable {
            columns: vec![
                column("payment", "Payment", CellKind::Ref, Align::Left),
                column("order", "Order", CellKind::Mono, Align::Left),
                column("paid", "Paid", CellKind::Mono, Align::Right),
                column("why", "Why", CellKind::Text, Align::Left),
                column("seen", "Seen", CellKind::Time, Align::Left),
            ],
            rows: rows
                .into_iter()
                .map(
                    |(
                        provider,
                        payment_ref,
                        order_id,
                        amount,
                        currency,
                        worth,
                        total,
                        order_currency,
                        seen,
                        asked,
                        _,
                    )| {
                        let why = if amount == worth && currency == order_currency {
                            "the order was paid by another payment".to_string()
                        } else {
                            let due = money(worth, &order_currency);
                            let due = if worth == total {
                                format!("order total {due}")
                            } else {
                                format!("{due} due beside the gift card")
                            };
                            format!("amount {} paid, {due}", money(amount, &currency))
                        };
                        let mut why = text(CellKind::Text, why);
                        if let Some(at) = asked {
                            why.more.extend([
                                toned(CellKind::Badge, "customer asked for it back", Some(Tone::Warn)),
                                text(CellKind::Time, format!("asked {at}")),
                            ]);
                        }
                        Row {
                            entity: None,
                            cells: vec![
                                text(CellKind::Ref, format!("{provider}:{payment_ref}")),
                                text(CellKind::Mono, order_id),
                                text(CellKind::Mono, money(amount, &currency)),
                                why,
                                text(CellKind::Time, seen),
                            ],
                            highlight: false,
                            item: Some(format!("{provider}:{payment_ref}")),
                            actions: vec![REFUND_PAYMENT.to_string()],
                        }
                    },
                )
                .collect(),
            page: PageInfo {
                next_cursor: None,
                size: LIST_CAP as u32,
                total: Some(total.max(0) as u64),
            },
            filters: Vec::new(),
            search_placeholder: None,
            selectable: false,
            list_columns_for: None,
            list_columns_at: 0,
            item_noun: Some(Noun::new("payment", "payments")),
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.meta = Some(thousands(total));
        Ok(body)
    }

    pub(super) async fn refunds(&self) -> Result<PanelBody, Error> {
        let rows: Vec<RefundRow> = sqlx::query_as(REFUNDS_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let total = rows.first().map_or(0, |r| r.9);
        let table = DataTable {
            columns: vec![
                column("payment", "Payment", CellKind::Ref, Align::Left),
                column("order", "Order", CellKind::Mono, Align::Left),
                column("amount", "Amount", CellKind::Mono, Align::Right),
                column("state", "State", CellKind::Badge, Align::Left),
                column("requested", "Requested", CellKind::Time, Align::Left),
                Column {
                    wrap: true,
                    ..column("error", "Last error", CellKind::Mono, Align::Left)
                },
            ],
            rows: rows
                .into_iter()
                .map(
                    |(provider, payment_ref, order_id, amount, currency, state, at, last_error, cleared, _)| {
                        let amount = match (amount, currency) {
                            (Some(a), Some(c)) => text(CellKind::Mono, money(a, &c)),
                            _ => dash(),
                        };
                        let tone = match state.as_str() {
                            "done" => Tone::Ok,
                            "parked" => Tone::Err,
                            _ => Tone::Info,
                        };
                        let error = match last_error.filter(|e| !e.is_empty()) {
                            Some(e) => text(CellKind::Mono, e),
                            None if cleared => text(CellKind::Text, "mismatch cleared"),
                            None => dash(),
                        };
                        Row {
                            entity: None,
                            cells: vec![
                                text(CellKind::Ref, format!("{provider}:{payment_ref}")),
                                text(CellKind::Mono, order_id),
                                amount,
                                toned(CellKind::Badge, state, Some(tone)),
                                text(CellKind::Time, at),
                                error,
                            ],
                            highlight: false,
                            item: None,
                            actions: Vec::new(),
                        }
                    },
                )
                .collect(),
            page: PageInfo {
                next_cursor: None,
                size: LIST_CAP as u32,
                total: Some(total.max(0) as u64),
            },
            filters: Vec::new(),
            search_placeholder: None,
            selectable: false,
            list_columns_for: None,
            list_columns_at: 0,
            item_noun: Some(Noun::new("refund", "refunds")),
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.meta = Some("by payment ref".to_string());
        Ok(body)
    }

    pub(super) async fn refund_target(&self, order_id: &str) -> Result<RefundTarget, Error> {
        let order: Option<RefundOrderRow> = sqlx::query_as(REFUND_ORDER_SQL)
            .bind(order_id)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        let Some((state, provider, payment_ref, amount, currency, to_card)) = order else {
            return Err(Error::not_found(format!("store: no order {order_id}")));
        };
        if let (true, Some(provider), Some(payment_ref)) =
            (state == "paid" || state == "fulfilled", provider, payment_ref)
        {
            return Ok(RefundTarget {
                provider,
                payment_ref,
                amount,
                currency,
                mismatch: false,
                failed: false,
                to_card: to_card.unwrap_or(0),
            });
        }
        let mut found: Vec<(String, String, i64, String, bool)> = sqlx::query_as(ORDER_MISMATCHES_SQL)
            .bind(order_id)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        match (found.pop(), found.is_empty()) {
            (Some((provider, payment_ref, amount, currency, mismatch)), true) => Ok(RefundTarget {
                provider,
                payment_ref,
                amount,
                currency,
                mismatch,
                failed: !mismatch,
                to_card: 0,
            }),
            _ => Err(Error::conflict(format!(
                "store: order {order_id} has no single payment to refund; refund by payment ref"
            ))),
        }
    }

    pub(super) async fn mismatch_target(
        &self,
        provider: &str,
        payment_ref: &str,
    ) -> Result<(String, RefundTarget), Error> {
        let row: Option<(String, i64, String)> = sqlx::query_as(MISMATCH_SQL)
            .bind(provider)
            .bind(payment_ref)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        let (order_id, amount, currency) =
            row.ok_or_else(|| Error::not_found(format!("store: no mismatched payment {provider}:{payment_ref}")))?;
        Ok((
            order_id,
            RefundTarget {
                provider: provider.to_string(),
                payment_ref: payment_ref.to_string(),
                amount,
                currency,
                mismatch: true,
                failed: false,
                to_card: 0,
            },
        ))
    }

    pub(super) async fn refund(&self, order_id: &str) -> Result<InvokeOutcome, Error> {
        let target = self.refund_target(order_id).await?;
        if target.mismatch || target.failed {
            self.svc
                .request_refund_payment(&target.provider, &target.payment_ref)
                .await?;
        } else {
            self.svc.request_refund(order_id).await?;
        }
        Ok(done(format!("Refund of {} requested", target.payment_ref)))
    }

    pub(super) async fn refund_by_ref(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let value = |key: &str| req.input.get(key).map(|v| v.trim()).unwrap_or("");
        let (provider, payment_ref) = (value(FIELD_PROVIDER), value(FIELD_PAYMENT_REF));
        let mut errors = BTreeMap::new();
        if provider.is_empty() {
            errors.insert(FIELD_PROVIDER.to_string(), "Enter the payment provider".to_string());
        }
        if payment_ref.is_empty() {
            errors.insert(FIELD_PAYMENT_REF.to_string(), "Enter the payment ref".to_string());
        }
        if !errors.is_empty() {
            return Ok(InvokeOutcome::FieldErrors(errors));
        }
        match self.svc.request_refund_payment(provider, payment_ref).await {
            Ok(()) => Ok(done(format!("Refund of {payment_ref} requested"))),
            Err(e) if e.status == Status::NotFound => Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(
                FIELD_PAYMENT_REF.to_string(),
                "No refundable payment with that reference".to_string(),
            )]))),
            Err(e) => Err(e),
        }
    }
}

fn order_item_row(r: OrderRow) -> QueueItem {
    let OrderRow {
        id,
        user_id,
        state,
        total,
        currency,
        payment,
        handled,
        created,
        reasons,
        sinces,
        has_mismatch,
        paid_method,
        number,
        delivery_name,
        delivery_price,
        lines_total,
        choice,
        chosen_at,
        payable_until,
        code,
        code_percent,
        code_taken_off,
        cut_lines,
        cut_from,
        cut_to,
        set_names,
        set_taken_off,
        set_lines,
        set_from,
        set_to,
        extras,
        refunded_in_part,
        line_rates,
        line_sums,
        delivery_rate,
        company_name,
        company_number,
        company_address,
        recurring_percent,
        charge,
        charge_asked,
        charge_error,
        card,
    } = r;
    let mut total_cell = text(CellKind::Mono, money(total, &currency));
    total_cell
        .more
        .extend(lines_total.map(|sum| text(CellKind::Mono, format!("lines {}", money(sum, &currency)))));
    let code = code.zip(code_percent).zip(code_taken_off);
    if let (Some(sum), true) = (lines_total, code.is_some() || !set_names.is_empty()) {
        let mono = |value: String| text(CellKind::Mono, value);
        let lowered = |lines: Vec<String>, from: Vec<i64>, to: Vec<i64>| {
            lines.into_iter().zip(from).zip(to).map(|((line, from), to)| {
                mono(format!(
                    "{line}: {} -> {}",
                    money(from, &currency),
                    money(to, &currency)
                ))
            })
        };
        let off: i64 = set_taken_off.iter().sum::<i64>() + code.as_ref().map_or(0, |c| c.1);
        total_cell
            .more
            .push(mono(format!("list {}", money(sum + off, &currency))));
        total_cell.more.extend(
            set_names
                .into_iter()
                .zip(set_taken_off)
                .map(|(set, taken_off)| mono(format!("set {set}: {} off", money(taken_off, &currency)))),
        );
        if let Some(((code, percent), taken_off)) = code {
            total_cell
                .more
                .push(mono(format!("{code} -{percent}%: {} off", money(taken_off, &currency))));
        }
        total_cell.more.extend(lowered(set_lines, set_from, set_to));
        total_cell.more.extend(lowered(cut_lines, cut_from, cut_to));
    }
    let extras = extras.map(|extras| extras.0).unwrap_or_default();
    if !extras.is_empty() {
        let sum: i64 = extras.iter().map(SoldExtra::total).sum();
        total_cell
            .more
            .push(text(CellKind::Mono, format!("extras {}", money(sum, &currency))));
        total_cell.more.extend(extras.iter().map(|e| e.cell(&currency)));
    }
    total_cell
        .more
        .extend(recurring_percent.map(|percent| text(CellKind::Text, format!("subscription -{percent}%"))));
    // A free extra has no part in the VAT, as in the order's answer.
    let taxed_extras = extras.iter().filter(|e| e.price > 0);
    let taxed_extras = taxed_extras.map(|e| (Some(e.vat_rate_bp), e.total()));
    let taxed = line_rates.into_iter().zip(line_sums).chain(taxed_extras);
    let taxed_delivery: Option<Taxed> = delivery_price.map(|price| (delivery_rate, price));
    if let Some(vat) = breakdown(taxed, taxed_delivery) {
        let mono = |value: String| text(CellKind::Mono, value);
        total_cell.more.push(mono(format!("net {}", money(vat.net, &currency))));
        total_cell.more.extend(
            vat.rates
                .iter()
                .map(|r| mono(format!("{}: {}", vat_label(r.rate_bp.into()), money(r.vat, &currency)))),
        );
    }
    let mut created_cell = text(CellKind::Time, created);
    created_cell
        .more
        .extend(payable_until.map(|until| text(CellKind::Time, format!("payable until {until}"))));
    let number = number.map_or_else(dash, |n| text(CellKind::Mono, n));
    let delivery = match (delivery_name, delivery_price) {
        (Some(name), Some(price)) => text(CellKind::Text, format!("{name}, {}", money(price, &currency))),
        _ => dash(),
    };
    let mut cells: Vec<Cell> = reasons
        .iter()
        .zip(&sinces)
        .flat_map(|(reason, since)| {
            [
                toned(CellKind::Badge, reason.replace('_', " "), Some(reason_tone(reason))),
                text(CellKind::Time, format!("since {since}")),
            ]
        })
        .collect();
    if let (Some(choice), Some(at)) = (choice, chosen_at) {
        cells.extend([
            toned(CellKind::Badge, choice_label(&choice, &state), Some(Tone::Info)),
            text(CellKind::Time, format!("chosen {at}")),
        ]);
    }
    let mut cells = cells.into_iter();
    let first = cells.next().unwrap_or_else(dash);
    let mut attention = Cell {
        more: cells.collect(),
        ..first
    };
    attention.more.extend(handled.map(|h| text(CellKind::Text, h)));
    let mut actions = Vec::new();
    let mut entity = None;
    if !reasons.is_empty() && (payment.is_some() || has_mismatch) {
        actions.push(REFUND.to_string());
    }
    if reasons.iter().any(|r| r == "refund_failed") {
        actions.push(SETTLE_PROBLEMS.to_string());
    }
    if matches!(state.as_str(), "paid" | "fulfilled") && !refunded_in_part && extras.iter().any(|e| e.price > 0) {
        actions.push(REFUND_ORDER_AMOUNT.to_string());
    }
    if card.as_ref().is_some_and(|c| c.waits_for_operator(&state)) {
        actions.push(RETURN_CARD.to_string());
    }
    if actions.iter().any(|a| a != REFUND) {
        // Names the order in the audit row of the action.
        entity = Some(EntityRef {
            kind: ORDER_KIND.to_string(),
            id: id.clone(),
        });
    }
    let method = paid_method.as_deref().and_then(method_label);
    let mut payment = match payment {
        Some(paid) if wholly_by_card(&paid) => text(CellKind::Text, "paid wholly by gift card"),
        Some(paid) => Cell {
            more: Vec::from_iter(method.map(|m| text(CellKind::Text, format!("paid by {m}")))),
            ..text(CellKind::Ref, paid)
        },
        None if has_mismatch => text(CellKind::Text, "unpaid; mismatch payment below"),
        None => match charge.as_deref() {
            None => text(CellKind::Text, "no payment"),
            Some("cancelling") => text(CellKind::Text, "the charge of the saved card is being cancelled"),
            Some(_) => text(CellKind::Text, "the saved card is being charged"),
        },
    };
    if charge.is_some() {
        let asked = charge_asked.map(|at| text(CellKind::Time, format!("asked {at}")));
        payment.more.extend(asked);
    }
    let error = charge_error.map(|e| {
        toned(
            CellKind::Text,
            format!("last error of the charge: {e}"),
            Some(Tone::Err),
        )
    });
    payment.more.extend(error);
    if let Some(card) = &card {
        payment.more.extend(card.cells(&state, &currency));
    }
    let company = company_name.zip(company_number).map(|(name, number)| {
        [
            text(CellKind::Text, format!("for {name}")),
            text(CellKind::Mono, format!("NIP {number}")),
            text(CellKind::Text, company_address),
        ]
    });
    let company: Vec<Cell> = company.into_iter().flatten().collect();
    QueueItem {
        id,
        entity,
        state: state.clone(),
        attempts: 0,
        max_attempts: 0,
        next_attempt_at: None,
        last_error: None,
        payload_preview: None,
        actions,
        cells: vec![
            number,
            Cell {
                link: Some(Link::Entity(EntityRef {
                    kind: "user".to_string(),
                    id: user_id.clone(),
                })),
                more: company,
                ..text(CellKind::User, user_id)
            },
            toned(CellKind::Badge, state.clone(), order_tone(&state)),
            attention,
            delivery,
            total_cell,
            payment,
            created_cell,
        ],
    }
}

#[cfg(test)]
#[path = "admin_orders_tests.rs"]
mod tests;
