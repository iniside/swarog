//! Reading orders: a fixed number of queries whatever the number of orders.

use std::collections::HashMap;

use opsapi::{Error, Identity};
use sqlx::types::Json;
use sqlx::PgConnection;
use storeapi::{
    Attention, AttentionReason, LocalText, Order, OrderCard, OrderCode, OrderDelivery, OrderLine, OrderPage,
    OrderRecurring, OrderSet, OrderState, ProductKind, StockChoice,
};

use crate::card_on_order::shown;
use crate::catalog::{decode_cursor, is_uuid_text, resolve_limit};
use crate::order_cards::BY_CARD;
use crate::order_choices::{mismatched, parse_decision};
use crate::order_company::CompanyColumns;
use crate::order_extras::{line_extras_json, LineExtraRow};
use crate::recurring_charges::CHARGED;
use crate::service::{caller, internal, Service};
use crate::vat::{breakdown, net_of, net_of_delivery, Taxed};

macro_rules! ts {
    ($col:literal) => {
        concat!(
            "to_char(",
            $col,
            " AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')"
        )
    };
}
pub(crate) use ts;

// `payable_until` is told only while `begin_payment` would take the order. The refund job is matched by
// the payment that paid the order: the refund of a mismatched payment is a job of the same order. The sets
// are in the order `set_rule` applies them.
const ORDERS_SQL: &str = concat!(
    "SELECT o.id, o.user_id, o.source, o.state, o.currency, o.total, ",
    ts!("o.created_at"),
    " AS created_at, CASE WHEN o.state = 'pending' AND o.expires_at > now() AND isfinite(o.expires_at) THEN ",
    ts!("o.expires_at"),
    " END AS payable_until, n.number, \
       d.method_key AS delivery_key, d.name_pl AS delivery_pl, d.name_en AS delivery_en, d.price AS delivery_price, \
       dk.kind AS delivery_kind, dv.rate_bp AS delivery_vat_rate_bp, dd.estimated_days AS delivery_days, \
       pc.code, pc.percent AS code_percent, pc.taken_off AS code_taken_off, \
       co.company_id, co.name AS company_name, co.tax_number AS company_tax_number, co.line1 AS company_line1, \
       co.line2 AS company_line2, co.postal_code AS company_postal_code, co.city AS company_city, \
       co.country AS company_country, ao.approval_id, \
       gc.card_id, gc.card_number, gc.state AS card_state, gc.amount AS card_amount, \
       (SELECT LEAST(sum(k.lines_amount + k.delivery_amount), gc.amount)::bigint \
          FROM store.partial_refunds pr CROSS JOIN LATERAL store.refund_on_card(pr.id) k \
         WHERE pr.order_id = o.id AND pr.state IN ('done', 'failed')) AS card_refunded, \
       sc.choice AS stock_choice, sc.revision AS stock_choice_revision, \
       rc.percent AS recurring_percent, rc.list_price AS recurring_list_price, \
       COALESCE(o.state = 'pending' AND NOT isfinite(o.expires_at), false) AS being_charged, ",
    ts!("sc.chosen_at"),
    " AS stock_chosen_at, \
       CASE WHEN o.state = 'paid' AND EXISTS (SELECT 1 FROM store.order_attention oa \
                                               WHERE oa.order_id = o.id AND oa.reason = 'out_of_stock') \
            THEN ARRAY(SELECT s.choice FROM store.stock_choice_answers(o.id) s WHERE s.answer IS NULL \
                        ORDER BY s.choice DESC) END AS open_stock_choices, \
       mp.amounts AS mismatch_amounts, mp.currencies AS mismatch_currencies, \
       mp.states AS mismatch_states, ",
    ts!("o.paid_at"),
    " AS paid_at, o.paid_provider, pm.method AS paid_method, ",
    ts!("o.cancelled_at"),
    " AS cancelled_at, CASE WHEN j.state = 'pending' OR rf.order_id IS NOT NULL THEN ",
    ts!("j.created_at"),
    " END AS refund_requested_at, ",
    ts!("rf.created_at"),
    " AS refunded_at, ",
    ts!("cb.created_at"),
    " AS charged_back_at, \
       (SELECT NULLIF(p.made, 0)::bigint FROM store.refunded_in_parts(o.id) p) AS refunded_in_parts, \
       (SELECT json_agg(json_build_object('id', os.set_id, \
                                          'name', json_build_object('pl', os.name_pl, 'en', os.name_en), \
                                          'percent', os.percent, 'times', os.times, 'taken_off', os.taken_off) \
                        ORDER BY os.percent DESC, os.set_id COLLATE \"C\") \
          FROM store.order_sets os WHERE os.order_id = o.id) AS sets \
       FROM store.orders o \
       LEFT JOIN store.order_numbers n ON n.order_id = o.id \
       LEFT JOIN store.order_deliveries d ON d.order_id = o.id \
       LEFT JOIN store.order_delivery_kinds dk ON dk.order_id = o.id \
       LEFT JOIN store.order_delivery_vat_rates dv ON dv.order_id = o.id \
       LEFT JOIN store.order_delivery_days dd ON dd.order_id = o.id \
       LEFT JOIN store.order_companies co ON co.order_id = o.id \
       LEFT JOIN store.company_approval_orders ao ON ao.order_id = o.id \
       LEFT JOIN store.order_promo_codes pc ON pc.order_id = o.id \
       LEFT JOIN store.stock_choices sc ON sc.order_id = o.id \
       LEFT JOIN store.recurring_orders rc ON rc.order_id = o.id \
       LEFT JOIN store.order_cards gc \
              ON gc.order_id = o.id AND gc.state <> 'released' AND gc.state <> 'releasing' \
       LEFT JOIN LATERAL ( \
         SELECT array_agg(m.amount ORDER BY m.received_at, m.provider, m.payment_ref) AS amounts, \
                array_agg(m.currency ORDER BY m.received_at, m.provider, m.payment_ref) AS currencies, \
                array_agg(m.state ORDER BY m.received_at, m.provider, m.payment_ref) AS states \
           FROM store.mismatched_payments(o.id) m) mp ON true \
       LEFT JOIN store.payment_methods pm ON pm.provider = o.paid_provider AND pm.payment_ref = o.payment_ref \
       LEFT JOIN store.payment_jobs j ON j.kind = 'refund' AND j.provider = o.paid_provider \
                                     AND j.ref = o.payment_ref AND j.order_id = o.id \
       LEFT JOIN store.order_reversals rf ON rf.order_id = o.id AND rf.reason = 'refund' \
       LEFT JOIN store.order_reversals cb ON cb.order_id = o.id AND cb.reason = 'chargeback' \
      WHERE o.id = ANY ($1)"
);

const MY_ORDERS_SQL: &str = "\
SELECT o.id FROM store.orders o \
 WHERE o.user_id = $1 \
   AND ($2::text IS NULL OR (o.created_at, o.id) < \
        (SELECT c.created_at, c.id FROM store.orders c WHERE c.id = $2 AND c.user_id = $1)) \
 ORDER BY o.created_at DESC, o.id DESC LIMIT $3";

const ATTENTION_SQL: &str = concat!(
    "SELECT order_id, reason, ",
    ts!("since"),
    " FROM store.order_attention WHERE order_id = ANY ($1)"
);

const LINES_SQL: &str = concat!(
    "SELECT l.order_id, l.idx, l.product_id, l.kind, l.external_ref, l.title, l.quantity, l.unit_price, p.list_price, \
       s.set_id, s.list_price AS price_before_set, v.rate_bp AS vat_rate_bp, ",
    line_extras_json!(),
    " AS extras \
  FROM store.order_lines l \
  LEFT JOIN store.order_line_list_prices p ON p.order_id = l.order_id AND p.idx = l.idx \
  LEFT JOIN store.order_line_sets s ON s.order_id = l.order_id AND s.idx = l.idx \
  LEFT JOIN store.order_line_vat_rates v ON v.order_id = l.order_id AND v.idx = l.idx \
 WHERE l.order_id = ANY ($1) ORDER BY l.order_id, l.idx"
);

#[derive(sqlx::FromRow)]
struct OrderRow {
    id: String,
    user_id: String,
    source: String,
    state: String,
    currency: String,
    total: i64,
    created_at: String,
    payable_until: Option<String>,
    number: Option<String>,
    delivery_key: Option<String>,
    delivery_pl: Option<String>,
    delivery_en: Option<String>,
    delivery_price: Option<i64>,
    delivery_kind: Option<String>,
    delivery_vat_rate_bp: Option<i32>,
    delivery_days: Option<i32>,
    code: Option<String>,
    code_percent: Option<i32>,
    code_taken_off: Option<i64>,
    stock_choice: Option<String>,
    stock_choice_revision: Option<i64>,
    stock_chosen_at: Option<String>,
    open_stock_choices: Option<Vec<String>>,
    mismatch_amounts: Option<Vec<i64>>,
    mismatch_currencies: Option<Vec<String>>,
    mismatch_states: Option<Vec<String>>,
    paid_at: Option<String>,
    paid_provider: Option<String>,
    paid_method: Option<String>,
    cancelled_at: Option<String>,
    refund_requested_at: Option<String>,
    refunded_at: Option<String>,
    charged_back_at: Option<String>,
    refunded_in_parts: Option<i64>,
    sets: Option<Json<Vec<OrderSet>>>,
    approval_id: Option<String>,
    recurring_percent: Option<i32>,
    recurring_list_price: Option<i64>,
    being_charged: bool,
    card_id: Option<String>,
    card_number: Option<String>,
    card_state: Option<String>,
    card_amount: Option<i64>,
    card_refunded: Option<i64>,
    #[sqlx(flatten)]
    company: CompanyColumns,
}

#[derive(sqlx::FromRow)]
struct LineRow {
    order_id: String,
    idx: i32,
    product_id: String,
    kind: String,
    external_ref: String,
    title: String,
    quantity: i64,
    unit_price: i64,
    list_price: Option<i64>,
    set_id: Option<String>,
    price_before_set: Option<i64>,
    vat_rate_bp: Option<i32>,
    extras: Option<Json<Vec<LineExtraRow>>>,
}

impl LineRow {
    fn take_extras(&mut self) -> Vec<LineExtraRow> {
        self.extras.take().map(|extras| extras.0).unwrap_or_default()
    }
}

/// What the extras of an order come to.
#[derive(Default)]
struct ExtrasOf {
    total: Option<i64>,
    taxed: Vec<Taxed>,
}

fn parse_state(s: &str) -> Result<OrderState, Error> {
    Ok(match s {
        "pending" => OrderState::Pending,
        "paid" => OrderState::Paid,
        "fulfilled" => OrderState::Fulfilled,
        "refunded" => OrderState::Refunded,
        "chargeback" => OrderState::Chargeback,
        "cancelled" => OrderState::Cancelled,
        other => return Err(internal(format!("unknown order state {other:?}"))),
    })
}

fn parse_reason(s: &str) -> Result<AttentionReason, Error> {
    Ok(match s {
        "out_of_stock" => AttentionReason::OutOfStock,
        "paid_after_cancel" => AttentionReason::PaidAfterCancel,
        "refund_failed" => AttentionReason::RefundFailed,
        "payment_mismatch" => AttentionReason::PaymentMismatch,
        other => return Err(internal(format!("unknown attention reason {other:?}"))),
    })
}

fn parse_kind(s: &str) -> Result<ProductKind, Error> {
    match s {
        "physical" => Ok(ProductKind::Physical),
        other => Err(internal(format!("unknown product kind {other:?}"))),
    }
}

async fn line_rows_on(conn: &mut PgConnection, order_ids: &[&str]) -> Result<Vec<LineRow>, Error> {
    sqlx::query_as(LINES_SQL)
        .bind(order_ids)
        .fetch_all(conn)
        .await
        .map_err(internal)
}

pub(crate) async fn event_lines_on(
    conn: &mut PgConnection,
    order_id: &str,
    source: &str,
) -> Result<Vec<storeevents::Line>, Error> {
    Ok(line_rows_on(conn, &[order_id])
        .await?
        .into_iter()
        .map(|mut l| storeevents::Line {
            extras: l.take_extras().into_iter().map(LineExtraRow::of_event).collect(),
            index: l.idx as u32,
            product_id: l.product_id,
            kind: l.kind,
            source: source.to_owned(),
            external_ref: l.external_ref,
            quantity: l.quantity,
            unit_price: l.unit_price,
        })
        .collect())
}

/// The named orders that exist, in the order of `order_ids`.
async fn load_orders_on(conn: &mut PgConnection, order_ids: &[&str]) -> Result<Vec<Order>, Error> {
    let rows: Vec<OrderRow> = sqlx::query_as(ORDERS_SQL)
        .bind(order_ids)
        .fetch_all(&mut *conn)
        .await
        .map_err(internal)?;
    let mut lines: HashMap<String, Vec<OrderLine>> = HashMap::new();
    let mut taxed: HashMap<String, Vec<Taxed>> = HashMap::new();
    let mut beside: HashMap<String, ExtrasOf> = HashMap::new();
    for mut l in line_rows_on(conn, order_ids).await? {
        let extras = l.take_extras();
        if !extras.is_empty() {
            let of_order = beside.entry(l.order_id.clone()).or_default();
            let sum: i64 = extras.iter().map(|e| e.price * l.quantity).sum();
            *of_order.total.get_or_insert(0) += sum;
            of_order.taxed.extend(extras.iter().filter_map(|e| e.taxed(l.quantity)));
        }
        let of_order = taxed.entry(l.order_id.clone()).or_default();
        of_order.push((l.vat_rate_bp, l.unit_price * l.quantity));
        lines.entry(l.order_id).or_default().push(OrderLine {
            index: l.idx as u32,
            product_id: l.product_id,
            kind: parse_kind(&l.kind)?,
            external_ref: l.external_ref,
            title: l.title,
            quantity: l.quantity,
            unit_price: l.unit_price,
            list_price: l.list_price,
            set: l.set_id,
            price_before_set: l.price_before_set,
            net_price: None,
            net_total: None,
            extras: extras.into_iter().map(LineExtraRow::of_order).collect(),
        });
    }
    let flags: Vec<(String, String, String)> = sqlx::query_as(ATTENTION_SQL)
        .bind(order_ids)
        .fetch_all(conn)
        .await
        .map_err(internal)?;
    let mut attention: HashMap<String, Vec<Attention>> = HashMap::new();
    for (order_id, reason, since) in flags {
        attention.entry(order_id).or_default().push(Attention {
            reason: parse_reason(&reason)?,
            since,
        });
    }
    let mut orders = HashMap::with_capacity(rows.len());
    for row in rows {
        let mut lines = lines.remove(&row.id).unwrap_or_default();
        let taxed = taxed.remove(&row.id).unwrap_or_default();
        let extras = beside.remove(&row.id).unwrap_or_default();
        let taxed_delivery = row.delivery_price.map(|price| (row.delivery_vat_rate_bp, price));
        let company = row.company.company();
        if company.is_some() {
            for (line, (rate, gross)) in lines.iter_mut().zip(&taxed) {
                line.net_price = rate.map(|rate| net_of(line.unit_price, rate));
                line.net_total = rate.map(|rate| net_of(*gross, rate));
            }
        }
        let delivery_net = taxed_delivery.filter(|_| company.is_some()).and_then(net_of_delivery);
        let vat = breakdown(taxed.into_iter().chain(extras.taxed), taxed_delivery);
        let mut attention = attention.remove(&row.id).unwrap_or_default();
        attention.sort_by_key(|a| a.reason);
        let delivery = row
            .delivery_key
            .zip(row.delivery_price)
            .map(|(key, price)| OrderDelivery {
                key,
                names: LocalText {
                    pl: row.delivery_pl,
                    en: row.delivery_en,
                },
                price,
                kind: row.delivery_kind,
                net_price: delivery_net,
                estimated_days: row.delivery_days.map(|days| days.max(0) as u32),
            });
        let code = row.code.zip(row.code_percent).zip(row.code_taken_off);
        let code = code.map(|((code, percent), taken_off)| OrderCode {
            code,
            percent: percent.into(),
            taken_off,
        });
        let recurring = row.recurring_percent.zip(row.recurring_list_price);
        let recurring = recurring.map(|(percent, list_price)| OrderRecurring {
            percent: percent.into(),
            list_price,
            charging: Some(row.being_charged),
        });
        let card = row.card_id.zip(row.card_state);
        let card = card.map(|(id, state)| OrderCard {
            refunded_in_parts: row.refunded_in_parts.and(row.card_refunded),
            ..shown(id, row.card_number, &state, row.card_amount, row.total)
        });
        let choice = row.stock_choice.zip(row.stock_chosen_at).zip(row.stock_choice_revision);
        let stock_choice = match choice {
            None => None,
            Some(((choice, chosen_at), revision)) => Some(StockChoice {
                decision: parse_decision(&choice)?,
                chosen_at,
                revision,
            }),
        };
        let open_stock_choices = row
            .open_stock_choices
            .map(|open| open.iter().map(|choice| parse_decision(choice)).collect())
            .transpose()?;
        let mismatched_payments = mismatched(
            row.mismatch_amounts.unwrap_or_default(),
            row.mismatch_currencies.unwrap_or_default(),
            row.mismatch_states.unwrap_or_default(),
        )?;
        let id = row.id.clone();
        let order = Order {
            id: row.id,
            user_id: row.user_id,
            source: row.source,
            state: parse_state(&row.state)?,
            currency: row.currency,
            total: row.total,
            lines_total: Some(lines.iter().map(|l| l.unit_price * l.quantity).sum()),
            extras_total: extras.total,
            lines,
            delivery,
            number: row.number,
            attention,
            created_at: row.created_at,
            payable_until: row.payable_until,
            paid_at: row.paid_at,
            paid_provider: row
                .paid_provider
                .filter(|provider| provider != CHARGED && provider != BY_CARD),
            paid_method: row.paid_method,
            cancelled_at: row.cancelled_at,
            refund_requested_at: row.refund_requested_at,
            refunded_at: row.refunded_at,
            charged_back_at: row.charged_back_at,
            refunded_in_parts: row.refunded_in_parts,
            code,
            sets: row.sets.map(|sets| sets.0).unwrap_or_default(),
            stock_choice,
            open_stock_choices,
            mismatched_payments,
            vat,
            company,
            approval_id: row.approval_id,
            recurring,
            card,
        };
        orders.insert(id, order);
    }
    Ok(order_ids.iter().filter_map(|id| orders.remove(*id)).collect())
}

pub(crate) async fn load_order_on(conn: &mut PgConnection, order_id: &str) -> Result<Option<Order>, Error> {
    Ok(load_orders_on(conn, &[order_id]).await?.pop())
}

/// The page of the orders `ids`, which were read with one more than `limit` to tell whether there is a next one.
pub(crate) async fn page_on(conn: &mut PgConnection, mut ids: Vec<String>, limit: i64) -> Result<OrderPage, Error> {
    let more = ids.len() as i64 > limit;
    ids.truncate(limit as usize);
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let items = load_orders_on(conn, &ids).await?;
    if items.len() != ids.len() {
        return Err(internal("an order vanished while paging"));
    }
    let next_cursor = match (more, items.last()) {
        (true, Some(last)) => last.id.clone(),
        _ => String::new(),
    };
    Ok(OrderPage { items, next_cursor })
}

impl Service {
    pub(crate) async fn my_orders(&self, identity: Identity, cursor: String, limit: i64) -> Result<OrderPage, Error> {
        let user = caller(&identity, "list my orders")?;
        let after = decode_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        let mut conn = self.pool.acquire().await.map_err(internal)?;
        let ids: Vec<String> = sqlx::query_scalar(MY_ORDERS_SQL)
            .bind(&user)
            .bind(after)
            .bind(limit + 1)
            .fetch_all(&mut *conn)
            .await
            .map_err(internal)?;
        page_on(&mut conn, ids, limit).await
    }

    pub(crate) async fn get_my_order(&self, identity: Identity, order_id: String) -> Result<Order, Error> {
        let user = caller(&identity, "get my order")?;
        if !is_uuid_text(&order_id) {
            return Err(Error::not_found("no such order"));
        }
        match self.load_order(&order_id).await? {
            Some(order) if order.user_id == user => Ok(order),
            _ => Err(Error::not_found("no such order")),
        }
    }

    pub(crate) async fn load_order(&self, order_id: &str) -> Result<Option<Order>, Error> {
        let mut conn = self.pool.acquire().await.map_err(internal)?;
        load_order_on(&mut conn, order_id).await
    }
}

#[cfg(test)]
#[path = "order_read_tests.rs"]
mod tests;
