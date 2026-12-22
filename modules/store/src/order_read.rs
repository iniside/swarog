//! Reading orders: a fixed number of queries whatever the number of orders.

use std::collections::HashMap;

use opsapi::{Error, Identity};
use sqlx::PgConnection;
use storeapi::{
    Attention, AttentionReason, LocalText, Order, OrderDelivery, OrderLine, OrderPage, OrderState, ProductKind,
};

use crate::catalog::{decode_cursor, is_uuid_text, resolve_limit};
use crate::service::{caller, internal, Service};

macro_rules! ts {
    ($col:literal) => {
        concat!(
            "to_char(",
            $col,
            " AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')"
        )
    };
}

// `expires_at` is told only while `begin_payment` would take the order.
const ORDERS_SQL: &str = concat!(
    "SELECT o.id, o.user_id, o.source, o.state, o.currency, o.total, ",
    ts!("o.created_at"),
    ", CASE WHEN o.state = 'pending' AND o.expires_at > now() THEN ",
    ts!("o.expires_at"),
    " END, n.number, d.method_key, d.name_pl, d.name_en, d.price \
       FROM store.orders o \
       LEFT JOIN store.order_numbers n ON n.order_id = o.id \
       LEFT JOIN store.order_deliveries d ON d.order_id = o.id \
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

const LINES_SQL: &str = "\
SELECT order_id, idx, product_id, kind, external_ref, title, quantity, unit_price \
  FROM store.order_lines WHERE order_id = ANY ($1) ORDER BY order_id, idx";

type OrderRow = (
    String,
    String,
    String,
    String,
    String,
    i64,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
);

type LineRow = (String, i32, String, String, String, String, i64, i64);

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
        .map(
            |(_, idx, product_id, kind, external_ref, _, quantity, unit_price)| storeevents::Line {
                index: idx as u32,
                product_id,
                kind,
                source: source.to_owned(),
                external_ref,
                quantity,
                unit_price,
            },
        )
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
    for (order_id, idx, product_id, kind, external_ref, title, quantity, unit_price) in
        line_rows_on(conn, order_ids).await?
    {
        lines.entry(order_id).or_default().push(OrderLine {
            index: idx as u32,
            product_id,
            kind: parse_kind(&kind)?,
            external_ref,
            title,
            quantity,
            unit_price,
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
        let (id, user_id, source, state, currency, total, created_at, payable_until, number, key, pl, en, price) = row;
        let lines = lines.remove(&id).unwrap_or_default();
        let mut attention = attention.remove(&id).unwrap_or_default();
        attention.sort_by_key(|a| a.reason);
        let delivery = key.zip(price).map(|(key, price)| OrderDelivery {
            key,
            names: LocalText { pl, en },
            price,
        });
        let order = Order {
            id: id.clone(),
            user_id,
            source,
            state: parse_state(&state)?,
            currency,
            total,
            lines_total: Some(lines.iter().map(|l| l.unit_price * l.quantity).sum()),
            lines,
            delivery,
            number,
            attention,
            created_at,
            payable_until,
        };
        orders.insert(id, order);
    }
    Ok(order_ids.iter().filter_map(|id| orders.remove(*id)).collect())
}

pub(crate) async fn load_order_on(conn: &mut PgConnection, order_id: &str) -> Result<Option<Order>, Error> {
    Ok(load_orders_on(conn, &[order_id]).await?.pop())
}

impl Service {
    pub(crate) async fn my_orders(&self, identity: Identity, cursor: String, limit: i64) -> Result<OrderPage, Error> {
        let user = caller(&identity, "list my orders")?;
        let after = decode_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        let mut conn = self.pool.acquire().await.map_err(internal)?;
        let mut ids: Vec<String> = sqlx::query_scalar(MY_ORDERS_SQL)
            .bind(&user)
            .bind(after)
            .bind(limit + 1)
            .fetch_all(&mut *conn)
            .await
            .map_err(internal)?;
        let more = ids.len() as i64 > limit;
        ids.truncate(limit as usize);
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        let items = load_orders_on(&mut conn, &ids).await?;
        if items.len() != ids.len() {
            return Err(internal("an order vanished while paging"));
        }
        let next_cursor = match (more, items.last()) {
            (true, Some(last)) => last.id.clone(),
            _ => String::new(),
        };
        Ok(OrderPage { items, next_cursor })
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
