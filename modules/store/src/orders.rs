use std::collections::HashMap;
use std::time::Duration;

use bus::AnyTx;
use companiesapi::Company;
use opsapi::{Error, Identity};
use sqlx::types::Json;
use sqlx::PgConnection;
use storeapi::{
    AttentionReason, CartLine, Order, StockLevel, CHECKOUT_KEY_USED, CHECKOUT_SHOWN_TOTAL_MISSING, EXTRAS_NOT_TAKEN,
    MAX_CART_LINES, MAX_FEED_BATCH, MAX_IDEMPOTENCY_KEY_BYTES, MAX_LINE_EXTRAS, MAX_LINE_QUANTITY, SOURCE_OWN,
};
use storeevents::RefundReason;

use crate::cart_products::{self, check_shown, product_ids, CartProduct, OrderableCart};
use crate::cart_rule::{PaidPieces, PricedCart};
use crate::catalog::{is_uuid_text, LOCK_EXISTING_SQL};
use crate::company_approval_fit::{self, misfit, Named, Priced};
use crate::company_obstacle::Obstacle;
use crate::delivery::check_key;
use crate::extra_offers::extras_for::{asked_keys, extra_offers_json, ExtraOffer};
use crate::order_cards::BY_CARD;
use crate::order_company;
use crate::order_delivery::{self, OrderDelivery};
use crate::order_extras::{self, KeptExtra};
use crate::order_number;
use crate::order_promo;
use crate::order_read::{event_lines_on, load_order_on};
use crate::order_sets;
use crate::payment_methods::Method;
use crate::payments::VerifiedReversal;
use crate::product_sets::{in_force, InForce, InForceJson};
use crate::promo_codes::code_of;
use crate::promo_rule::{list_total, Refusal};
use crate::recurring::begin_order_on;
use crate::recurring_charges::being_charged;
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

/// What a checkout asks for. The caller, `key`, `lines`, `delivery_method`, `code`, `company_id`
/// and `approval_id` identify the request; `shown_total` only guards the creation of the order.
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
    /// The approval of the company it is made with.
    pub(crate) approval_id: Option<String>,
}

/// A priced order to be written.
pub(crate) struct NewOrder<'a> {
    pub(crate) user: &'a str,
    pub(crate) key: &'a str,
    pub(crate) lines: &'a [CartLine],
    pub(crate) cart: &'a OrderableCart<'a>,
    /// The pieces of each line.
    pub(crate) priced: &'a [Vec<PaidPieces>],
    /// With what the order pays for it.
    pub(crate) delivery: Option<(&'a OrderDelivery, i64)>,
    pub(crate) total: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaidOutcome {
    Paid,
    PaidAfterCancel,
    Mismatch,
    Unchanged,
}

/// The order of the key with its extras, as [`KeptExtra`]s.
const REPLAY_SQL: &str = "\
SELECT o.id, (SELECT COALESCE(json_agg(json_build_object('idx', x.idx, 'key', x.extra_key, 'text', x.text)), '[]') \
                FROM store.order_line_extras x WHERE x.order_id = o.id) \
  FROM store.orders o WHERE o.user_id = $1 AND o.idempotency_key = $2";

/// Whether the key has an order, the sets in force with what a code does beside them, and by product the offers of the
/// extras `$4` as they stand for it.
const KEY_AND_SETS_SQL: &str = concat!(
    "SELECT EXISTS (SELECT 1 FROM store.orders WHERE user_id = $2 AND idempotency_key = $3), ",
    in_force!(),
    ", (SELECT COALESCE(json_object_agg(p.id, ",
    extra_offers_json!("e.key = ANY ($4)"),
    "), '{}') FROM store.products p LEFT JOIN store.product_details d ON d.product_id = p.id \
        WHERE p.id = ANY ($1) AND cardinality($4::text[]) > 0)"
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

/// The card that pays a part of the order is to be spent from here on.
const MARK_PAID_SQL: &str = concat!(
    keep_method!("$4"),
    ", spending AS ( \
       UPDATE store.order_cards SET state = 'spending', next_attempt_at = now(), updated_at = now() \
        WHERE order_id = $3 AND state IN ('held', 'removing') \
     ) \
     UPDATE store.orders SET state = 'paid', paid_at = now(), paid_provider = $1, payment_ref = $2, \
            updated_at = now() \
      WHERE id = $3"
);

/// With what a payment at `$2` is to be worth. The order is locked by the statement before this one.
const PAID_ROW_SQL: &str = "\
SELECT user_id, source, state, currency, total, store.payment_amount(id, $2), paid_provider, payment_ref, \
       (SELECT c.company_id FROM store.order_companies c WHERE c.order_id = orders.id), \
       EXISTS (SELECT 1 FROM store.recurring_orders r WHERE r.order_id = orders.id), \
       EXISTS (SELECT 1 FROM store.order_cards c WHERE c.order_id = orders.id), \
       EXISTS (SELECT 1 FROM store.purged_users u WHERE u.user_id = orders.user_id) \
  FROM store.orders WHERE id = $1";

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

pub(crate) const CANCEL_ORDER_SQL: &str = concat!(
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
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    bool,
    bool,
    bool,
);

pub(crate) fn check_idempotency_key(key: &str) -> Result<(), Error> {
    if key.is_empty() || key.len() > MAX_IDEMPOTENCY_KEY_BYTES {
        return Err(Error::invalid(format!(
            "idempotency_key must be 1..={MAX_IDEMPOTENCY_KEY_BYTES} bytes"
        )));
    }
    Ok(())
}

fn check_request(request: &CheckoutRequest) -> Result<(), Error> {
    let CheckoutRequest {
        lines,
        key: idempotency_key,
        delivery_method,
        shown_total,
        code,
        company_id,
        approval_id,
    } = request;
    check_idempotency_key(idempotency_key)?;
    if company_id.is_some() {
        check_lines(lines)?;
    } else {
        check_lines_with_extras(lines)?;
    }
    delivery_method.as_deref().map_or(Ok(()), check_key)?;
    if approval_id.is_some() && company_id.is_none() {
        return Err(Error::invalid("approval_id needs the company_id it was approved for"));
    }
    let extras = lines.iter().any(|l| !l.extras.is_empty());
    if (code.is_some() || company_id.is_some() || extras) && shown_total.is_none() {
        return Err(Error::invalid(format!(
            "{CHECKOUT_SHOWN_TOTAL_MISSING}: a checkout with a promo code, with extras or for a company needs the total the customer was shown"
        )));
    }
    Ok(())
}

/// What the lines are of in turn with their quantities, neighbouring lines of the same taken together.
pub(crate) fn folded<K: PartialEq>(lines: impl Iterator<Item = (K, i64)>) -> Vec<(K, i64)> {
    let mut folded: Vec<(K, i64)> = Vec::new();
    for (of, quantity) in lines {
        match folded.last_mut() {
            Some(last) if last.0 == of => last.1 += quantity,
            _ => folded.push((of, quantity)),
        }
    }
    folded
}

/// Whether `order` with its `extras` is what the request asks for. A typed code that cannot be one is no order's code. A line
/// the order has in parts at different prices is still the asked line. An order of a subscription answers no checkout.
fn answers(order: &Order, extras: &[KeptExtra], request: &CheckoutRequest) -> bool {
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
    let same_approval = request.approval_id == order.approval_id;
    same_code
        && same_company
        && same_approval
        && order.recurring.is_none()
        && method == request.delivery_method.as_deref()
        && order_extras::same_lines(order, extras, &request.lines)
}

/// What a call with cart lines refuses that takes no extras.
pub(crate) fn check_lines(lines: &[CartLine]) -> Result<(), Error> {
    check_lines_with_extras(lines)?;
    if lines.iter().any(|l| !l.extras.is_empty()) {
        return Err(Error::invalid(format!(
            "{EXTRAS_NOT_TAKEN}: no line can have an extra here"
        )));
    }
    Ok(())
}

/// The limits of a cart whose extras the caller judges.
pub(crate) fn check_lines_with_extras(lines: &[CartLine]) -> Result<(), Error> {
    if lines.is_empty() || lines.len() > MAX_CART_LINES {
        return Err(Error::invalid(format!("a cart holds 1..={MAX_CART_LINES} lines")));
    }
    if let Some(l) = lines.iter().find(|l| !(1..=MAX_LINE_QUANTITY).contains(&l.quantity)) {
        return Err(Error::invalid(format!(
            "quantity {} is outside 1..={MAX_LINE_QUANTITY}",
            l.quantity
        )));
    }
    if lines.iter().any(|l| l.extras.len() > MAX_LINE_EXTRAS) {
        return Err(Error::invalid(format!("a line has at most {MAX_LINE_EXTRAS} extras")));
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

/// Keeps a payment that does not pay its order; with `give_back` its refund is queued with it, unless it went back already.
pub(crate) async fn keep_mismatch_on(
    conn: &mut PgConnection,
    fact: &VerifiedPayment,
    give_back: bool,
) -> Result<(), Error> {
    if give_back {
        let returned: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM store.mismatch_returns WHERE provider = $1 AND payment_ref = $2)",
        )
        .bind(&fact.provider)
        .bind(&fact.payment_ref)
        .fetch_one(&mut *conn)
        .await
        .map_err(internal)?;
        if returned {
            return Ok(());
        }
    }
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
    if give_back {
        let queued: String = sqlx::query_scalar("SELECT store.queue_refund($1, $2, false)")
            .bind(&fact.provider)
            .bind(&fact.payment_ref)
            .fetch_one(conn)
            .await
            .map_err(internal)?;
        if !matches!(queued.as_str(), "queued" | "standing") {
            return Err(internal(format!(
                "a mismatched payment was not queued for its refund: {queued}"
            )));
        }
    }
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
            approval_id: None,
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
        let row: Option<(String, String, bool)> =
            sqlx::query_as("SELECT user_id, state, expires_at = 'infinity' FROM store.orders WHERE id = $1 FOR UPDATE")
                .bind(order_id)
                .fetch_optional(&mut *conn)
                .await
                .map_err(internal)?;
        let (state, charging) = match row {
            Some((owner, state, charging)) if owner == user => (state, charging),
            _ => return Err(Error::not_found("no such order")),
        };
        match state.as_str() {
            "pending" if charging => return Err(being_charged()),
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
        sqlx::query("SELECT store.lock_order_with_products($1)")
            .bind(&fact.order_id)
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        let row: Option<PaidRow> = sqlx::query_as(PAID_ROW_SQL)
            .bind(&fact.order_id)
            .bind(&fact.provider)
            .fetch_optional(&mut *conn)
            .await
            .map_err(internal)?;
        let Some((
            user_id,
            source,
            state,
            currency,
            total,
            worth,
            paid_provider,
            payment_ref,
            company_id,
            recurring,
            carded,
            account_gone,
        )) = row
        else {
            return Err(Error::not_found("no such order"));
        };
        let another_payment = payment_ref.is_some()
            && (paid_provider.as_deref() != Some(fact.provider.as_str())
                || payment_ref.as_deref() != Some(fact.payment_ref.as_str()));
        // The next try of a subscription is another order, so one that was given up is never sent, and nothing can be sent
        // once the account is gone.
        let unsendable = recurring && (state == "cancelled" || (state == "pending" && account_gone));
        if fact.currency != currency || fact.amount != worth || another_payment || unsendable {
            // The card of a cancelled order may be released by now, so no later payment makes up its whole amount.
            // Beside an order paid wholly by card another payment is one too many, and its customer has no choice about it.
            let paid_by_card = another_payment && paid_provider.as_deref() == Some(BY_CARD);
            let give_back =
                unsendable || paid_by_card || (recurring && state != "pending") || (carded && state == "cancelled");
            keep_mismatch_on(conn, fact, give_back).await?;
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
        let placed: Option<(String, Json<Vec<KeptExtra>>)> = sqlx::query_as(REPLAY_SQL)
            .bind(user)
            .bind(&request.key)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let Some((id, Json(extras))) = placed else {
            return Ok(None);
        };
        let order = self
            .load_order(&id)
            .await?
            .ok_or_else(|| internal(format!("order {id} vanished")))?;
        if answers(&order, &extras, request) {
            Ok(Some(order))
        } else {
            Err(Error::conflict(format!(
                "{CHECKOUT_KEY_USED}: the idempotency key was used for another cart, extra, text, delivery method, promo code, company or approval"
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
        // Before the products, as a recurring order takes the two locks.
        if order_extras::any_text(lines) {
            let (made, gone) = begin_order_on(conn, user, &request.key).await?;
            if made.is_some() {
                return Ok(None);
            }
            if gone {
                return Err(Error::forbidden("the account is deleted"));
            }
        }
        let ids = product_ids(lines);
        let products = cart_products::lock_on(conn, &ids).await?;
        // The same request may have committed while this one waited for the products: its order answers, not
        // a refusal from what changed since.
        type Read = (bool, Json<InForceJson>, Json<HashMap<String, Vec<ExtraOffer>>>);
        let (used, Json(in_force), Json(offers)): Read = sqlx::query_as(KEY_AND_SETS_SQL)
            .bind(&ids)
            .bind(user)
            .bind(&request.key)
            .bind(asked_keys(lines))
            .fetch_one(&mut *conn)
            .await
            .map_err(internal)?;
        if used {
            return Ok(None);
        }
        let cart = OrderableCart::of(lines, &products)?;
        let (currency, listed) = (cart.currency, &cart.listed);
        let extras = order_extras::sold(lines, &cart, &offers)?;
        let extras_total = order_extras::total(lines, &extras);
        let method = request.delivery_method.as_deref();
        let delivery = order_delivery::choose_on(conn, method, currency).await?;
        let sets;
        let (priced, delivery_price, code): (PricedCart<'_>, i64, _) = match company {
            Some(company) => {
                let has_code = request.code.is_some();
                let priced = self
                    .price_for_company_on(conn, company, &cart, delivery.as_ref(), has_code)
                    .await?;
                match (&request.approval_id, priced.over_limit) {
                    // An approval that does not fit is refused also under the limit: the buyer asked for the approved
                    // order, and another one could be made beside it unnoticed.
                    (Some(id), _) => {
                        let named = Named {
                            id,
                            company_id: &company.id,
                            buyer: user,
                        };
                        let terms = company_approval_fit::lock_on(conn, named).await?;
                        let asked = Priced {
                            lines,
                            left_out: &[],
                            currency,
                            method,
                            total: priced.cart.products_total + priced.delivery,
                            vat: priced.vat.as_ref(),
                        };
                        if let Some(misfit) = misfit(terms.as_ref(), &asked) {
                            return Err(misfit.into_error());
                        }
                    }
                    (None, Some(limit)) => return Err(Obstacle::OverLimit(limit).into_error()),
                    (None, None) => {}
                }
                (priced.cart, priced.delivery, None)
            }
            None => {
                let sum = list_total(listed);
                let delivery_price = delivery.as_ref().map_or(0, |d| d.price_for(sum));
                sets = InForce::try_from(in_force)?;
                let code = match &request.code {
                    None => None,
                    Some(typed) => {
                        let code = order_promo::lock_on(conn, typed, &ids, user).await?;
                        Some(code.map_err(Refusal::into_error)?)
                    }
                };
                let beside = Some(delivery_price + extras_total);
                let priced = self.price_cart(listed, currency, &sets, code.as_ref(), beside);
                (priced, delivery_price, code)
            }
        };
        if let Some(refusal) = priced.refusal {
            return Err(refusal.into_error());
        }
        let total = priced.products_total + extras_total + delivery_price;
        check_shown(request.shown_total, total)?;
        let new = NewOrder {
            user,
            key: &request.key,
            lines,
            cart: &cart,
            priced: &priced.lines,
            delivery: delivery.as_ref().map(|d| (d, delivery_price)),
            total,
        };
        let Some((id, made)) = self.insert_order_on(conn, &new).await? else {
            return Ok(None);
        };
        order_extras::store_on(conn, &id, &priced.lines, &extras).await?;
        if let Some(company) = company {
            order_company::store_on(conn, &id, company).await?;
        }
        if let Some(approval_id) = &request.approval_id {
            company_approval_fit::tie_on(conn, &id, approval_id).await?;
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

    /// Writes a pending order with its number, stock hold, lines and delivery, and answers its id with the pieces of its
    /// lines in their order. `None` when the person's key already has an order. The products are locked.
    pub(crate) async fn insert_order_on<'a>(
        &self,
        conn: &mut PgConnection,
        new: &NewOrder<'a>,
    ) -> Result<Option<(String, Vec<&'a PaidPieces>)>, Error> {
        let id: Option<String> = sqlx::query_scalar(INSERT_ORDER_SQL)
            .bind(new.user)
            .bind(new.key)
            .bind(new.cart.source)
            .bind(new.cart.currency)
            .bind(new.total)
            .bind(CHECKOUT_TTL.as_secs_f64())
            .fetch_optional(&mut *conn)
            .await
            .map_err(internal)?;
        let Some(id) = id else {
            return Ok(None);
        };
        order_number::assign_on(conn, &id, order_number::random_number).await?;
        self.reserve_on(conn, &id, new.lines, CHECKOUT_TTL).await?;
        let of_lines = new.cart.rows.iter().zip(new.priced);
        let (made_rows, made): (Vec<&CartProduct>, Vec<&PaidPieces>) = of_lines
            .flat_map(|(row, pieces)| pieces.iter().map(move |p| (*row, p)))
            .unzip();
        sqlx::query(INSERT_LINES_SQL)
            .bind(&id)
            .bind((0..made.len() as i32).collect::<Vec<_>>())
            .bind(made_rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>())
            .bind(made_rows.iter().map(|r| r.kind.as_str()).collect::<Vec<_>>())
            .bind(made_rows.iter().map(|r| r.external_ref.as_str()).collect::<Vec<_>>())
            .bind(made_rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>())
            .bind(made.iter().map(|p| p.pieces.quantity).collect::<Vec<_>>())
            .bind(made.iter().map(|p| p.unit_price).collect::<Vec<_>>())
            .bind(made_rows.iter().map(|r| r.vat_rate_bp).collect::<Vec<_>>())
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        if let Some((delivery, price)) = new.delivery {
            order_delivery::store_on(conn, &id, delivery, price).await?;
        }
        Ok(Some((id, made)))
    }
}
