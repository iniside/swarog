//! What a cart costs a company now, read and priced as [`crate::quote`] does it for everybody else.

use std::collections::HashMap;

use opsapi::{Error, Identity};
use storeapi::{CartLine, CodeRefusal, CompanyObstacle, CompanyQuote, CompanyQuoteLine, COMPANY_VAT_UNKNOWN};

use crate::cart_rule::QuantityPrice;
use crate::quote::{check_asked, OnSale};
use crate::service::Service;
use crate::vat::{breakdown, net_of, unrated, Taxed};

impl Service {
    /// `Storefront::quote_company_cart`.
    pub(crate) async fn quote_company_cart(
        &self,
        identity: Identity,
        company_id: String,
        asked: Vec<CartLine>,
        code: Option<String>,
        delivery_method: Option<String>,
    ) -> Result<CompanyQuote, Error> {
        let method = delivery_method.as_deref();
        check_asked(&asked, method)?;
        let company = self.company_of_buyer(&identity, &company_id).await?;
        let rows = self.read_cart(&asked, method, Some(&company.id)).await?;
        let cart = OnSale::of(&asked, &rows)?;
        let listed: HashMap<&str, Vec<QuantityPrice>> =
            cart.rows.iter().map(|r| (r.id.as_str(), r.quantity_prices())).collect();
        let delivery = cart.first.delivery(method)?;
        let priced = self.price_company_cart(&cart.lines, &cart.first.currency, &listed, delivery, code.is_some());

        let of_products = cart.rows.iter().zip(&priced.lines);
        let quoted = of_products.map(|(row, paid)| {
            let (quantity, unit_price) = (paid.pieces.quantity, paid.unit_price);
            let net = |gross| row.vat_rate_bp.map(|rate| net_of(gross, rate));
            CompanyQuoteLine {
                product_id: row.id.clone(),
                quantity,
                public_price: row.price,
                unit_price,
                total: unit_price * quantity,
                net_price: net(unit_price),
                net_total: net(unit_price * quantity),
            }
        });
        let lines: Vec<CompanyQuoteLine> = quoted.collect();
        let taxed: Vec<Taxed> = cart
            .rows
            .iter()
            .zip(&lines)
            .map(|(r, l)| (r.vat_rate_bp, l.total))
            .collect();
        let taxed_delivery = priced.delivery.map(|price| (cart.first.method_vat_rate_bp, price));
        Ok(CompanyQuote {
            currency: cart.first.currency.clone(),
            products_total: priced.products_total,
            delivery: priced.delivery,
            delivery_net: taxed_delivery.and_then(|(rate, price)| match rate {
                _ if price == 0 => Some(0),
                rate => rate.map(|rate| net_of(price, rate)),
            }),
            total: priced.products_total + priced.delivery.unwrap_or(0),
            refusal: priced.refusal.map(|refusal| CodeRefusal {
                reason: refusal.word().into(),
                least: refusal.least(),
            }),
            obstacle: unrated(&taxed, taxed_delivery).map(|unrated| CompanyObstacle {
                reason: COMPANY_VAT_UNKNOWN.into(),
                lines: unrated.lines.iter().map(|&at| cart.positions[at]).collect(),
                delivery: unrated.delivery,
            }),
            vat: breakdown(taxed, taxed_delivery),
            lines,
            left_out: cart.left_out,
        })
    }
}

#[cfg(test)]
#[path = "company_quote_tests.rs"]
mod tests;
