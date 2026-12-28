use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use bus::AnyTx;
use companiesapi::Company;
use opsapi::{Error, Identity};
use sqlx::types::Json;
use sqlx::PgConnection;
use storeapi::{
    AttentionReason, CartLine, Order, StockLevel, CHECKOUT_KEY_USED, CHECKOUT_SHOWN_TOTAL_MISSING,
    CHECKOUT_TOTAL_CHANGED, MAX_CART_LINES, MAX_FEED_BATCH, MAX_IDEMPOTENCY_KEY_BYTES, MAX_LINE_QUANTITY, SOURCE_OWN,
};
use storeevents::RefundReason;

use crate::cart_rule::{PaidPieces, PricedCart};
use crate::catalog::{is_uuid_text, on_sale, LOCK_EXISTING_SQL};
use crate::delivery::check_key;
use crate::order_company;
use crate::order_delivery;
use crate::order_number;
use crate::order_promo;
use crate::order_read::{event_lines_on, load_order_on};
use crate::order_sets;
use crate::payment_methods::Method;
use crate::payments::VerifiedReversal;
use crate::product_sets::{in_force, InForce, InForceJson};
use crate::promo_codes::code_of;
use crate::promo_rule::{list_total, ListLine, Refusal};
use crate::service::{caller, internal, Service};
use crate::short_orders::{mark_below_committed_on, mark_order_on};
use crate::stock::check_levels;

pub const CHECKOUT_TTL: Duration = Duration::from_secs(35 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedPayment {
    pub order_id: String,
    pub provider: String,
    pub payment_ref: String,
    pub amount: i64,
    pub currency: String,
    /// What the provider's verified answer says, never what the customer chose.
    pub method: Option<Method>,
    /// The checkout session the payment came from, where the provider tells it.
    pub session_id: Option<String>,
}

/// What a checkout asks for. The caller, `key`, `lines`, `delivery_method`, `code` and `company_id`
/// identify the request; `shown_total` only guards the creation of the order.
#[derive(Clone, Debug)]
pub(crate) struct CheckoutRequest {
    pub(crate) lines: Vec<CartLine>,
    pub(crate) key: String,
    pub(crate) delivery_method: Option<String>,
    pub(crate) shown_total: Option<i64>,
    /// As the customer typed it.
    pub(crate) code: Option<String>,
    /// The company it is for; without one the order is private.
    pub(crate) company_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaidOutcome {
    Paid,
    PaidAfterCancel,
    Mismatch,
    Unchanged,
}

const LOCK_CART_SQL: &str = concat!(
    "SELECT p.id, p.source, p.kind, p.external_ref, p.title, o.price, o.currency, ",
    on_sale!(),
    ", d.vat_rate_bp FROM store.products p JOIN store.offers o ON o.product_id = p.id \
       LEFT JOIN store.product_details d ON d.product_id = p.id \
      WHERE p.id = ANY ($1) ORDER BY p.id FOR NO KEY UPDATE OF p"
);

const REPLAY_SQL: &str = "SELECT id FROM store.orders WHERE user_id = $1 AND idempotency_key = $2";

/// Whether the key has an order, and the sets in force with what a code does beside them.
const KEY_AND_SETS_SQL: &str = concat!(
    "SELECT EXISTS (SELECT 1 FROM store.orders WHERE user_id = $2 AND idempotency_key = $3), ",
    in_force!()
);

const INSERT_ORDER_SQL: &str = "\
INSERT INTO store.orders (id, user_id, idempotency_key, source, state, currency, total, expires_at) \
VALUES (gen_random_uuid()::text, $1, $2, $3, 'pending', $4, $5, now() + make_interval(secs => $6)) \
ON CONFLICT (user_id, idempotency_key) DO NOTHING RETURNING id";

const INSERT_LINES_SQL: &str = "\
WITH rated AS ( \
  INSERT INTO store.order_line_vat_rates (order_id, idx, rate_bp) \
  SELECT $1, r.idx, r.rate_bp FROM unnest($2::int[], $9::int[]) AS r(idx, rate_bp) WHERE r.rate_bp IS NOT NULL \
) \
INSERT INTO store.order_lines (order_id, idx, product_id, kind, external_ref, title, quantity, unit_price) \
SELECT $1, t.idx, t.product_id, t.kind, t.external_ref, t.title, t.quantity, t.unit_price \
  FROM unnest($2::int[], $3::text[], $4::text[], $5::text[], $6::text[], $7::bigint[], $8::bigint[]) \
    AS t(idx, product_id, kind, external_ref, title, quantity, unit_price)";

pub(crate) const LOCK_ORDER_PRODUCTS_SQL: &str = "\
SELECT 1 FROM store.products WHERE id IN (SELECT product_id FROM store.order_lines WHERE order_id = $1) \
 ORDER BY id FOR NO KEY UPDATE";

/// Keeps how the payment `$1`, `$2` was made when the provider told it.
macro_rules! keep_method {
    ($method:literal) => {
        concat!(
            "WITH kept AS ( \
               INSERT INTO store.payment_methods (provider, payment_ref, method) \
               SELECT $1::text, $2::text, ",
            $method,
            "::text WHERE ",
            $method,
            "::text IS NOT NULL ON CONFLICT DO NOTHING \
             ) "
        )
    };
}

const MARK_PAID_SQL: &str = concat!(
    keep_method!("$4"),
    "UPDATE store.orders SET state = 'paid', paid_at = now(), paid_provider = $1, payment_ref = $2, \
            updated_at = now() \
      WHERE id = $3"
);

const PAID_ROW_SQL: &str = "\
SELECT user_id, source, state, currency, total, paid_provider, payment_ref, \
       (SELECT c.company_id FROM store.order_companies c WHERE c.order_id = orders.id) \
  FROM store.orders WHERE id = $1 FOR UPDATE";

/// The recorded session at another provider, and with the paid session `$3` the order's other known ones at this one.
const EXPIRE_OTHER_SESSIONS_SQL: &str = "\
INSERT INTO store.payment_jobs (kind, order_id, provider, ref) \
SELECT 'expire_checkout', s.order_id, s.provider, s.session_id FROM store.payment_sessions s \
 WHERE s.order_id = $1 AND s.provider <> $2 AND s.session_id IS NOT NULL \
UNION ALL \
SELECT 'expire_checkout', k.order_id, k.provider, k.session_id FROM store.payment_session_methods k \
 WHERE k.order_id = $1 AND k.provider = $2 AND k.session_id <> $3::text \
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

const RECORD_MISMATCH_SQL: &str = concat!(
    keep_method!("$6"),
    "INSERT INTO store.payment_mismatches (provider, payment_ref, order_id, amount, currency) \
     VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING"
);

const RELEASE_REFLECTED_SQL: &str = "\
UPDATE store.order_lines l SET committed = false \
  FROM store.orders o \
 WHERE o.id = l.order_id AND o.source = $1 AND l.order_id = ANY ($2) AND l.product_id = ANY ($3) \
   AND l.committed";

/// Queues the expiry of the recorded sessions of the orders in `cancelled (id)`.
macro_rules! expire_cancelled_sessions {
    () => {
        "INSERT INTO store.payment_jobs (kind, order_id, provider, ref) \
         SELECT 'expire_checkout', s.order_id, s.provider, s.session_id \
           FROM store.payment_sessions s JOIN cancelled c ON c.id = s.order_id \
          WHERE s.session_id IS NOT NULL \
         ON CONFLICT DO NOTHING"
    };
}

const CANCEL_ORDER_SQL: &str = concat!(
    "WITH cancelled AS ( \
       UPDATE store.orders SET state = 'cancelled', cancelled_at = now(), updated_at = now() \
        WHERE id = $1 RETURNING id \
     ), freed AS ( \
       DELETE FROM store.reservations r USING cancelled c WHERE r.hold_id = c.id \
     ) ",
    expire_cancelled_sessions!()
);

const CANCEL_EXPIRED_SQL: &str = concat!(
    "\
WITH due AS ( \
  SELECT id FROM store.orders WHERE state = 'pending' AND expires_at <= now() \
   ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED \
), cancelled AS ( \
  UPDATE store.orders o SET state = 'cancelled', cancelled_at = now(), updated_at = now() \
    FROM due WHERE o.id = due.id RETURNING o.id \
), expiring AS ( ",
    expire_cancelled_sessions!(),
    ") SELECT count(*)::bigint FROM cancelled"
);

type PaidRow = (
    String,
    String,
    String,
    String,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
);

type CartRow = (String, String, String, String, String, i64, String, bool, Option<i32>);

fn check_request(request: &CheckoutRequest) -> Result<(), Error> {
    let CheckoutRequest {
        lines,
        key: idempotency_key,
        delivery_method,
        shown_total,
        code,
        company_id,
    } = request;
    if idempotency_key.is_empty() || idempotency_key.len() > MAX_IDEMPOTENCY_KEY_BYTES {
        return Err(Error::invalid(format!(
            "idempotency_key must be 1..={MAX_IDEMPOTENCY_KEY_BYTES} bytes"
        )));
    }
    check_lines(lines)?;
    delivery_method.as_deref().map_or(Ok(()), check_key)?;
    if (code.is_some() || company_id.is_some()) && shown_total.is_none() {
        return Err(Error::invalid(format!(
            "{CHECKOUT_SHOWN_TOTAL_MISSING}: a checkout with a promo code or for a company needs the total the customer was shown"
        )));
    }
    Ok(())
}

/// The products in turn with their quantities, neighbouring lines of one product taken together.
fn folded<'a>(lines: impl Iterator<Item = (&'a str, i64)>) -> Vec<(&'a str, i64)> {
    let mut folded: Vec<(&str, i64)> = Vec::new();
    for (product_id, quantity) in lines {
        match folded.last_mut() {
            Some(last) if last.0 == product_id => last.1 += quantity,
            _ => folded.push((product_id, quantity)),
        }
    }
    folded
}

/// Whether `order` is what the request asks for. A typed code that cannot be one is no order's code. A line
/// the order has in parts at different prices is still the asked line.
fn answers(order: &Order, request: &CheckoutRequest) -> bool {
    let method = order.delivery.as_ref().map(|d| d.key.as_str());
    let same_code = match (&request.code, &order.code) {
        (None, None) => true,
        (Some(typed), Some(kept)) => code_of(typed).is_some_and(|code| code == kept.code),
        _ => false,
    };
    let same_company = match (&request.company_id, &order.company) {
        (None, None) => true,
        (Some(asked), Some(kept)) => asked.eq_ignore_ascii_case(&kept.id),
        _ => false,
    };
    let made = order.lines.iter().map(|l| (l.product_id.as_str(), l.quantity));
    let asked = request.lines.iter().map(|l| (l.product_id.as_str(), l.quantity));
    same_code && same_company && method == request.delivery_method.as_deref() && folded(made) == folded(asked)
}

pub(crate) fn check_lines(lines: &[CartLine]) -> Result<(), Error> {
    if lines.is_empty() || lines.len() > MAX_CART_LINES {
        return Err(Error::invalid(format!("a cart holds 1..={MAX_CART_LINES} lines")));
    }
    if let Some(l) = lines.iter().find(|l| !(1..=MAX_LINE_QUANTITY).contains(&l.quantity)) {
        return Err(Error::invalid(format!(
            "quantity {} is outside 1..={MAX_LINE_QUANTITY}",
            l.quantity
        )));
    }
    Ok(())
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

/// `OutOfStock` goes through `short_orders` instead, which also tells of it.
pub(crate) async fn flag_on(conn: &mut PgConnection, order_id: &str, reason: AttentionReason) -> Result<(), Error> {
    sqlx::query(FLAG_ORDER_SQL)
        .bind(order_id)
        .bind(reason_name(reason))
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

impl Service {
    /// A private checkout that names no delivery method, no shown total and no code.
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
            code: None,
            company_id: None,
        };
        self.checkout(identity, request).await
    }

    pub(crate) async fn checkout(&self, identity: Identity, request: CheckoutRequest) -> Result<Order, Error> {
        let user = caller(&identity, "start checkout")?;
        check_request(&request)?;
        if let Some(order) = self.replay(&user, &request).await? {
            return Ok(order);
        }
        // Asked with no connection held, and never for a key that has its order.
        let company = match &request.company_id {
            Some(id) => Some(self.company_of_buyer(&identity, id).await?),
            None => None,
        };
        let mut tx = self.pool.begin().await.map_err(internal)?;
        match self.create_pending_on(&mut tx, &user, &request, company.as_ref()).await {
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

    pub(crate) async fn cancel_order(&self, identity: Identity, order_id: String) -> Result<Order, Error> {
        let user = caller(&identity, "cancel an order")?;
        if !is_uuid_text(&order_id) {
            return Err(Error::not_found("no such order"));
        }
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let order = self.cancel_order_on(&mut tx, &user, &order_id).await?;
        tx.commit().await.map_err(internal)?;
        Ok(order)
    }

    pub(crate) async fn cancel_order_on(
        &self,
        conn: &mut PgConnection,
        user: &str,
        order_id: &str,
    ) -> Result<Order, Error> {
        // The lock is a statement of its own: the next one then sees a session recorded while this one waited.
        let row: Option<(String, String)> =
            sqlx::query_as("SELECT user_id, state FROM store.orders WHERE id = $1 FOR UPDATE")
                .bind(order_id)
                .fetch_optional(&mut *conn)
                .await
                .map_err(internal)?;
        let state = match row {
            Some((owner, state)) if owner == user => state,
            _ => return Err(Error::not_found("no such order")),
        };
        match state.as_str() {
            "pending" => {
                sqlx::query(CANCEL_ORDER_SQL)
                    .bind(order_id)
                    .execute(&mut *conn)
                    .await
                    .map_err(internal)?;
            }
            "cancelled" => {}
            _ => return Err(Error::conflict("the order is not pending")),
        }
        load_order_on(conn, order_id)
            .await?
            .ok_or_else(|| internal(format!("order {order_id} vanished under its lock")))
    }

    pub(crate) async fn order_owner(&self, order_id: String) -> Result<Option<String>, Error> {
        sqlx::query_scalar("SELECT user_id FROM store.orders WHERE id = $1")
            .bind(&order_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)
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
        let Some((user_id, source, state, currency, total, paid_provider, payment_ref, company_id)) = row else {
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
                .bind(fact.method.map(Method::word))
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
            .bind(&fact.provider)
            .bind(&fact.payment_ref)
            .bind(&fact.order_id)
            .bind(fact.method.map(Method::word))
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
                mark_order_on(&self.bus, conn, &fact.order_id).await?;
            }
        } else {
            let products: Vec<String> = sqlx::query_scalar(
                "UPDATE store.order_lines SET committed = true WHERE order_id = $1 RETURNING product_id",
            )
            .bind(&fact.order_id)
            .fetch_all(&mut *conn)
            .await
            .map_err(internal)?;
            mark_below_committed_on(&self.bus, conn, &products, Some(&fact.order_id)).await?;
        }
        let paid = storeevents::OrderPaid {
            order_id: fact.order_id.clone(),
            user_id,
            currency,
            total,
            lines: event_lines_on(conn, &fact.order_id, &source).await?,
            delivery: order_delivery::paid_part_on(conn, &fact.order_id).await?,
            company_id,
        };
        self.bus
            .emit_tx(AnyTx::new(&mut *conn), &storeevents::ORDER_PAID, &paid)
            .await
            .map_err(internal)?;
        sqlx::query(EXPIRE_OTHER_SESSIONS_SQL)
            .bind(&fact.order_id)
            .bind(&fact.provider)
            .bind(&fact.session_id)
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
            mark_below_committed_on(&self.bus, &mut tx, &applied, None).await?;
        }
        tx.commit().await.map_err(internal)
    }

    async fn replay(&self, user: &str, request: &CheckoutRequest) -> Result<Option<Order>, Error> {
        let placed: Option<String> = sqlx::query_scalar(REPLAY_SQL)
            .bind(user)
            .bind(&request.key)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let Some(id) = placed else {
            return Ok(None);
        };
        let order = self
            .load_order(&id)
            .await?
            .ok_or_else(|| internal(format!("order {id} vanished")))?;
        if answers(&order, request) {
            Ok(Some(order))
        } else {
            Err(Error::conflict(format!(
                "{CHECKOUT_KEY_USED}: the idempotency key was used for another cart, delivery method, promo code or company"
            )))
        }
    }

    /// `None` when the caller's key already has an order. `company` is the one `request` names, as `companies`
    /// answered it.
    pub(crate) async fn create_pending_on(
        &self,
        conn: &mut PgConnection,
        user: &str,
        request: &CheckoutRequest,
        company: Option<&Company>,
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
        let (used, Json(in_force)): (bool, Json<InForceJson>) = sqlx::query_as(KEY_AND_SETS_SQL)
            .bind(&ids)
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
        if rows.iter().map(|r| r.6.as_str()).collect::<BTreeSet<_>>().len() > 1 {
            return Err(Error::invalid("a cart's offers must share one currency"));
        }
        if let Some(r) = rows.iter().find(|r| !r.7) {
            return Err(Error::conflict(format!("product {} is off sale", r.0)));
        }
        let source = &rows[0].1;
        let currency = &rows[0].6;
        let line_rows: Vec<&CartRow> = lines.iter().map(|l| by_id[l.product_id.as_str()]).collect();
        let listed: Vec<ListLine<'_>> = line_rows
            .iter()
            .zip(lines)
            .map(|(row, line)| ListLine {
                product_id: &row.0,
                quantity: line.quantity,
                list_price: row.5,
            })
            .collect();
        let method = request.delivery_method.as_deref();
        let delivery = order_delivery::choose_on(conn, method, currency).await?;
        let sets;
        let (priced, delivery_price, code): (PricedCart<'_>, i64, _) = match company {
            Some(company) => {
                let rates: Vec<Option<i32>> = line_rows.iter().map(|r| r.8).collect();
                let has_code = request.code.is_some();
                let (priced, delivery_price) = self
                    .price_for_company_on(
                        conn,
                        &company.id,
                        currency,
                        &listed,
                        &rates,
                        delivery.as_ref(),
                        has_code,
                    )
                    .await?;
                (priced, delivery_price, None)
            }
            None => {
                let sum = list_total(&listed);
                let delivery_price = delivery.as_ref().map_or(0, |d| d.price_for(sum));
                sets = InForce::try_from(in_force)?;
                let code = match &request.code {
                    None => None,
                    Some(typed) => {
                        let code = order_promo::lock_on(conn, typed, &ids, user).await?;
                        Some(code.map_err(Refusal::into_error)?)
                    }
                };
                let priced = self.price_cart(&listed, currency, &sets, code.as_ref(), Some(delivery_price));
                (priced, delivery_price, code)
            }
        };
        if let Some(refusal) = priced.refusal {
            return Err(refusal.into_error());
        }
        let total = priced.products_total + delivery_price;
        if request.shown_total.is_some_and(|shown| shown != total) {
            return Err(Error::conflict(format!(
                "{CHECKOUT_TOTAL_CHANGED}: the total is not the one the customer was shown"
            )));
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
        order_number::assign_on(conn, &id, order_number::random_number).await?;
        self.reserve_on(conn, &id, lines, CHECKOUT_TTL).await?;
        let of_lines = line_rows.iter().zip(&priced.lines);
        let (made_rows, made): (Vec<&CartRow>, Vec<&PaidPieces>) = of_lines
            .flat_map(|(row, pieces)| pieces.iter().map(move |p| (*row, p)))
            .unzip();
        sqlx::query(INSERT_LINES_SQL)
            .bind(&id)
            .bind((0..made.len() as i32).collect::<Vec<_>>())
            .bind(made_rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>())
            .bind(made_rows.iter().map(|r| r.2.as_str()).collect::<Vec<_>>())
            .bind(made_rows.iter().map(|r| r.3.as_str()).collect::<Vec<_>>())
            .bind(made_rows.iter().map(|r| r.4.as_str()).collect::<Vec<_>>())
            .bind(made.iter().map(|p| p.pieces.quantity).collect::<Vec<_>>())
            .bind(made.iter().map(|p| p.unit_price).collect::<Vec<_>>())
            .bind(made_rows.iter().map(|r| r.8).collect::<Vec<_>>())
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        if let Some(delivery) = &delivery {
            order_delivery::store_on(conn, &id, delivery, delivery_price).await?;
        }
        if let Some(company) = company {
            order_company::store_on(conn, &id, company).await?;
        }
        if let Some(code) = &code {
            let before: Vec<i64> = made.iter().map(|p| p.pieces.set_price).collect();
            order_promo::store_on(conn, &id, code, priced.taken_off, &before).await?;
        }
        if !priced.sets.is_empty() {
            order_sets::store_on(conn, &id, &priced.sets, &made).await?;
        }
        Ok(Some(id))
    }
}
