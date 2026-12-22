//! What another module asks about a purchase: which products a user received, and the products of a family.

use std::collections::HashSet;

use opsapi::Error;
use storeapi::{ReceivedProduct, MAX_RECEIVED_PRODUCTS};

use crate::catalog::is_uuid_text;
use crate::service::{internal, Service};

/// The sum is NULL without a made refund, so an order whose total is zero is not taken for a refunded one.
const RECEIVED_SQL: &str = "\
SELECT DISTINCT l.product_id \
  FROM store.orders o JOIN store.order_lines l ON l.order_id = o.id \
 WHERE o.user_id = $1 AND o.state = 'fulfilled' AND l.product_id = ANY ($2) \
   AND l.quantity > COALESCE(( \
         SELECT sum(rl.quantity) FROM store.partial_refunds r \
           JOIN store.partial_refund_lines rl ON rl.refund_id = r.id \
          WHERE r.order_id = o.id AND r.state = 'done' AND rl.idx = l.idx), 0) \
   AND ((SELECT sum(r.lines_amount::numeric + r.delivery_amount) FROM store.partial_refunds r \
          WHERE r.order_id = o.id AND r.state = 'done') >= o.total) IS NOT TRUE";

const FAMILY_SQL: &str = "\
SELECT COALESCE(x.product_id, p.id) \
  FROM store.products p \
  LEFT JOIN store.family_members m ON m.product_id = p.id \
  LEFT JOIN store.family_members x ON x.family_id = m.family_id \
 WHERE p.id = $1 ORDER BY 1";

impl Service {
    pub(crate) async fn received_products(
        &self,
        user_id: String,
        product_ids: Vec<String>,
    ) -> Result<Vec<ReceivedProduct>, Error> {
        if product_ids.len() > MAX_RECEIVED_PRODUCTS {
            return Err(Error::invalid(format!(
                "at most {MAX_RECEIVED_PRODUCTS} products per call"
            )));
        }
        let known: Vec<&str> = product_ids
            .iter()
            .map(String::as_str)
            .filter(|id| is_uuid_text(id))
            .collect();
        let received: HashSet<String> = sqlx::query_scalar(RECEIVED_SQL)
            .bind(&user_id)
            .bind(&known)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?
            .into_iter()
            .collect();
        Ok(product_ids
            .into_iter()
            .map(|product_id| ReceivedProduct {
                received: received.contains(&product_id),
                product_id,
            })
            .collect())
    }

    pub(crate) async fn family_product_ids(&self, product_id: String) -> Result<Vec<String>, Error> {
        if !is_uuid_text(&product_id) {
            return Ok(Vec::new());
        }
        sqlx::query_scalar(FAMILY_SQL)
            .bind(&product_id)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)
    }
}

#[cfg(test)]
#[path = "received_tests.rs"]
mod tests;
