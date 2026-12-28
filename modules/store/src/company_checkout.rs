//! The prices of a checkout for a company, by the rule its quote shows them with.

use std::collections::HashMap;

use companiesapi::Company;
use opsapi::Error;
use sqlx::PgConnection;
use storeapi::{CompanyOrderLimit, VatBreakdown};

use crate::cart_products::OrderableCart;
use crate::cart_rule::{PricedCart, QuantityPrice};
use crate::company_obstacle::{judge, Obstacle};
use crate::company_prices::{company_rows_join, quantity_prices};
use crate::order_delivery::OrderDelivery;
use crate::service::{internal, Service};
use crate::vat::Taxed;

/// The rows of the company's price list for the products. `$3` is the currency the cart was read in, which an
/// offer changed since may have left.
const LISTED_SQL: &str = concat!(
    "SELECT p.id, c.least_quantities, c.prices \
       FROM store.products p JOIN store.offers o ON o.product_id = p.id ",
    company_rows_join!("$2"),
    "WHERE p.id = ANY ($1) AND o.currency = $3 AND c.prices IS NOT NULL"
);

/// A cart at the prices of a company.
pub(crate) struct ForCompany {
    pub(crate) cart: PricedCart<'static>,
    pub(crate) delivery: i64,
    pub(crate) vat: Option<VatBreakdown>,
    /// The limit of the buyer, when the cart is over it.
    pub(crate) over_limit: Option<CompanyOrderLimit>,
}

impl Service {
    /// The cart and its delivery at the prices of the company, or why no buyer can order it for one. `company`
    /// carries the limit of the buyer.
    pub(crate) async fn price_for_company_on(
        &self,
        conn: &mut PgConnection,
        company: &Company,
        cart: &OrderableCart<'_>,
        delivery: Option<&OrderDelivery>,
        has_code: bool,
    ) -> Result<ForCompany, Error> {
        let (currency, lines) = (cart.currency, &cart.listed);
        let ids: Vec<&str> = lines.iter().map(|l| l.product_id).collect();
        let rows: Vec<(String, Vec<i64>, Vec<i64>)> = sqlx::query_as(LISTED_SQL)
            .bind(&ids)
            .bind(&company.id)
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
        let of_lines = cart.rows.iter().zip(&priced.lines);
        let taxed: Vec<Taxed> = of_lines
            .map(|(row, p)| (row.vat_rate_bp, p.unit_price * p.pieces.quantity))
            .collect();
        let taxed_delivery = delivery.map(|d| (d.vat_rate_bp, delivery_price));
        let (vat, obstacle) = judge(company.order_limit.as_ref(), currency, &taxed, taxed_delivery);
        let over_limit = match obstacle {
            None => None,
            Some(Obstacle::OverLimit(limit)) => Some(limit),
            Some(unknown @ Obstacle::VatUnknown(_)) => return Err(unknown.into_error()),
        };
        let cart = PricedCart {
            lines: priced.lines.into_iter().map(|pieces| vec![pieces]).collect(),
            sets: Vec::new(),
            products_total: priced.products_total,
            taken_off: 0,
            refusal: None,
        };
        Ok(ForCompany {
            cart,
            delivery: delivery_price,
            vat,
            over_limit,
        })
    }
}

#[cfg(test)]
#[path = "company_checkout_tests.rs"]
pub(crate) mod tests;
