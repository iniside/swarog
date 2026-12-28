//! The prices of a checkout for a company, by the rule its quote shows them with.

use std::collections::HashMap;

use opsapi::Error;
use sqlx::PgConnection;
use storeapi::COMPANY_VAT_UNKNOWN;

use crate::cart_rule::{PricedCart, QuantityPrice};
use crate::company_prices::{company_rows_join, quantity_prices};
use crate::order_delivery::OrderDelivery;
use crate::promo_rule::ListLine;
use crate::service::{internal, Service};
use crate::vat::{unrated, Taxed, Unrated};

/// The rows of the company's price list for the products. `$3` is the currency the cart was read in, which an
/// offer changed since may have left.
const LISTED_SQL: &str = concat!(
    "SELECT p.id, c.least_quantities, c.prices \
       FROM store.products p JOIN store.offers o ON o.product_id = p.id ",
    company_rows_join!("$2"),
    "WHERE p.id = ANY ($1) AND o.currency = $3 AND c.prices IS NOT NULL"
);

/// Refuses as the `obstacle` of the quote does, with the same positions.
fn vat_unknown(unrated: &Unrated) -> Error {
    let lines: Vec<String> = unrated.lines.iter().map(usize::to_string).collect();
    let mut named = Vec::new();
    if !lines.is_empty() {
        named.push(format!("the lines {} (counted from 0)", lines.join(", ")));
    }
    if unrated.delivery {
        named.push("the delivery".to_owned());
    }
    Error::conflict(format!(
        "{COMPANY_VAT_UNKNOWN}: no known VAT rate for {}",
        named.join(" and ")
    ))
}

impl Service {
    /// The cart and its delivery at the prices of the company, or why it cannot be ordered for one. `lines` are
    /// at the public prices, `rates` their VAT rates.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn price_for_company_on(
        &self,
        conn: &mut PgConnection,
        company_id: &str,
        currency: &str,
        lines: &[ListLine<'_>],
        rates: &[Option<i32>],
        delivery: Option<&OrderDelivery>,
        has_code: bool,
    ) -> Result<(PricedCart<'static>, i64), Error> {
        let ids: Vec<&str> = lines.iter().map(|l| l.product_id).collect();
        let rows: Vec<(String, Vec<i64>, Vec<i64>)> = sqlx::query_as(LISTED_SQL)
            .bind(&ids)
            .bind(company_id)
            .bind(currency)
            .fetch_all(conn)
            .await
            .map_err(internal)?;
        let listed: HashMap<&str, Vec<QuantityPrice>> = rows
            .iter()
            .map(|(id, least, prices)| (id.as_str(), quantity_prices(Some(least), Some(prices))))
            .collect();
        let cost = |sum| Some(delivery.map_or(0, |d| d.price_for(sum)));
        let priced = self.price_company_cart(lines, currency, &listed, cost, has_code);
        if let Some(refusal) = priced.refusal {
            return Err(refusal.into_error());
        }
        let delivery_price = priced.delivery.unwrap_or(0);
        let of_lines = rates.iter().zip(&priced.lines);
        let taxed: Vec<Taxed> = of_lines
            .map(|(rate, p)| (*rate, p.unit_price * p.pieces.quantity))
            .collect();
        if let Some(unrated) = unrated(&taxed, delivery.map(|d| (d.vat_rate_bp, delivery_price))) {
            return Err(vat_unknown(&unrated));
        }
        let cart = PricedCart {
            lines: priced.lines.into_iter().map(|pieces| vec![pieces]).collect(),
            sets: Vec::new(),
            products_total: priced.products_total,
            taken_off: 0,
            refusal: None,
        };
        Ok((cart, delivery_price))
    }
}

#[cfg(test)]
#[path = "company_checkout_tests.rs"]
mod tests;
