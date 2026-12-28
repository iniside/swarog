//! What a cart costs now, with its product sets and a promo code or without one, before an order exists.

use std::collections::HashMap;

use opsapi::Error;
use sqlx::types::Json;
use storeapi::{
    CartLine, CartQuote, CodeRefusal, DeliveryMethod, LocalText, QuoteLine, QuotedCode, QuotedPieces, QuotedSet,
};

use crate::cart_rule::{PaidPieces, QuantityPrice};
use crate::catalog::{is_uuid_text, on_sale};
use crate::company_prices::{company_rows_join, quantity_prices};
use crate::delivery::check_key;
use crate::orders::check_lines;
use crate::product_sets::{in_force, InForce, InForceJson};
use crate::promo_rule::{list_total, ListLine};
use crate::service::{internal, Service};
use crate::set_rule::AppliedSet;
use crate::vat;

/// The products on sale; each row carries the asked method when it is on in the product's currency, the
/// sets in force, the same in every row, and the rows of the asked company's price list for it.
const QUOTE_SQL: &str = concat!(
    "SELECT p.id, o.price, o.currency, \
            EXISTS (SELECT 1 FROM store.delivery_methods a WHERE a.active AND a.currency = o.currency) AS delivered, \
            m.price AS method_price, m.free_from, d.vat_rate_bp, v.rate_bp AS method_vat_rate_bp, \
            c.least_quantities, c.prices, (SELECT ",
    in_force!(),
    ") AS in_force \
       FROM store.products p JOIN store.offers o ON o.product_id = p.id \
       LEFT JOIN store.product_details d ON d.product_id = p.id \
       LEFT JOIN store.delivery_methods m ON m.key = $2 AND m.active AND m.currency = o.currency \
       LEFT JOIN store.delivery_method_vat_rates v ON v.method_key = m.key ",
    company_rows_join!("$3"),
    "WHERE p.id = ANY ($1) AND ",
    on_sale!()
);

#[derive(sqlx::FromRow)]
pub(crate) struct QuoteRow {
    pub(crate) id: String,
    pub(crate) price: i64,
    pub(crate) currency: String,
    delivered: bool,
    method_price: Option<i64>,
    free_from: Option<i64>,
    pub(crate) vat_rate_bp: Option<i32>,
    pub(crate) method_vat_rate_bp: Option<i32>,
    least_quantities: Option<Vec<i64>>,
    prices: Option<Vec<i64>>,
    in_force: Json<InForceJson>,
}

impl QuoteRow {
    /// What delivery costs for a sum of the products, or `None` while a method is still to be chosen.
    pub(crate) fn delivery(&self, method: Option<&str>) -> Result<impl Fn(i64) -> Option<i64> + use<>, Error> {
        let chosen = match (method, self.method_price) {
            (None, _) => None,
            (Some(_), None) => {
                return Err(Error::conflict("the delivery method is not offered for this cart"));
            }
            (Some(key), Some(price)) => Some(DeliveryMethod {
                key: key.to_owned(),
                names: LocalText::default(),
                price,
                currency: self.currency.clone(),
                free_from: self.free_from,
                estimated_days: 0,
                kind: None,
            }),
        };
        let not_chosen = (!self.delivered).then_some(0);
        Ok(move |sum| chosen.as_ref().map_or(not_chosen, |m| Some(m.price_for(sum))))
    }

    /// The rows of the asked company's price list for the product.
    pub(crate) fn quantity_prices(&self) -> Vec<QuantityPrice> {
        quantity_prices(self.least_quantities.as_deref(), self.prices.as_deref())
    }
}

/// The asked lines that are on sale, at the public prices, in the order asked.
pub(crate) struct OnSale<'a> {
    pub(crate) first: &'a QuoteRow,
    /// The product of each line.
    pub(crate) rows: Vec<&'a QuoteRow>,
    pub(crate) lines: Vec<ListLine<'a>>,
    /// The position of each line among the asked ones.
    pub(crate) positions: Vec<u32>,
    /// The positions of the asked lines that are not on sale.
    pub(crate) left_out: Vec<u32>,
}

impl<'a> OnSale<'a> {
    pub(crate) fn of(asked: &[CartLine], rows: &'a [QuoteRow]) -> Result<OnSale<'a>, Error> {
        let Some(first) = rows.first() else {
            return Err(Error::invalid("no product of the cart is on sale"));
        };
        if rows.iter().any(|r| r.currency != first.currency) {
            return Err(Error::invalid("a cart's offers must share one currency"));
        }
        let by_id: HashMap<&str, &QuoteRow> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
        let mut cart = OnSale {
            first,
            rows: Vec::with_capacity(asked.len()),
            lines: Vec::with_capacity(asked.len()),
            positions: Vec::with_capacity(asked.len()),
            left_out: Vec::new(),
        };
        for (at, line) in (0u32..).zip(asked) {
            let Some(row) = by_id.get(line.product_id.as_str()) else {
                cart.left_out.push(at);
                continue;
            };
            cart.rows.push(row);
            cart.lines.push(ListLine {
                product_id: &row.id,
                quantity: line.quantity,
                list_price: row.price,
            });
            cart.positions.push(at);
        }
        Ok(cart)
    }
}

/// What a quote refuses before it reads anything.
pub(crate) fn check_asked(lines: &[CartLine], method: Option<&str>) -> Result<(), Error> {
    check_lines(lines)?;
    method.map_or(Ok(()), check_key)
}

impl Service {
    /// The products of the lines that are on sale, with the rows of the price list of `company` when it is named.
    pub(crate) async fn read_cart(
        &self,
        asked: &[CartLine],
        method: Option<&str>,
        company: Option<&str>,
    ) -> Result<Vec<QuoteRow>, Error> {
        let ids = asked.iter().map(|l| l.product_id.as_str());
        let ids: Vec<&str> = ids.filter(|id| is_uuid_text(id)).collect();
        sqlx::query_as(QUOTE_SQL)
            .bind(&ids)
            .bind(method)
            .bind(company)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)
    }

    pub(crate) async fn quote_cart(
        &self,
        asked: Vec<CartLine>,
        code: Option<String>,
        delivery_method: Option<String>,
    ) -> Result<CartQuote, Error> {
        let method = delivery_method.as_deref();
        check_asked(&asked, method)?;
        let rows = self.read_cart(&asked, method, None).await?;
        let OnSale {
            first,
            rows: products,
            lines,
            left_out,
            ..
        } = OnSale::of(&asked, &rows)?;
        let list_total = list_total(&lines);
        let delivery = first.delivery(method)?(list_total);
        let in_force = InForce::try_from(first.in_force.0.clone())?;
        let (code, not_usable) = match &code {
            Some(typed) => {
                let products: Vec<String> = lines.iter().map(|l| l.product_id.to_owned()).collect();
                match self.read_promo_code(typed, &products).await? {
                    Ok(code) => (Some(code), None),
                    Err(refusal) => (None, Some(refusal)),
                }
            }
            None => (None, None),
        };
        let priced = self.price_cart(&lines, &first.currency, &in_force, code.as_ref(), delivery);
        let refusal = not_usable.or(priced.refusal);
        let code = code.filter(|_| refusal.is_none()).map(|code| QuotedCode {
            code: code.code,
            percent: i64::from(code.percent),
        });
        let quoted = |(line, pieces): (&ListLine<'_>, &Vec<PaidPieces>)| QuoteLine {
            product_id: line.product_id.to_owned(),
            quantity: line.quantity,
            list_price: line.list_price,
            unit_price: pieces.iter().map(|p| p.unit_price).max().unwrap_or(line.list_price),
            list_total: line.list_price * line.quantity,
            total: pieces.iter().map(|p| p.unit_price * p.pieces.quantity).sum(),
            pieces: if priced.sets.is_empty() {
                Vec::new()
            } else {
                pieces.iter().map(|p| quoted_pieces(p, &priced.sets)).collect()
            },
        };
        let quoted: Vec<QuoteLine> = lines.iter().zip(&priced.lines).map(quoted).collect();
        let taxed = products.iter().zip(&quoted).map(|(row, l)| (row.vat_rate_bp, l.total));
        let vat = vat::breakdown(taxed, delivery.map(|price| (first.method_vat_rate_bp, price)));
        Ok(CartQuote {
            lines: quoted,
            currency: first.currency.clone(),
            left_out,
            list_total,
            taken_off: priced.taken_off,
            products_total: priced.products_total,
            delivery,
            total: priced.products_total + delivery.unwrap_or(0),
            code,
            refusal: refusal.map(|refusal| CodeRefusal {
                reason: refusal.word().into(),
                least: refusal.least(),
            }),
            sets: priced.sets.iter().map(quoted_set).collect(),
            vat,
        })
    }
}

fn quoted_pieces(paid: &PaidPieces, sets: &[AppliedSet<'_>]) -> QuotedPieces {
    QuotedPieces {
        quantity: paid.pieces.quantity,
        list_price: paid.pieces.list_price,
        set_price: paid.pieces.set_price,
        unit_price: paid.unit_price,
        set: paid.pieces.set.map(|at| sets[at].set.id.clone()),
    }
}

fn quoted_set(applied: &AppliedSet<'_>) -> QuotedSet {
    QuotedSet {
        id: applied.set.id.clone(),
        name: LocalText {
            pl: Some(applied.set.name_pl.clone()),
            en: Some(applied.set.name_en.clone()),
        },
        percent: i64::from(applied.set.percent),
        times: applied.times,
        taken_off: applied.taken_off,
    }
}

#[cfg(test)]
#[path = "quote_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "quote_sets_tests.rs"]
mod sets_tests;
