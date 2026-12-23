//! What a cart costs now, with a promo code or without one, before an order exists.

use std::collections::HashMap;

use opsapi::Error;
use storeapi::{CartLine, CartQuote, CodeRefusal, DeliveryMethod, LocalText, QuoteLine, QuotedCode};

use crate::catalog::{is_uuid_text, on_sale};
use crate::delivery::check_key;
use crate::orders::check_lines;
use crate::promo_rule::{ListLine, Priced, PricedLine, PromoCode, Refusal};
use crate::service::{internal, Service};

/// The products on sale; each row carries the asked method when it is on in the product's currency.
const QUOTE_SQL: &str = concat!(
    "SELECT p.id, o.price, o.currency, \
            EXISTS (SELECT 1 FROM store.delivery_methods a WHERE a.active AND a.currency = o.currency) AS delivered, \
            m.price AS method_price, m.free_from \
       FROM store.products p JOIN store.offers o ON o.product_id = p.id \
       LEFT JOIN store.delivery_methods m ON m.key = $2 AND m.active AND m.currency = o.currency \
      WHERE p.id = ANY ($1) AND ",
    on_sale!()
);

#[derive(sqlx::FromRow)]
struct QuoteRow {
    id: String,
    price: i64,
    currency: String,
    delivered: bool,
    method_price: Option<i64>,
    free_from: Option<i64>,
}

impl QuoteRow {
    /// What delivery costs, or `None` while a method is still to be chosen.
    fn delivery(&self, method: Option<&str>, list_total: i64) -> Result<Option<i64>, Error> {
        let Some(key) = method else {
            return Ok((!self.delivered).then_some(0));
        };
        let Some(price) = self.method_price else {
            return Err(Error::conflict("the delivery method is not offered for this cart"));
        };
        let method = DeliveryMethod {
            key: key.to_owned(),
            names: LocalText::default(),
            price,
            currency: self.currency.clone(),
            free_from: self.free_from,
            estimated_days: 0,
        };
        Ok(Some(method.price_for(list_total)))
    }
}

fn at_list_prices(lines: &[ListLine<'_>], list_total: i64) -> Priced {
    let priced = |l: &ListLine<'_>| PricedLine {
        list_price: l.list_price,
        unit_price: l.list_price,
    };
    Priced {
        lines: lines.iter().map(priced).collect(),
        products_total: list_total,
        taken_off: 0,
    }
}

impl Service {
    pub(crate) async fn quote_cart(
        &self,
        asked: Vec<CartLine>,
        code: Option<String>,
        delivery_method: Option<String>,
    ) -> Result<CartQuote, Error> {
        check_lines(&asked)?;
        let method = delivery_method.as_deref();
        method.map_or(Ok(()), check_key)?;
        let ids = asked.iter().map(|l| l.product_id.as_str());
        let ids: Vec<&str> = ids.filter(|id| is_uuid_text(id)).collect();
        let rows: Vec<QuoteRow> = sqlx::query_as(QUOTE_SQL)
            .bind(&ids)
            .bind(method)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let Some(first) = rows.first() else {
            return Err(Error::invalid("no product of the cart is on sale"));
        };
        if rows.iter().any(|r| r.currency != first.currency) {
            return Err(Error::invalid("a cart's offers must share one currency"));
        }
        let by_id: HashMap<&str, &QuoteRow> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
        let (mut lines, mut left_out) = (Vec::with_capacity(asked.len()), Vec::new());
        for (at, line) in (0u32..).zip(&asked) {
            match by_id.get(line.product_id.as_str()) {
                Some(row) => lines.push(ListLine {
                    product_id: &row.id,
                    quantity: line.quantity,
                    list_price: row.price,
                }),
                None => left_out.push(at),
            }
        }
        let list_total = lines.iter().map(|l| l.list_price * l.quantity).sum();
        let delivery = first.delivery(method, list_total)?;
        let applied = match &code {
            Some(typed) => Some(self.with_code(typed, &lines, &first.currency, delivery).await?),
            None => None,
        };
        let (priced, code, refusal) = match applied {
            Some(Ok((priced, code))) => {
                let percent = i64::from(code.percent);
                let code = QuotedCode {
                    code: code.code,
                    percent,
                };
                (priced, Some(code), None)
            }
            Some(Err(refusal)) => {
                let refusal = CodeRefusal {
                    reason: refusal.word().into(),
                    least: refusal.least(),
                };
                (at_list_prices(&lines, list_total), None, Some(refusal))
            }
            None => (at_list_prices(&lines, list_total), None, None),
        };
        let quoted = |(line, priced): (&ListLine<'_>, &PricedLine)| QuoteLine {
            product_id: line.product_id.to_owned(),
            quantity: line.quantity,
            list_price: priced.list_price,
            unit_price: priced.unit_price,
            list_total: priced.list_price * line.quantity,
            total: priced.unit_price * line.quantity,
        };
        Ok(CartQuote {
            currency: first.currency.clone(),
            lines: lines.iter().zip(&priced.lines).map(quoted).collect(),
            left_out,
            list_total,
            taken_off: priced.taken_off,
            products_total: priced.products_total,
            delivery,
            total: priced.products_total + delivery.unwrap_or(0),
            code,
            refusal,
        })
    }

    async fn with_code(
        &self,
        typed: &str,
        lines: &[ListLine<'_>],
        currency: &str,
        delivery: Option<i64>,
    ) -> Result<Result<(Priced, PromoCode), Refusal>, Error> {
        let products: Vec<String> = lines.iter().map(|l| l.product_id.to_owned()).collect();
        let code = match self.read_promo_code(typed, &products).await? {
            Ok(code) => code,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let priced = self.price_with_code(lines, currency, &code, delivery);
        Ok(priced.map(|priced| (priced, code)))
    }
}

#[cfg(test)]
#[path = "quote_tests.rs"]
mod tests;
