//! Orders a subscription makes for a person: priced by a discount alone, opened under a key and given up. After that it is
//! an order as any other; `store.recurring_orders` says where it came from.

use std::time::Duration;

use opsapi::{Error, Status};
use sqlx::PgConnection;
use storeapi::{
    CartLine, Order, RecurringCart, RecurringGiveUp, RecurringOrderAnswer, RecurringPrice, RecurringPriceAnswer,
    RecurringRefusal, MAX_RECURRING_DISCOUNT,
};

use crate::cart_products::{lock_on, read_on, CartProduct, OrderableCart};
use crate::cart_rule::PaidPieces;
use crate::delivery::check_key;
use crate::order_delivery::{choose_on, OrderDelivery};
use crate::orders::{check_idempotency_key, check_lines, NewOrder, CANCEL_ORDER_SQL};
use crate::promo_rule::unit_price;
use crate::recurring_charges::ask_give_up_on;
use crate::service::{internal, Service};
use crate::set_rule::Pieces;
use crate::vat;

/// Byte cap on the id of the person an order is opened for, that of `store.orders.user_id`.
pub const MAX_PERSON_BYTES: usize = 128;

/// How long the customer has once an order whose charge failed waits to be paid by hand.
const BY_HAND: Duration = Duration::from_secs(3 * 24 * 60 * 60);

/// `list_price` is the public price of a piece when the order was made. `by_hand_at` is when the order was left for the
/// customer to pay by hand.
pub(crate) const RECURRING_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.recurring_orders (
	order_id   text        CONSTRAINT recurring_orders_pkey PRIMARY KEY REFERENCES store.orders (id) ON DELETE CASCADE,
	percent    integer     NOT NULL CHECK (percent BETWEEN 0 AND 100),
	list_price bigint      NOT NULL CHECK (list_price >= 0),
	by_hand_at timestamptz
);
"#;

pub(crate) const RECURRING_FUNCTIONS_DDL: &str = r#"
-- The order of the person's key, and whether the account is gone. The lock is that of the purge, so no order is opened
-- beside it, and calls with one key take turns.
CREATE OR REPLACE FUNCTION store.begin_recurring_order(p_user text, p_key text)
RETURNS TABLE (made text, gone boolean)
LANGUAGE plpgsql VOLATILE AS $fn$
BEGIN
	PERFORM store.lock_approvals_of(p_user);
	RETURN QUERY SELECT
		(SELECT o.id FROM store.orders o WHERE o.user_id = p_user AND o.idempotency_key = p_key),
		EXISTS (SELECT 1 FROM store.purged_users u WHERE u.user_id = p_user);
END
$fn$;

-- Moves the end of an open recurring order, with its stock, once to p_seconds from now. Answers whether the order is
-- open for that. The products are locked first: an ended hold may already be another order's.
CREATE OR REPLACE FUNCTION store.leave_recurring_order_to_hand(p_order text, p_seconds double precision) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_end timestamptz;
BEGIN
	PERFORM 1 FROM store.products p
	 WHERE p.id IN (SELECT l.product_id FROM store.order_lines l WHERE l.order_id = p_order)
	 ORDER BY p.id FOR NO KEY UPDATE;
	PERFORM 1 FROM store.orders o WHERE o.id = p_order FOR UPDATE;
	IF NOT EXISTS (SELECT 1 FROM store.orders o JOIN store.recurring_orders r ON r.order_id = o.id
	                WHERE o.id = p_order AND o.state = 'pending' AND o.expires_at > clock_timestamp()) THEN
		RETURN false;
	END IF;
	UPDATE store.recurring_orders SET by_hand_at = clock_timestamp() WHERE order_id = p_order AND by_hand_at IS NULL;
	IF FOUND THEN
		UPDATE store.orders SET expires_at = clock_timestamp() + make_interval(secs => p_seconds), updated_at = now()
		 WHERE id = p_order RETURNING expires_at INTO v_end;
		UPDATE store.reservations SET expires_at = v_end WHERE hold_id = p_order;
	END IF;
	RETURN true;
END
$fn$;
"#;

/// The state of the recurring order, and whether a charge of it stands.
const LOCK_SQL: &str = "\
SELECT o.state, o.expires_at = 'infinity' FROM store.orders o JOIN store.recurring_orders r ON r.order_id = o.id WHERE o.id = $1 FOR UPDATE OF o";

/// Whether the recorded session of the cancelled order `$1`, or its charge, may still bring a payment. A session that is
/// not recorded was shown to nobody.
const STILL_CLOSING_SQL: &str = "\
SELECT EXISTS (SELECT 1 FROM store.payment_sessions s \
                WHERE s.order_id = $1 AND s.session_id IS NOT NULL \
                  AND NOT EXISTS (SELECT 1 FROM store.payment_jobs j \
                                   WHERE j.kind = 'expire_checkout' AND j.provider = s.provider \
                                     AND j.ref = s.session_id AND j.state = 'done')) \
    OR EXISTS (SELECT 1 FROM store.recurring_charges c \
                WHERE c.order_id = $1 AND c.state IN ('asked', 'standing', 'cancelling'))";

/// The cart at the prices that count now.
struct Costed {
    delivery: OrderDelivery,
    delivery_price: i64,
    pieces: PaidPieces,
    total: i64,
}

/// Takes the lock of the purge of deleted accounts for `user`, and answers the order of the key and whether the account
/// is gone.
pub(crate) async fn begin_order_on(
    conn: &mut PgConnection,
    user: &str,
    key: &str,
) -> Result<(Option<String>, bool), Error> {
    sqlx::query_as("SELECT made, gone FROM store.begin_recurring_order($1, $2)")
        .bind(user)
        .bind(key)
        .fetch_one(conn)
        .await
        .map_err(internal)
}

fn check_cart(cart: &RecurringCart) -> Result<[CartLine; 1], Error> {
    let lines = [CartLine {
        product_id: cart.product_id.clone(),
        quantity: cart.quantity,
        extras: Vec::new(),
    }];
    check_lines(&lines)?;
    check_key(&cart.delivery_method)?;
    if !(0..=MAX_RECURRING_DISCOUNT).contains(&cart.discount_percent) {
        return Err(Error::invalid(format!(
            "discount_percent must be 0..={MAX_RECURRING_DISCOUNT}"
        )));
    }
    Ok(lines)
}

/// Whether `order` is the recurring order of the cart.
fn is_of(order: &Order, cart: &RecurringCart) -> bool {
    let same_line = matches!(&order.lines[..], [l] if l.product_id == cart.product_id && l.quantity == cart.quantity);
    same_line
        && order
            .recurring
            .as_ref()
            .is_some_and(|r| r.percent == cart.discount_percent)
        && order.delivery.as_ref().is_some_and(|d| d.key == cart.delivery_method)
}

impl Service {
    /// `products` is what was read, or locked, for the one product of the cart.
    async fn cost_recurring_on(
        &self,
        conn: &mut PgConnection,
        cart: &RecurringCart,
        lines: &[CartLine],
        products: &[CartProduct],
    ) -> Result<Result<Costed, RecurringRefusal>, Error> {
        if !products.first().is_some_and(|p| p.on_sale) {
            return Ok(Err(RecurringRefusal::NotOnSale));
        }
        let listed = OrderableCart::of(lines, products)?;
        let delivery = match choose_on(conn, Some(&cart.delivery_method), listed.currency).await {
            // A kind of its own needs more than an address, as a parcel locker does.
            Ok(Some(delivery)) if delivery.method.kind.is_none() => delivery,
            Err(e) if !matches!(e.status, Status::NotFound | Status::Conflict | Status::Invalid) => return Err(e),
            _ => return Ok(Err(RecurringRefusal::NoDelivery)),
        };
        let list_price = listed.listed[0].list_price;
        let unit_price = unit_price(list_price, cart.discount_percent as i32);
        let products_total = unit_price * cart.quantity;
        let delivery_price = delivery.price_for(products_total);
        let total = products_total + delivery_price;
        if total < self.smallest_payable {
            let least = self.smallest_payable;
            return Ok(Err(RecurringRefusal::TotalTooSmall { least }));
        }
        Ok(Ok(Costed {
            delivery,
            delivery_price,
            pieces: PaidPieces {
                pieces: Pieces {
                    quantity: cart.quantity,
                    set: None,
                    list_price,
                    set_price: list_price,
                },
                unit_price,
            },
            total,
        }))
    }

    pub(crate) async fn recurring_price(&self, cart: RecurringCart) -> Result<RecurringPriceAnswer, Error> {
        let lines = check_cart(&cart)?;
        let mut conn = self.pool.acquire().await.map_err(internal)?;
        let products = read_on(&mut conn, std::slice::from_ref(&cart.product_id)).await?;
        let costed = match self.cost_recurring_on(&mut conn, &cart, &lines, &products).await? {
            Ok(costed) => costed,
            Err(refusal) => return Ok(RecurringPriceAnswer::Refused(refusal)),
        };
        let products_total = costed.total - costed.delivery_price;
        let taxed = products.iter().map(|p| (p.vat_rate_bp, products_total));
        let vat = vat::breakdown(taxed, Some((costed.delivery.vat_rate_bp, costed.delivery_price)));
        Ok(RecurringPriceAnswer::Price(RecurringPrice {
            currency: costed.delivery.method.currency,
            list_price: costed.pieces.pieces.list_price,
            unit_price: costed.pieces.unit_price,
            products_total,
            delivery: costed.delivery_price,
            total: costed.total,
            vat,
        }))
    }

    pub(crate) async fn open_recurring_order(
        &self,
        user_id: &str,
        key: &str,
        cart: RecurringCart,
        most_total: i64,
    ) -> Result<RecurringOrderAnswer, Error> {
        if user_id.is_empty() || user_id.len() > MAX_PERSON_BYTES {
            return Err(Error::invalid(format!("user_id must be 1..={MAX_PERSON_BYTES} bytes")));
        }
        check_idempotency_key(key)?;
        let lines = check_cart(&cart)?;
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let opened = self
            .open_recurring_on(&mut tx, user_id, key, &cart, &lines, most_total)
            .await?;
        let id = match opened {
            Ok(id) => id,
            Err(refusal) => {
                tx.rollback().await.map_err(internal)?;
                return Ok(RecurringOrderAnswer::Refused(refusal));
            }
        };
        tx.commit().await.map_err(internal)?;
        let order = self.load_order(&id).await?;
        let order = order.ok_or_else(|| internal(format!("order {id} vanished after commit")))?;
        Ok(if is_of(&order, &cart) {
            RecurringOrderAnswer::Order(Box::new(order))
        } else {
            RecurringOrderAnswer::Refused(RecurringRefusal::KeyUsed)
        })
    }

    /// The id of the order of the key, made now or before. After a refusal the caller rolls back.
    async fn open_recurring_on(
        &self,
        conn: &mut PgConnection,
        user: &str,
        key: &str,
        cart: &RecurringCart,
        lines: &[CartLine],
        most_total: i64,
    ) -> Result<Result<String, RecurringRefusal>, Error> {
        let (made, gone) = begin_order_on(conn, user, key).await?;
        if let Some(id) = made {
            return Ok(Ok(id));
        }
        if gone {
            return Ok(Err(RecurringRefusal::AccountDeleted));
        }
        let products = lock_on(conn, std::slice::from_ref(&cart.product_id)).await?;
        let costed = match self.cost_recurring_on(conn, cart, lines, &products).await? {
            Ok(costed) => costed,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let total = costed.total;
        if total > most_total {
            return Ok(Err(RecurringRefusal::TotalHigher { total }));
        }
        let new = NewOrder {
            user,
            key,
            lines,
            cart: &OrderableCart::of(lines, &products)?,
            priced: &[vec![costed.pieces]],
            delivery: Some((&costed.delivery, costed.delivery_price)),
            total,
        };
        let id = match self.insert_order_on(conn, &new).await {
            Ok(Some((id, _))) => id,
            // A checkout of the person took the key meanwhile.
            Ok(None) => return Ok(Err(RecurringRefusal::KeyUsed)),
            // The product is locked and on sale, so only its stock is left to refuse the hold.
            Err(e) if e.status == Status::Conflict => return Ok(Err(RecurringRefusal::OutOfStock)),
            Err(e) => return Err(e),
        };
        sqlx::query("INSERT INTO store.recurring_orders (order_id, percent, list_price) VALUES ($1, $2, $3)")
            .bind(&id)
            .bind(cart.discount_percent as i32)
            .bind(costed.pieces.pieces.list_price)
            .execute(conn)
            .await
            .map_err(internal)?;
        Ok(Ok(id))
    }

    pub(crate) async fn give_up_recurring_order(&self, order_id: &str) -> Result<RecurringGiveUp, Error> {
        if let Some(answer) = self.give_up_uncharged(order_id).await? {
            return Ok(answer);
        }
        self.follow_charge(order_id).await?;
        let answer = self.give_up_uncharged(order_id).await?;
        Ok(answer.unwrap_or(RecurringGiveUp::Closing))
    }

    /// `None` while a charge of the order stands: it is asked to be cancelled, and its end gives the order up.
    async fn give_up_uncharged(&self, order_id: &str) -> Result<Option<RecurringGiveUp>, Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        // The lock is a statement of its own: the next ones then see a session recorded while this one waited.
        let row: Option<(String, bool)> = sqlx::query_as(LOCK_SQL)
            .bind(order_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let Some((state, charging)) = row else {
            return Ok(Some(RecurringGiveUp::UnknownOrder));
        };
        match state.as_str() {
            "pending" if charging => {
                ask_give_up_on(&mut tx, order_id).await?;
                tx.commit().await.map_err(internal)?;
                return Ok(None);
            }
            "pending" => {
                sqlx::query(CANCEL_ORDER_SQL)
                    .bind(order_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
            }
            "cancelled" => {}
            _ => return Ok(Some(RecurringGiveUp::Paid)),
        }
        let closing: bool = sqlx::query_scalar(STILL_CLOSING_SQL)
            .bind(order_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(Some(if closing {
            RecurringGiveUp::Closing
        } else {
            RecurringGiveUp::GivenUp
        }))
    }

    /// Leaves an open recurring order for the customer to pay by hand: it and its stock then last [`BY_HAND`] from the
    /// first call. `false` when the order is not open any more.
    pub(crate) async fn leave_to_hand_on(&self, conn: &mut PgConnection, order_id: &str) -> Result<bool, Error> {
        sqlx::query_scalar("SELECT store.leave_recurring_order_to_hand($1, $2)")
            .bind(order_id)
            .bind(BY_HAND.as_secs_f64())
            .fetch_one(conn)
            .await
            .map_err(internal)
    }
}

#[cfg(test)]
#[path = "recurring_tests.rs"]
pub(crate) mod tests;
