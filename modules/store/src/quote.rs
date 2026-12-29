//! What a cart costs now, with its product sets and a promo code or without one, before an order exists.

use std::collections::HashMap;

use opsapi::Error;
use sqlx::types::Json;
use storeapi::{
    CartLine, CartQuote, CodeRefusal, DeliveryMethod, LocalText, QuoteLine, QuotedCode, QuotedExtra, QuotedPieces,
    QuotedSet,
};

use crate::cart_rule::{PaidPieces, QuantityPrice};
use crate::catalog::{is_uuid_text, on_sale};
use crate::company_prices::{company_rows_join, quantity_prices};
use crate::delivery::check_key;
use crate::extra_offers::extras_for::{extra_offers_json, judge, ExtraOffer, JudgedExtras};
use crate::orders::{check_lines, check_lines_with_extras};
use crate::product_sets::{in_force, InForce, InForceJson};
use crate::promo_rule::{list_total, ListLine};
use crate::service::{internal, Service};
use crate::set_rule::AppliedSet;
use crate::vat::{self, Taxed};

/// The products on sale; each row carries the asked method when it is on in the product's currency, the
/// sets in force, the same in every row, the rows of the asked company's price list for it, and the offers
/// of the extras `$4` as they stand for it.
const QUOTE_SQL: &str = concat!(
    "SELECT p.id, o.price, o.currency, \
            EXISTS (SELECT 1 FROM store.delivery_methods a WHERE a.active AND a.currency = o.currency) AS delivered, \
            m.price AS method_price, m.free_from, d.vat_rate_bp, v.rate_bp AS method_vat_rate_bp, \
            c.least_quantities, c.prices, (SELECT ",
    in_force!(),
    ") AS in_force, ",
    extra_offers_json!("e.key = ANY ($4)"),
    " AS extras \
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
    extras: Json<Vec<ExtraOffer>>,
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

/// What a quote for a company and a request for approval refuse before they read anything.
pub(crate) fn check_asked(lines: &[CartLine], method: Option<&str>) -> Result<(), Error> {
    check_lines(lines)?;
    method.map_or(Ok(()), check_key)
}

impl Service {
    /// The products of the lines that are on sale, with the offers of their extras and the rows of the price list of
    /// `company` when it is named.
    pub(crate) async fn read_cart(
        &self,
        asked: &[CartLine],
        method: Option<&str>,
        company: Option<&str>,
    ) -> Result<Vec<QuoteRow>, Error> {
        let ids = asked.iter().map(|l| l.product_id.as_str());
        let ids: Vec<&str> = ids.filter(|id| is_uuid_text(id)).collect();
        let extras = asked.iter().flat_map(|l| &l.extras).map(|e| e.key.as_str());
        let extras: Vec<&str> = extras.filter(|key| check_key(key).is_ok()).collect();
        sqlx::query_as(QUOTE_SQL)
            .bind(&ids)
            .bind(method)
            .bind(company)
            .bind(&extras)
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
        check_lines_with_extras(&asked)?;
        method.map_or(Ok(()), check_key)?;
        let rows = self.read_cart(&asked, method, None).await?;
        let OnSale {
            first,
            rows: products,
            lines,
            positions,
            left_out,
        } = OnSale::of(&asked, &rows)?;
        let list_total = list_total(&lines);
        let delivery = first.delivery(method)?(list_total);
        let of_lines = positions.iter().zip(&products);
        let extras: Vec<JudgedExtras<'_>> = of_lines
            .map(|(at, row)| judge(&asked[*at as usize].extras, &row.extras.0, &first.currency))
            .collect();
        let pieces_of = lines.iter().zip(&extras);
        let taxed_extras: Vec<Taxed> = pieces_of
            .flat_map(|(line, extras)| {
                extras
                    .had
                    .iter()
                    .map(|e| (Some(e.vat_rate_bp), e.price * line.quantity))
            })
            .collect();
        let extras_total: i64 = taxed_extras.iter().map(|(_, total)| total).sum();
        let beside = delivery.map(|price| price + extras_total);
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
        let priced = self.price_cart(&lines, &first.currency, &in_force, code.as_ref(), beside);
        let refusal = not_usable.or(priced.refusal);
        let code = code.filter(|_| refusal.is_none()).map(|code| QuotedCode {
            code: code.code,
            percent: i64::from(code.percent),
        });
        let quoted = |((line, pieces), extras): ((&ListLine<'_>, &Vec<PaidPieces>), JudgedExtras<'_>)| QuoteLine {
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
            extras: extras.had.into_iter().map(|e| quoted_extra(e, line.quantity)).collect(),
            refused_extras: extras.refused,
        };
        let quoted: Vec<QuoteLine> = lines.iter().zip(&priced.lines).zip(extras).map(quoted).collect();
        let taxed = products.iter().zip(&quoted).map(|(row, l)| (row.vat_rate_bp, l.total));
        let taxed = taxed.chain(taxed_extras.into_iter().filter(|(_, total)| *total > 0));
        let vat = vat::breakdown(taxed, delivery.map(|price| (first.method_vat_rate_bp, price)));
        Ok(CartQuote {
            lines: quoted,
            currency: first.currency.clone(),
            left_out,
            list_total,
            taken_off: priced.taken_off,
            products_total: priced.products_total,
            extras_total,
            delivery,
            total: priced.products_total + extras_total + delivery.unwrap_or(0),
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

fn quoted_extra(offer: &ExtraOffer, quantity: i64) -> QuotedExtra {
    QuotedExtra {
        key: offer.key.clone(),
        names: offer.names.clone(),
        price: offer.price,
        total: offer.price * quantity,
        no_return: offer.no_return,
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
#[path = "quote_extras_tests.rs"]
mod extras_tests;

#[cfg(test)]
#[path = "quote_sets_tests.rs"]
mod sets_tests;
