//! `Storefront::products_by_code`: the products on sale a customer names by the code a feeder gave them.

use std::collections::HashMap;

use opsapi::Error;
use sqlx::postgres::PgRow;
use sqlx::Row;
use storeapi::{CodeMatch, CodeProduct, MAX_ASKED_CODES, MAX_EXTERNAL_REF_BYTES, MAX_PRODUCTS_PER_CODE};

use crate::catalog::on_sale;
use crate::family_cards::{card_axes, rate_bp};
use crate::family_reads::local;
use crate::service::{internal, Service};
use crate::shop_texts::{shop_texts_join, shown_name};

/// What a code is compared by: [`key_of`] in SQL. Under `"C"` `lower` changes only ASCII letters, as Rust's
/// `to_ascii_lowercase` does. The query uses the index only while both have this very expression.
macro_rules! code_key {
    ($column:literal) => {
        concat!("lower(btrim(", $column, ") COLLATE \"C\")")
    };
}

pub(crate) const CODE_INDEX: &str = "store.products_code_idx";
pub(crate) const CODE_INDEX_DDL: &str = concat!(
    "CREATE INDEX products_code_idx ON store.products (",
    code_key!("external_ref"),
    ")"
);

/// The products on sale of each key of `$1`, at most `$2` a key; `n` is the place of the key from 1.
const FIND_SQL: &str = concat!(
    "WITH k AS ( \
       SELECT a.n, s.*, m.axes, COALESCE(m.family_id, s.product_id) AS id \
         FROM unnest($1::text[]) WITH ORDINALITY AS a (key, n) \
        CROSS JOIN LATERAL ( \
          SELECT p.id AS product_id, p.source, p.external_ref, p.title, o.price, o.currency \
            FROM store.products p JOIN store.offers o ON o.product_id = p.id \
           WHERE ",
    code_key!("p.external_ref"),
    " = a.key AND ",
    on_sale!(),
    " ORDER BY p.source COLLATE \"C\", p.external_ref COLLATE \"C\" LIMIT $2 \
        ) s \
         LEFT JOIN store.family_members m ON m.product_id = s.product_id \
     ) \
     SELECT k.n, k.product_id, k.source, k.external_ref, k.title, k.price, k.currency, k.axes::text AS axes, \
            k.id AS family_id, COALESCE(f.name, k.title) AS family_name, ",
    shown_name!("pl"),
    " AS shown_name_pl, ",
    shown_name!("en"),
    " AS shown_name_en, pd.title_pl, pd.title_en, pd.vat_rate_bp, \
            GREATEST(store.available(k.product_id), 0) AS available \
       FROM k \
       LEFT JOIN store.families f ON f.id = k.id \
       LEFT JOIN store.product_details d ON d.product_id = k.id \
       LEFT JOIN store.product_details pd ON pd.product_id = k.product_id ",
    shop_texts_join!(),
    "ORDER BY k.n, k.source COLLATE \"C\", k.external_ref COLLATE \"C\""
);

/// What a code is compared by; None for one no product can have.
fn key_of(code: &str) -> Option<String> {
    let code = code.trim();
    let possible = !code.is_empty() && code.len() <= MAX_EXTERNAL_REF_BYTES && !code.contains('\0');
    possible.then(|| code.to_ascii_lowercase())
}

fn product(row: &PgRow) -> Result<CodeProduct, Error> {
    let get = || -> Result<_, sqlx::Error> {
        let product = CodeProduct {
            product_id: row.try_get("product_id")?,
            source: row.try_get("source")?,
            code: row.try_get("external_ref")?,
            family_id: row.try_get("family_id")?,
            name: row.try_get("family_name")?,
            names: local(row, "shown_name_pl", "shown_name_en")?,
            title: row.try_get("title")?,
            titles: local(row, "title_pl", "title_en")?,
            axes: Vec::new(),
            price: row.try_get("price")?,
            currency: row.try_get("currency")?,
            available: row.try_get("available")?,
            vat_rate_bp: None,
        };
        Ok((product, row.try_get("axes")?, row.try_get("vat_rate_bp")?))
    };
    let (product, axes, rate) = get().map_err(internal)?;
    Ok(CodeProduct {
        axes: card_axes(axes)?,
        vat_rate_bp: rate_bp(rate)?,
        ..product
    })
}

impl Service {
    pub(crate) async fn products_by_code(&self, codes: Vec<String>) -> Result<Vec<CodeMatch>, Error> {
        if codes.len() > MAX_ASKED_CODES {
            return Err(Error::invalid(format!("at most {MAX_ASKED_CODES} codes per call")));
        }
        let asked: Vec<Option<String>> = codes.iter().map(|code| key_of(code)).collect();
        let mut keys: Vec<&str> = asked.iter().flatten().map(String::as_str).collect();
        keys.sort_unstable();
        keys.dedup();
        if keys.is_empty() {
            return Ok(vec![CodeMatch::default(); asked.len()]);
        }
        let rows = sqlx::query(FIND_SQL)
            .bind(&keys)
            .bind(MAX_PRODUCTS_PER_CODE as i64 + 1)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let mut found: HashMap<&str, CodeMatch> = HashMap::new();
        for row in &rows {
            let n: i64 = row.try_get("n").map_err(internal)?;
            let key = usize::try_from(n - 1).ok().and_then(|n| keys.get(n));
            let key = key.ok_or_else(|| internal(format!("no asked code {n}")))?;
            let fits = found.entry(key).or_default();
            if fits.products.len() == MAX_PRODUCTS_PER_CODE {
                fits.more = true;
            } else {
                fits.products.push(product(row)?);
            }
        }
        let answer = |key: &Option<String>| key.as_deref().and_then(|key| found.get(key)).cloned();
        Ok(asked.iter().map(|key| answer(key).unwrap_or_default()).collect())
    }
}

#[cfg(test)]
#[path = "codes_tests.rs"]
mod tests;
