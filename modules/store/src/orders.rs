use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use bus::AnyTx;
use opsapi::{Error, Identity};
use sqlx::PgConnection;
use storeapi::{
    Attention, AttentionReason, CartLine, Order, OrderLine, OrderPage, OrderState, ProductKind, StockLevel,
    MAX_CART_LINES, MAX_FEED_BATCH, MAX_IDEMPOTENCY_KEY_BYTES, MAX_LINE_QUANTITY, SOURCE_OWN,
};
use storeevents::RefundReason;

use crate::catalog::{decode_cursor, is_uuid_text, resolve_limit, LOCK_EXISTING_SQL};
use crate::delivery::check_key;
use crate::order_delivery;
use crate::payments::VerifiedReversal;
use crate::service::{caller, internal, Service};
use crate::stock::check_levels;

pub const CHECKOUT_TTL: Duration = Duration::from_secs(35 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedPayment {
    pub order_id: String,
    pub provider: String,
    pub payment_ref: String,
    pub amount: i64,
    pub currency: String,
}

/// What a checkout asks for. The caller, `key`, `lines` and `delivery_method` identify the request;
/// `shown_total` only guards the creation of the order.
#[derive(Clone, Debug)]
pub(crate) struct CheckoutRequest {
    pub(crate) lines: Vec<CartLine>,
    pub(crate) key: String,
    pub(crate) delivery_method: Option<String>,
    pub(crate) shown_total: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaidOutcome {
    Paid,
    PaidAfterCancel,
    Mismatch,
    Unchanged,
}

macro_rules! ts {
    ($col:literal) => {
        concat!(
            "to_char(",
            $col,
            " AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')"
        )
    };
}

const ORDER_SQL: &str = concat!(
    "SELECT id, user_id, source, state, currency, total, ",
    ts!("created_at"),
    " FROM store.orders WHERE id = $1"
);

const MY_ORDERS_SQL: &str = "\
SELECT o.id FROM store.orders o \
 WHERE o.user_id = $1 \
   AND ($2::text IS NULL OR (o.created_at, o.id) < \
        (SELECT c.created_at, c.id FROM store.orders c WHERE c.id = $2 AND c.user_id = $1)) \
 ORDER BY o.created_at DESC, o.id DESC LIMIT $3";

const ATTENTION_SQL: &str = concat!(
    "SELECT reason, ",
    ts!("since"),
    " FROM store.order_attention WHERE order_id = $1"
);

const LINES_SQL: &str = "SELECT idx, product_id, kind, external_ref, title, quantity, unit_price \
     FROM store.order_lines WHERE order_id = $1 ORDER BY idx";

const LOCK_CART_SQL: &str = "\
SELECT p.id, p.source, p.kind, p.external_ref, p.title, p.retired_at IS NOT NULL, o.price, o.currency, \
       o.active AND (o.available_from IS NULL OR o.available_from <= now()) \
                AND (o.available_until IS NULL OR o.available_until > now()) \
  FROM store.products p JOIN store.offers o ON o.product_id = p.id \
 WHERE p.id = ANY ($1) ORDER BY p.id FOR NO KEY UPDATE OF p";

const REPLAY_SQL: &str = "\
SELECT o.id, d.method_key FROM store.orders o LEFT JOIN store.order_deliveries d ON d.order_id = o.id \
 WHERE o.user_id = $1 AND o.idempotency_key = $2";

const KEY_USED_SQL: &str = "SELECT EXISTS (SELECT 1 FROM store.orders WHERE user_id = $1 AND idempotency_key = $2)";

const INSERT_ORDER_SQL: &str = "\
INSERT INTO store.orders (id, user_id, idempotency_key, source, state, currency, total, expires_at) \
VALUES (gen_random_uuid()::text, $1, $2, $3, 'pending', $4, $5, now() + make_interval(secs => $6)) \
ON CONFLICT (user_id, idempotency_key) DO NOTHING RETURNING id";

const INSERT_LINES_SQL: &str = "\
INSERT INTO store.order_lines (order_id, idx, product_id, kind, external_ref, title, quantity, unit_price) \
SELECT $1, t.idx, t.product_id, t.kind, t.external_ref, t.title, t.quantity, t.unit_price \
  FROM unnest($2::int[], $3::text[], $4::text[], $5::text[], $6::text[], $7::bigint[], $8::bigint[]) \
    AS t(idx, product_id, kind, external_ref, title, quantity, unit_price)";

pub(crate) const LOCK_ORDER_PRODUCTS_SQL: &str = "\
SELECT 1 FROM store.products WHERE id IN (SELECT product_id FROM store.order_lines WHERE order_id = $1) \
 ORDER BY id FOR NO KEY UPDATE";

const MARK_PAID_SQL: &str = "\
UPDATE store.orders SET state = 'paid', paid_at = now(), paid_provider = $2, payment_ref = $3, \
       updated_at = now() \
 WHERE id = $1";

const PAID_ROW_SQL: &str = "\
SELECT user_id, source, state, currency, total, paid_provider, payment_ref FROM store.orders WHERE id = $1 FOR UPDATE";

const EXPIRE_OTHER_SESSION_SQL: &str = "\
INSERT INTO store.payment_jobs (kind, order_id, provider, ref) \
SELECT 'expire_checkout', s.order_id, s.provider, s.session_id FROM store.payment_sessions s \
 WHERE s.order_id = $1 AND s.provider <> $2 AND s.session_id IS NOT NULL \
ON CONFLICT DO NOTHING";

const TAKE_EARLY_REVERSALS_SQL: &str = "\
DELETE FROM store.early_reversals WHERE provider = $1 AND payment_ref = $2 AND order_id = $3 \
RETURNING reason, reversal_ref";

const OWN_SHORT_SQL: &str = "\
SELECT COALESCE(bool_or(COALESCE(s.level, 0) < q.qty), false) \
  FROM (SELECT product_id, sum(quantity)::bigint AS qty FROM store.order_lines \
         WHERE order_id = $1 GROUP BY product_id) q \
  LEFT JOIN store.stock_levels s ON s.product_id = q.product_id";

const LOWER_OWN_LEVELS_SQL: &str = "\
UPDATE store.stock_levels s SET level = GREATEST(s.level - q.qty, 0), updated_at = now() \
  FROM (SELECT product_id, sum(quantity)::bigint AS qty FROM store.order_lines \
         WHERE order_id = $1 GROUP BY product_id) q \
 WHERE s.product_id = q.product_id";

pub(crate) const FLAG_ORDER_SQL: &str = "\
INSERT INTO store.order_attention (order_id, reason) VALUES ($1, $2) ON CONFLICT DO NOTHING";

const RECORD_MISMATCH_SQL: &str = "\
INSERT INTO store.payment_mismatches (provider, payment_ref, order_id, amount, currency) \
VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING";

const FLAG_SHORT_SQL: &str = "\
WITH short AS ( \
  SELECT u.pid FROM unnest($1::text[]) AS u(pid) \
   WHERE COALESCE((SELECT s.level FROM store.stock_levels s WHERE s.product_id = u.pid), 0) \
       < COALESCE((SELECT sum(l.quantity) FROM store.order_lines l \
                    WHERE l.product_id = u.pid AND l.committed), 0) \
) \
INSERT INTO store.order_attention (order_id, reason) \
SELECT o.id, 'out_of_stock' FROM store.orders o \
 WHERE o.id IN (SELECT l.order_id FROM store.order_lines l JOIN short ON short.pid = l.product_id \
                 WHERE l.committed) \
   AND o.state = 'paid' AND ($2::text IS NULL OR o.id = $2) \
ON CONFLICT DO NOTHING";

const RELEASE_REFLECTED_SQL: &str = "\
UPDATE store.order_lines l SET committed = false \
  FROM store.orders o \
 WHERE o.id = l.order_id AND o.source = $1 AND l.order_id = ANY ($2) AND l.product_id = ANY ($3) \
   AND l.committed";

const CANCEL_EXPIRED_SQL: &str = "\
WITH due AS ( \
  SELECT id FROM store.orders WHERE state = 'pending' AND expires_at <= now() \
   ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED \
), cancelled AS ( \
  UPDATE store.orders o SET state = 'cancelled', cancelled_at = now(), updated_at = now() \
    FROM due WHERE o.id = due.id RETURNING o.id \
), expiring AS ( \
  INSERT INTO store.payment_jobs (kind, order_id, provider, ref) \
  SELECT 'expire_checkout', s.order_id, s.provider, s.session_id \
    FROM store.payment_sessions s JOIN cancelled c ON c.id = s.order_id \
   WHERE s.session_id IS NOT NULL \
  ON CONFLICT DO NOTHING \
) \
SELECT count(*)::bigint FROM cancelled";

type OrderRow = (String, String, String, String, String, i64, String);

type PaidRow = (String, String, String, String, i64, Option<String>, Option<String>);

type LineRow = (i32, String, String, String, String, i64, i64);

type CartRow = (String, String, String, String, String, bool, i64, String, bool);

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

fn check_request(request: &CheckoutRequest) -> Result<(), Error> {
    let CheckoutRequest {
        lines,
        key: idempotency_key,
        delivery_method,
        ..
    } = request;
    if idempotency_key.is_empty() || idempotency_key.len() > MAX_IDEMPOTENCY_KEY_BYTES {
        return Err(Error::invalid(format!(
            "idempotency_key must be 1..={MAX_IDEMPOTENCY_KEY_BYTES} bytes"
        )));
    }
    if lines.is_empty() || lines.len() > MAX_CART_LINES {
        return Err(Error::invalid(format!("a cart holds 1..={MAX_CART_LINES} lines")));
    }
    if let Some(l) = lines.iter().find(|l| !(1..=MAX_LINE_QUANTITY).contains(&l.quantity)) {
        return Err(Error::invalid(format!(
            "quantity {} is outside 1..={MAX_LINE_QUANTITY}",
            l.quantity
        )));
    }
    delivery_method.as_deref().map_or(Ok(()), check_key)
}

pub(crate) async fn cancel_expired_on(conn: &mut PgConnection, batch: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(CANCEL_EXPIRED_SQL).bind(batch).fetch_one(conn).await
}

pub(crate) fn reason_name(reason: AttentionReason) -> &'static str {
    match reason {
        AttentionReason::OutOfStock => "out_of_stock",
        AttentionReason::PaidAfterCancel => "paid_after_cancel",
        AttentionReason::RefundFailed => "refund_failed",
        AttentionReason::PaymentMismatch => "payment_mismatch",
    }
}

pub(crate) async fn flag_on(conn: &mut PgConnection, order_id: &str, reason: AttentionReason) -> Result<(), Error> {
    sqlx::query(FLAG_ORDER_SQL)
        .bind(order_id)
        .bind(reason_name(reason))
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

pub(crate) async fn event_lines_on(
    conn: &mut PgConnection,
    order_id: &str,
    source: &str,
) -> Result<Vec<storeevents::Line>, Error> {
    let lines: Vec<LineRow> = sqlx::query_as(LINES_SQL)
        .bind(order_id)
        .fetch_all(conn)
        .await
        .map_err(internal)?;
    Ok(lines
        .into_iter()
        .map(
            |(idx, product_id, kind, external_ref, _, quantity, unit_price)| storeevents::Line {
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

async fn flag_short_on(conn: &mut PgConnection, products: &[String], only: Option<&str>) -> Result<(), Error> {
    sqlx::query(FLAG_SHORT_SQL)
        .bind(products)
        .bind(only)
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

impl Service {
    /// A checkout that names no delivery method and no shown total.
    #[cfg(test)]
    pub(crate) async fn start_checkout(
        &self,
        identity: Identity,
        lines: Vec<CartLine>,
        idempotency_key: String,
    ) -> Result<Order, Error> {
        let request = CheckoutRequest {
            lines,
            key: idempotency_key,
            delivery_method: None,
            shown_total: None,
        };
        self.checkout(identity, request).await
    }

    pub(crate) async fn checkout(&self, identity: Identity, request: CheckoutRequest) -> Result<Order, Error> {
        let user = caller(&identity, "start checkout")?;
        check_request(&request)?;
        if let Some(order) = self.replay(&user, &request).await? {
            return Ok(order);
        }
        let mut tx = self.pool.begin().await.map_err(internal)?;
        match self.create_pending_on(&mut tx, &user, &request).await {
            Ok(Some(id)) => {
                tx.commit().await.map_err(internal)?;
                self.load_order(&id)
                    .await?
                    .ok_or_else(|| internal(format!("order {id} vanished after commit")))
            }
            Ok(None) => {
                tx.rollback().await.map_err(internal)?;
                self.replay(&user, &request)
                    .await?
                    .ok_or_else(|| internal("an idempotency key conflicted with no order"))
            }
            Err(e) => {
                tx.rollback().await.map_err(internal)?;
                Err(e)
            }
        }
    }

    pub(crate) async fn order_owner(&self, order_id: String) -> Result<Option<String>, Error> {
        sqlx::query_scalar("SELECT user_id FROM store.orders WHERE id = $1")
            .bind(&order_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)
    }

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
        let more = ids.len() as i64 > limit;
        let mut items = Vec::with_capacity(ids.len().min(limit as usize));
        for id in ids.iter().take(limit as usize) {
            let order = load_order_on(&mut conn, id)
                .await?
                .ok_or_else(|| internal(format!("order {id} vanished while paging")))?;
            items.push(order);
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

    #[cfg(test)]
    pub async fn mark_paid(&self, fact: VerifiedPayment) -> Result<PaidOutcome, Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let outcome = self.mark_paid_on(&mut tx, &fact).await?;
        tx.commit().await.map_err(internal)?;
        Ok(outcome)
    }

    pub async fn mark_paid_on(&self, conn: &mut PgConnection, fact: &VerifiedPayment) -> Result<PaidOutcome, Error> {
        sqlx::query(LOCK_ORDER_PRODUCTS_SQL)
            .bind(&fact.order_id)
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        let row: Option<PaidRow> = sqlx::query_as(PAID_ROW_SQL)
            .bind(&fact.order_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(internal)?;
        let Some((user_id, source, state, currency, total, paid_provider, payment_ref)) = row else {
            return Err(Error::not_found("no such order"));
        };
        let another_payment = payment_ref.is_some()
            && (paid_provider.as_deref() != Some(fact.provider.as_str())
                || payment_ref.as_deref() != Some(fact.payment_ref.as_str()));
        if fact.currency != currency || fact.amount != total || another_payment {
            sqlx::query(RECORD_MISMATCH_SQL)
                .bind(&fact.provider)
                .bind(&fact.payment_ref)
                .bind(&fact.order_id)
                .bind(fact.amount)
                .bind(&fact.currency)
                .execute(&mut *conn)
                .await
                .map_err(internal)?;
            flag_on(conn, &fact.order_id, AttentionReason::PaymentMismatch).await?;
            return Ok(PaidOutcome::Mismatch);
        }
        let outcome = match state.as_str() {
            "pending" => PaidOutcome::Paid,
            "cancelled" => PaidOutcome::PaidAfterCancel,
            _ => return Ok(PaidOutcome::Unchanged),
        };
        sqlx::query(MARK_PAID_SQL)
            .bind(&fact.order_id)
            .bind(&fact.provider)
            .bind(&fact.payment_ref)
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        if outcome == PaidOutcome::PaidAfterCancel {
            flag_on(conn, &fact.order_id, AttentionReason::PaidAfterCancel).await?;
        }
        sqlx::query("DELETE FROM store.reservations WHERE hold_id = $1")
            .bind(&fact.order_id)
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        if source == SOURCE_OWN {
            let short: bool = sqlx::query_scalar(OWN_SHORT_SQL)
                .bind(&fact.order_id)
                .fetch_one(&mut *conn)
                .await
                .map_err(internal)?;
            sqlx::query(LOWER_OWN_LEVELS_SQL)
                .bind(&fact.order_id)
                .execute(&mut *conn)
                .await
                .map_err(internal)?;
            if short {
                flag_on(conn, &fact.order_id, AttentionReason::OutOfStock).await?;
            }
        } else {
            let products: Vec<String> = sqlx::query_scalar(
                "UPDATE store.order_lines SET committed = true WHERE order_id = $1 RETURNING product_id",
            )
            .bind(&fact.order_id)
            .fetch_all(&mut *conn)
            .await
            .map_err(internal)?;
            flag_short_on(conn, &products, Some(&fact.order_id)).await?;
        }
        let paid = storeevents::OrderPaid {
            order_id: fact.order_id.clone(),
            user_id,
            currency,
            total,
            lines: event_lines_on(conn, &fact.order_id, &source).await?,
            delivery: order_delivery::paid_part_on(conn, &fact.order_id).await?,
        };
        self.bus
            .emit_tx(AnyTx::new(&mut *conn), &storeevents::ORDER_PAID, &paid)
            .await
            .map_err(internal)?;
        sqlx::query(EXPIRE_OTHER_SESSION_SQL)
            .bind(&fact.order_id)
            .bind(&fact.provider)
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        let mut early: Vec<(String, String)> = sqlx::query_as(TAKE_EARLY_REVERSALS_SQL)
            .bind(&fact.provider)
            .bind(&fact.payment_ref)
            .bind(&fact.order_id)
            .fetch_all(&mut *conn)
            .await
            .map_err(internal)?;
        early.sort_by_key(|(reason, _)| reason == "chargeback");
        for (reason, reversal_ref) in early {
            let reversal = VerifiedReversal {
                order_id: fact.order_id.clone(),
                provider: fact.provider.clone(),
                payment_ref: fact.payment_ref.clone(),
                reversal_ref,
                reason: if reason == "chargeback" {
                    RefundReason::Chargeback
                } else {
                    RefundReason::Refund
                },
            };
            self.apply_reversal_on(conn, &reversal).await?;
        }
        Ok(outcome)
    }

    pub(crate) async fn set_stock(
        &self,
        source: String,
        levels: Vec<StockLevel>,
        reflected_orders: Vec<String>,
    ) -> Result<(), Error> {
        check_levels(&source, &levels)?;
        if reflected_orders.len() > MAX_FEED_BATCH {
            return Err(Error::invalid(format!(
                "at most {MAX_FEED_BATCH} reflected orders per call"
            )));
        }
        let mut tx = self.pool.begin().await.map_err(internal)?;
        sqlx::query(LOCK_EXISTING_SQL)
            .bind(&source)
            .bind(levels.iter().map(|l| l.external_ref.clone()).collect::<Vec<_>>())
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        let applied = self.apply_levels_on(&mut tx, &source, &levels).await?;
        if !applied.is_empty() {
            // A reflected order's committed line drops only for a product whose level this call applied.
            sqlx::query(RELEASE_REFLECTED_SQL)
                .bind(&source)
                .bind(&reflected_orders)
                .bind(&applied)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
            flag_short_on(&mut tx, &applied, None).await?;
        }
        tx.commit().await.map_err(internal)
    }

    async fn replay(&self, user: &str, request: &CheckoutRequest) -> Result<Option<Order>, Error> {
        let placed: Option<(String, Option<String>)> = sqlx::query_as(REPLAY_SQL)
            .bind(user)
            .bind(&request.key)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let Some((id, delivery_method)) = placed else {
            return Ok(None);
        };
        let order = self
            .load_order(&id)
            .await?
            .ok_or_else(|| internal(format!("order {id} vanished")))?;
        let same = delivery_method == request.delivery_method
            && order.lines.len() == request.lines.len()
            && order
                .lines
                .iter()
                .zip(&request.lines)
                .all(|(o, l)| o.product_id == l.product_id && o.quantity == l.quantity);
        if same {
            Ok(Some(order))
        } else {
            Err(Error::conflict(
                "the idempotency key was used for another cart or delivery method",
            ))
        }
    }

    /// `None` when the caller's key already has an order.
    pub(crate) async fn create_pending_on(
        &self,
        conn: &mut PgConnection,
        user: &str,
        request: &CheckoutRequest,
    ) -> Result<Option<String>, Error> {
        let lines = &request.lines;
        let ids: Vec<String> = lines
            .iter()
            .map(|l| l.product_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let rows: Vec<CartRow> = sqlx::query_as(LOCK_CART_SQL)
            .bind(&ids)
            .fetch_all(&mut *conn)
            .await
            .map_err(internal)?;
        // The same request may have committed while this one waited for the products: its order answers, not
        // a refusal from what changed since.
        let used: bool = sqlx::query_scalar(KEY_USED_SQL)
            .bind(user)
            .bind(&request.key)
            .fetch_one(&mut *conn)
            .await
            .map_err(internal)?;
        if used {
            return Ok(None);
        }
        let by_id: HashMap<&str, &CartRow> = rows.iter().map(|r| (r.0.as_str(), r)).collect();
        if let Some(l) = lines.iter().find(|l| !by_id.contains_key(l.product_id.as_str())) {
            return Err(Error::not_found(format!("no such product {}", l.product_id)));
        }
        if rows.iter().map(|r| r.1.as_str()).collect::<BTreeSet<_>>().len() > 1 {
            return Err(Error::invalid("a cart holds products of one source only"));
        }
        if rows.iter().map(|r| r.7.as_str()).collect::<BTreeSet<_>>().len() > 1 {
            return Err(Error::invalid("a cart's offers must share one currency"));
        }
        if let Some(r) = rows.iter().find(|r| r.5 || !r.8) {
            return Err(Error::conflict(format!("product {} is off sale", r.0)));
        }
        let source = &rows[0].1;
        let currency = &rows[0].7;
        let lines_total: i64 = lines.iter().map(|l| by_id[l.product_id.as_str()].6 * l.quantity).sum();
        let method = request.delivery_method.as_deref();
        let delivery = order_delivery::choose_on(conn, method, currency, lines_total).await?;
        let total = lines_total + delivery.as_ref().map_or(0, |d| d.price);
        if request.shown_total.is_some_and(|shown| shown != total) {
            return Err(Error::conflict("the total is not the one the customer was shown"));
        }
        let id: Option<String> = sqlx::query_scalar(INSERT_ORDER_SQL)
            .bind(user)
            .bind(&request.key)
            .bind(source)
            .bind(currency)
            .bind(total)
            .bind(CHECKOUT_TTL.as_secs_f64())
            .fetch_optional(&mut *conn)
            .await
            .map_err(internal)?;
        let Some(id) = id else {
            return Ok(None);
        };
        self.reserve_on(conn, &id, lines, CHECKOUT_TTL).await?;
        let line_rows: Vec<&CartRow> = lines.iter().map(|l| by_id[l.product_id.as_str()]).collect();
        sqlx::query(INSERT_LINES_SQL)
            .bind(&id)
            .bind((0..lines.len() as i32).collect::<Vec<_>>())
            .bind(line_rows.iter().map(|r| r.0.clone()).collect::<Vec<_>>())
            .bind(line_rows.iter().map(|r| r.2.clone()).collect::<Vec<_>>())
            .bind(line_rows.iter().map(|r| r.3.clone()).collect::<Vec<_>>())
            .bind(line_rows.iter().map(|r| r.4.clone()).collect::<Vec<_>>())
            .bind(lines.iter().map(|l| l.quantity).collect::<Vec<_>>())
            .bind(line_rows.iter().map(|r| r.6).collect::<Vec<_>>())
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        if let Some(delivery) = &delivery {
            order_delivery::store_on(conn, &id, delivery).await?;
        }
        Ok(Some(id))
    }
}

pub(crate) async fn load_order_on(conn: &mut PgConnection, order_id: &str) -> Result<Option<Order>, Error> {
    let row: Option<OrderRow> = sqlx::query_as(ORDER_SQL)
        .bind(order_id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(internal)?;
    let Some((id, user_id, source, state, currency, total, created_at)) = row else {
        return Ok(None);
    };
    let lines: Vec<LineRow> = sqlx::query_as(LINES_SQL)
        .bind(order_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(internal)?;
    let lines = lines
        .into_iter()
        .map(|(idx, product_id, kind, external_ref, title, quantity, unit_price)| {
            Ok(OrderLine {
                index: idx as u32,
                product_id,
                kind: parse_kind(&kind)?,
                external_ref,
                title,
                quantity,
                unit_price,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let flags: Vec<(String, String)> = sqlx::query_as(ATTENTION_SQL)
        .bind(order_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(internal)?;
    let mut attention = flags
        .into_iter()
        .map(|(reason, since)| {
            Ok(Attention {
                reason: parse_reason(&reason)?,
                since,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    attention.sort_by_key(|a| a.reason);
    Ok(Some(Order {
        id,
        user_id,
        source,
        state: parse_state(&state)?,
        currency,
        total,
        lines,
        attention,
        created_at,
    }))
}
