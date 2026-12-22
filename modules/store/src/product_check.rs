//! What a page that keeps a cart asks about its products, in one query.

use opsapi::Error;
use storeapi::{ProductCheck, MAX_CART_LINES};

use crate::catalog::{is_uuid_text, on_sale};
use crate::delivery::is_goods;
use crate::service::{internal, Service};

const CHECK_SQL: &str = concat!(
    "SELECT p.id, p.title, p.source, o.price, o.currency, ",
    on_sale!(),
    ", GREATEST(store.available(p.id), 0) \
       FROM store.products p JOIN store.offers o ON o.product_id = p.id \
      WHERE p.id = ANY ($1) AND ",
    is_goods!(),
    " ORDER BY p.id"
);

type CheckRow = (String, String, String, i64, String, bool, i64);

impl Service {
    pub(crate) async fn check_products(&self, mut product_ids: Vec<String>) -> Result<Vec<ProductCheck>, Error> {
        if product_ids.len() > MAX_CART_LINES {
            return Err(Error::invalid(format!("at most {MAX_CART_LINES} products per call")));
        }
        product_ids.retain(|id| is_uuid_text(id));
        let rows: Vec<CheckRow> = sqlx::query_as(CHECK_SQL)
            .bind(&product_ids)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(
                |(product_id, title, source, price, currency, on_sale, available)| ProductCheck {
                    product_id,
                    title,
                    source,
                    price,
                    currency,
                    on_sale,
                    available,
                },
            )
            .collect())
    }
}

#[cfg(test)]
#[path = "product_check_tests.rs"]
mod tests;
