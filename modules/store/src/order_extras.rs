//! The extras of an order: judged in the checkout's transaction and kept with the lines they were sold with.

use std::collections::HashMap;

use opsapi::Error;
use serde::Deserialize;
use sqlx::PgConnection;
use storeapi::{CartLine, LocalText, Order, OrderLineExtra, EXTRA_TEXT_MISSING};

use crate::cart_products::OrderableCart;
use crate::cart_rule::PaidPieces;
use crate::extra_offers::extras_for::{judge, written, ExtraOffer};
use crate::orders::folded;
use crate::service::internal;
use crate::vat::Taxed;

/// Written with the order; a later change of an offer changes no order. `price` is for one piece of the line. `text` is
/// `NULL` for an extra without one and `''` once the account that wrote it is deleted. `extra_key` has no foreign key to
/// the offer, whose check would lock the offer's row in a checkout.
pub(crate) const ORDER_EXTRAS_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.order_line_extras (
	order_id    text    NOT NULL,
	idx         integer NOT NULL,
	extra_key   text    NOT NULL CHECK (octet_length(extra_key) BETWEEN 1 AND 32),
	name_pl     text    NOT NULL CHECK (octet_length(name_pl) BETWEEN 1 AND 80),
	name_en     text    NOT NULL CHECK (octet_length(name_en) BETWEEN 1 AND 80),
	price       bigint  NOT NULL CHECK (price BETWEEN 0 AND 1000000000),
	vat_rate_bp integer NOT NULL CHECK (vat_rate_bp BETWEEN 0 AND 10000),
	erp_ref     text    CHECK (octet_length(erp_ref) BETWEEN 1 AND 128),
	no_return   boolean NOT NULL,
	text        text    CHECK (char_length(text) <= 100),
	CONSTRAINT order_line_extras_pkey PRIMARY KEY (order_id, idx, extra_key),
	CONSTRAINT order_line_extras_line_fkey FOREIGN KEY (order_id, idx) REFERENCES store.order_lines (order_id, idx)
);
"#;

pub(crate) const ORDER_EXTRAS_FUNCTIONS_DDL: &str = r#"
-- The account is gone: store.purge_approvals_of leaves its mark, and the texts of the extras in its orders are emptied. That
-- function takes the lock of the account first, so a checkout with a text has committed it or is refused.
CREATE OR REPLACE FUNCTION store.purge_texts_of(p_user text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $fn$
BEGIN
	PERFORM store.purge_approvals_of(p_user);
	UPDATE store.order_line_extras x SET text = '' FROM store.orders o
	 WHERE o.user_id = p_user AND x.order_id = o.id AND x.text <> '';
END
$fn$;
"#;

/// The extras of `store.order_lines l` as [`LineExtraRow`]s, by price and key; `NULL` for a line without one.
macro_rules! line_extras_json {
    () => {
        "(SELECT json_agg(json_build_object('key', x.extra_key, 'names', json_build_object('pl', x.name_pl, 'en', x.name_en), \
                                            'price', x.price, 'vat_rate_bp', x.vat_rate_bp, 'erp_ref', x.erp_ref, \
                                            'no_return', x.no_return, 'text', x.text) \
                          ORDER BY x.price, x.extra_key COLLATE \"C\") \
            FROM store.order_line_extras x WHERE x.order_id = l.order_id AND x.idx = l.idx)"
    };
}
pub(crate) use line_extras_json;

/// An extra as the order keeps it with a line.
#[derive(Deserialize)]
pub(crate) struct LineExtraRow {
    key: String,
    pub(crate) names: LocalText,
    /// For one piece.
    pub(crate) price: i64,
    vat_rate_bp: i32,
    erp_ref: Option<String>,
    no_return: bool,
    /// `Some("")` once the account that wrote it is deleted.
    pub(crate) text: Option<String>,
}

impl LineExtraRow {
    /// For the VAT of a document with `quantity` pieces of the line. A free extra has no part in it.
    pub(crate) fn taxed(&self, quantity: i64) -> Option<Taxed> {
        (self.price > 0).then_some((Some(self.vat_rate_bp), self.price * quantity))
    }

    pub(crate) fn of_order(self) -> OrderLineExtra {
        OrderLineExtra {
            key: self.key,
            names: self.names,
            unit_price: self.price,
            text: self.text.filter(|text| !text.is_empty()),
            no_return: self.no_return,
        }
    }

    /// A removed text is still told as written, so nobody makes the piece without it.
    pub(crate) fn of_event(self) -> storeevents::LineExtra {
        storeevents::LineExtra {
            key: self.key,
            unit_price: self.price,
            erp_ref: self.erp_ref,
            has_text: self.text.is_some(),
        }
    }
}

const STORE_SQL: &str = "\
INSERT INTO store.order_line_extras \
       (order_id, idx, extra_key, name_pl, name_en, price, vat_rate_bp, erp_ref, no_return, text) \
SELECT $1, x.* FROM unnest($2::int[], $3::text[], $4::text[], $5::text[], $6::bigint[], $7::int[], $8::text[], \
                           $9::boolean[], $10::text[]) AS x";

/// An extra sold with every piece of an asked line. `text` is as [`written`] answers it.
pub(crate) struct SoldExtra<'a> {
    offer: &'a ExtraOffer,
    text: Option<String>,
}

pub(crate) fn any_text(lines: &[CartLine]) -> bool {
    let mut extras = lines.iter().flat_map(|l| &l.extras);
    extras.any(|e| written(e.text.as_deref()).is_some())
}

/// The extras of each line, or the refusal of the first that cannot be had or lacks its text. `offers` has by product
/// every offer the lines name.
pub(crate) fn sold<'a>(
    lines: &[CartLine],
    cart: &OrderableCart<'_>,
    offers: &'a HashMap<String, Vec<ExtraOffer>>,
) -> Result<Vec<Vec<SoldExtra<'a>>>, Error> {
    let of_line = |(at, line): (usize, &CartLine)| {
        let refused = |word: &str| Error::conflict(format!("{word}: an extra of line {} cannot be had", at + 1));
        let offers = offers.get(&line.product_id).map_or(&[][..], Vec::as_slice);
        let judged = judge(&line.extras, offers, cart.currency);
        if let Some(refusal) = judged.refused.first() {
            return Err(refused(&refusal.reason));
        }
        let had = judged.had.into_iter().zip(&line.extras);
        had.map(|(offer, asked)| {
            let text = written(asked.text.as_deref());
            if offer.text_max.is_some() && text.is_none() {
                return Err(refused(EXTRA_TEXT_MISSING));
            }
            Ok(SoldExtra { offer, text })
        })
        .collect()
    };
    lines.iter().enumerate().map(of_line).collect()
}

pub(crate) fn total(lines: &[CartLine], sold: &[Vec<SoldExtra<'_>>]) -> i64 {
    let of_lines = lines.iter().zip(sold);
    of_lines
        .map(|(line, extras)| extras.iter().map(|e| e.offer.price * line.quantity).sum::<i64>())
        .sum()
}

/// Keeps the extras of an order whose lines are written: `priced` has the pieces of each asked line, each of which is a
/// line of the order, and `sold` its extras.
pub(crate) async fn store_on(
    conn: &mut PgConnection,
    order_id: &str,
    priced: &[Vec<PaidPieces>],
    sold: &[Vec<SoldExtra<'_>>],
) -> Result<(), Error> {
    let made = priced.iter().zip(sold);
    let made = made.flat_map(|(pieces, extras)| pieces.iter().map(move |_| extras));
    let rows: Vec<(i32, &SoldExtra<'_>)> = (0i32..)
        .zip(made)
        .flat_map(|(idx, extras)| extras.iter().map(move |e| (idx, e)))
        .collect();
    if rows.is_empty() {
        return Ok(());
    }
    let offers = || rows.iter().map(|(_, e)| e.offer);
    sqlx::query(STORE_SQL)
        .bind(order_id)
        .bind(rows.iter().map(|(idx, _)| *idx).collect::<Vec<_>>())
        .bind(offers().map(|o| o.key.as_str()).collect::<Vec<_>>())
        .bind(offers().map(|o| o.names.pl.as_deref()).collect::<Vec<_>>())
        .bind(offers().map(|o| o.names.en.as_deref()).collect::<Vec<_>>())
        .bind(offers().map(|o| o.price).collect::<Vec<_>>())
        .bind(offers().map(|o| o.vat_rate_bp).collect::<Vec<_>>())
        .bind(offers().map(|o| o.erp_ref.as_deref()).collect::<Vec<_>>())
        .bind(offers().map(|o| o.no_return).collect::<Vec<_>>())
        .bind(rows.iter().map(|(_, e)| e.text.as_deref()).collect::<Vec<_>>())
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

/// An extra of the order's line `idx`, as far as a repeat is compared by it.
#[derive(Deserialize)]
pub(crate) struct KeptExtra {
    idx: u32,
    key: String,
    text: Option<String>,
}

/// Whether the order has the asked lines. Neighbouring lines of one product with the same extras and texts are one. Once
/// the texts are removed with their account, any text is that of the order.
pub(crate) fn same_lines(order: &Order, kept: &[KeptExtra], asked: &[CartLine]) -> bool {
    let removed = kept.iter().any(|e| e.text.as_deref() == Some(""));
    let compared = |text: Option<String>| text.map(|text| if removed { String::new() } else { text });
    let sorted = |mut extras: Vec<_>| {
        extras.sort_unstable();
        extras
    };
    let made = order.lines.iter().map(|l| {
        let of_line = kept.iter().filter(|e| e.idx == l.index);
        let extras = of_line.map(|e| (e.key.as_str(), compared(e.text.clone()))).collect();
        ((l.product_id.as_str(), sorted(extras)), l.quantity)
    });
    let asked = asked.iter().map(|l| {
        let extras = l.extras.iter();
        let extras = extras
            .map(|e| (e.key.as_str(), compared(written(e.text.as_deref()))))
            .collect();
        ((l.product_id.as_str(), sorted(extras)), l.quantity)
    });
    folded(made) == folded(asked)
}

#[cfg(test)]
#[path = "order_extras_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "order_extras_read_tests.rs"]
pub(crate) mod read_tests;
