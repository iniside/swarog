//! Marks paid orders `out_of_stock` and tells of each newly marked one with `store.order_short_of_stock`, in the
//! transaction that marks it. The mark goes only with the payment, so an order is told of once.

use bus::{AnyTx, Bus};
use opsapi::Error;
use sqlx::PgConnection;
use storeevents::{OrderShortOfStock, ORDER_SHORT_OF_STOCK};

use crate::service::internal;

/// The paid orders with a committed line of a product of `$1` whose level is below its committed lines; only the
/// order `$2` when it is given. The rows are those marked by this statement.
const MARK_BELOW_COMMITTED_SQL: &str = "\
WITH short AS ( \
  SELECT u.pid FROM unnest($1::text[]) AS u(pid) \
   WHERE COALESCE((SELECT s.level FROM store.stock_levels s WHERE s.product_id = u.pid), 0) \
       < COALESCE((SELECT sum(l.quantity) FROM store.order_lines l \
                    WHERE l.product_id = u.pid AND l.committed), 0) \
), marked AS ( \
  INSERT INTO store.order_attention (order_id, reason) \
  SELECT o.id, 'out_of_stock' FROM store.orders o \
   WHERE o.id IN (SELECT l.order_id FROM store.order_lines l JOIN short ON short.pid = l.product_id \
                   WHERE l.committed) \
     AND o.state = 'paid' AND ($2::text IS NULL OR o.id = $2) \
  ON CONFLICT DO NOTHING RETURNING order_id \
) \
SELECT o.id, o.user_id FROM marked m JOIN store.orders o ON o.id = m.order_id ORDER BY o.id";

const MARK_ORDER_SQL: &str = "\
WITH marked AS ( \
  INSERT INTO store.order_attention (order_id, reason) VALUES ($1, 'out_of_stock') \
  ON CONFLICT DO NOTHING RETURNING order_id \
) \
SELECT o.id, o.user_id FROM marked m JOIN store.orders o ON o.id = m.order_id";

/// Marks the orders that a feeder's levels of `products` leave short; with `only`, that order alone.
pub(crate) async fn mark_below_committed_on(
    bus: &Bus,
    conn: &mut PgConnection,
    products: &[String],
    only: Option<&str>,
) -> Result<(), Error> {
    let marked = sqlx::query_as(MARK_BELOW_COMMITTED_SQL)
        .bind(products)
        .bind(only)
        .fetch_all(&mut *conn)
        .await
        .map_err(internal)?;
    tell(bus, conn, marked).await
}

/// Marks an order that the caller found short.
pub(crate) async fn mark_order_on(bus: &Bus, conn: &mut PgConnection, order_id: &str) -> Result<(), Error> {
    let marked = sqlx::query_as(MARK_ORDER_SQL)
        .bind(order_id)
        .fetch_all(&mut *conn)
        .await
        .map_err(internal)?;
    tell(bus, conn, marked).await
}

async fn tell(bus: &Bus, conn: &mut PgConnection, marked: Vec<(String, String)>) -> Result<(), Error> {
    for (order_id, user_id) in marked {
        let short = OrderShortOfStock { order_id, user_id };
        bus.emit_tx(AnyTx::new(&mut *conn), &ORDER_SHORT_OF_STOCK, &short)
            .await
            .map_err(internal)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "short_orders_tests.rs"]
mod tests;
