//! What a cart costs a company now, read and priced as [`crate::quote`] does it for everybody else.

use std::collections::HashMap;

use opsapi::{Error, Identity};
use storeapi::{CartLine, CodeRefusal, CompanyQuote, CompanyQuoteLine};

use crate::cart_rule::QuantityPrice;
use crate::company_approval_fit::{self, misfit, Named, Priced};
use crate::company_obstacle::{judge, Obstacle};
use crate::quote::{check_asked, OnSale};
use crate::service::{caller, Service};
use crate::vat::{net_of, net_of_delivery, Taxed};

impl Service {
    /// `Storefront::quote_company_cart`.
    pub(crate) async fn quote_company_cart(
        &self,
        identity: Identity,
        company_id: String,
        asked: Vec<CartLine>,
        code: Option<String>,
        delivery_method: Option<String>,
        approval_id: Option<String>,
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
        let limit = company.order_limit.as_ref();
        let (vat, obstacle) = judge(limit, &cart.first.currency, &taxed, taxed_delivery);
        let total = priced.products_total + priced.delivery.unwrap_or(0);
        let approval = match &approval_id {
            None => None,
            Some(id) => {
                let named = Named {
                    id,
                    company_id: &company.id,
                    buyer: &caller(&identity, "buying for a company")?,
                };
                let terms = company_approval_fit::read(&self.pool, named).await?;
                let priced = Priced {
                    lines: &asked,
                    left_out: &cart.left_out,
                    currency: &cart.first.currency,
                    method,
                    total,
                    vat: vat.as_ref(),
                };
                Some(company_approval_fit::told(misfit(terms.as_ref(), &priced)))
            }
        };
        let approved = approval.as_ref().is_some_and(|fit| fit.reason.is_none());
        let obstacle = obstacle.filter(|obstacle| !(approved && matches!(obstacle, Obstacle::OverLimit(_))));
        Ok(CompanyQuote {
            currency: cart.first.currency.clone(),
            products_total: priced.products_total,
            delivery: priced.delivery,
            delivery_net: taxed_delivery.and_then(net_of_delivery),
            total,
            refusal: priced.refusal.map(|refusal| CodeRefusal {
                reason: refusal.word().into(),
                least: refusal.least(),
            }),
            obstacle: obstacle.map(|obstacle| obstacle.told(&cart.positions)),
            approval,
            vat,
            lines,
            left_out: cart.left_out,
        })
    }
}

#[cfg(test)]
#[path = "company_quote_tests.rs"]
mod tests;
