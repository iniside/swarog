//! The cards of a listing: one statement for the plain listing in id order, one for the families a
//! question found. Both answer a row per family, its variants on sale as arrays in product id order.

use std::collections::HashMap;

use opsapi::Error;
use sqlx::postgres::PgRow;
use sqlx::Row;
use storeapi::{
    CardAxis, CardImage, CardVariant, Category, FamilyCard, FamilyFilter, FamilyPage, FamilySort, PriceReduction,
};

use crate::catalog::{decode_cursor, on_sale, resolve_limit};
use crate::family_reads::local;
use crate::listing::{Found, Question};
use crate::media_route::path_of;
use crate::prices::current_claim_join;
use crate::service::{internal, Service};
use crate::shop_texts::{self, shop_texts_columns, shop_texts_join, shown_name};
use crate::{bulk_available, bulk_stock_join};

/// The column `$column` of `s` over a family's variants, in product id order. Ids are lower-case
/// uuids, which `"C"` orders as the database's own collation does, only faster.
macro_rules! per_variant {
    ($column:literal) => {
        concat!("array_agg(s.", $column, " ORDER BY s.product_id COLLATE \"C\")")
    };
}

/// The cards of the ids in the CTE `page (id, whole)`. An id with nothing on sale is no row, and
/// neither is a product that is in a family.
///
/// `OFFSET 0` keeps `on_sale` out of the joins of `s`: after a large import Postgres expects almost
/// no product to be on sale until the tables are analyzed, and would join them row by row.
macro_rules! card_select {
    () => {
        concat!(
            ", member AS ( \
               SELECT k.id, m.product_id, m.axes FROM page k JOIN store.family_members m ON m.family_id = k.id \
               UNION ALL \
               SELECT k.id, k.id, NULL FROM page k \
                WHERE NOT EXISTS (SELECT 1 FROM store.family_members gm WHERE gm.product_id = k.id) \
             ), v AS ( \
               SELECT s.id, min(s.source) AS source, min(s.title) AS title, ",
            per_variant!("product_id"),
            " AS product_ids, ",
            per_variant!("axes"),
            " AS axes, ",
            per_variant!("price"),
            " AS prices, ",
            per_variant!("currency"),
            " AS currencies, ",
            per_variant!("available"),
            " AS available, ",
            per_variant!("vat_rate_bp"),
            " AS vat_rates_bp, ",
            per_variant!("lowest_price"),
            " AS lowest_prices, ",
            per_variant!("reduced_at"),
            " AS reduced_at, (",
            per_variant!("category_id"),
            " FILTER (WHERE s.category_id IS NOT NULL))[1] AS category_id, (",
            per_variant!("product_id"),
            " FILTER (WHERE s.pictured))[1] AS pictured \
                 FROM (SELECT x.id, p.id AS product_id, p.source, p.title, x.axes::text AS axes, o.price, \
                              o.currency, GREATEST(",
            bulk_available!(),
            ", 0) AS available, pd.vat_rate_bp, pd.category_id, pc.lowest_price, \
                              to_char(pc.starts_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') \
                                AS reduced_at, \
                              g.product_id IS NOT NULL AS pictured, ",
            on_sale!(),
            " AS on_sale \
                         FROM member x \
                         JOIN store.products p ON p.id = x.product_id \
                         JOIN store.offers o ON o.product_id = p.id ",
            current_claim_join!(),
            "LEFT JOIN store.product_details pd ON pd.product_id = p.id \
             LEFT JOIN (SELECT DISTINCT product_id FROM store.product_media WHERE kind = 'image') g \
               ON g.product_id = p.id ",
            bulk_stock_join!(),
            "OFFSET 0) s \
                WHERE s.on_sale GROUP BY s.id \
             ) \
             SELECT k.id AS family_id, COALESCE(f.source, v.source) AS family_source, \
                    COALESCE(f.name, v.title) AS family_name, ",
            shown_name!("pl"),
            " AS shown_name_pl, ",
            shown_name!("en"),
            " AS shown_name_en, ",
            shop_texts_columns!(),
            ", c.reference AS category, c.name_pl AS category_pl, c.name_en AS category_en, \
               i.sha256, i.alt_pl, i.alt_en, v.product_ids, v.axes, v.prices, v.currencies, v.available, \
               v.vat_rates_bp, v.lowest_prices, v.reduced_at \
               FROM page k \
               JOIN v ON v.id = k.id \
               LEFT JOIN store.families f ON f.id = k.id \
               LEFT JOIN store.product_details d ON d.product_id = k.id \
               LEFT JOIN store.categories c ON c.id = v.category_id ",
            shop_texts_join!(),
            "LEFT JOIN LATERAL ( \
               SELECT pm.sha256, pm.alt_pl, pm.alt_en FROM store.product_media pm \
                WHERE pm.product_id = v.pictured AND pm.kind = 'image' ORDER BY pm.position LIMIT 1 \
             ) i ON true \
             ORDER BY k.id"
        )
    };
}

const LIST_SQL: &str = concat!(
    "WITH page AS ( \
       SELECT id, false AS whole FROM ( \
         (SELECT g.id FROM store.families g \
           WHERE ($1::text IS NULL OR g.id > $1) \
             AND EXISTS (SELECT 1 FROM store.family_members gm \
                           JOIN store.products p ON p.id = gm.product_id \
                           JOIN store.offers o ON o.product_id = p.id \
                          WHERE gm.family_id = g.id AND ",
    on_sale!(),
    ") ORDER BY g.id LIMIT $2) \
         UNION ALL \
         (SELECT p.id FROM store.products p JOIN store.offers o ON o.product_id = p.id \
           WHERE ($1::text IS NULL OR p.id > $1) AND ",
    on_sale!(),
    " AND NOT EXISTS (SELECT 1 FROM store.family_members gm WHERE gm.product_id = p.id) \
           ORDER BY p.id LIMIT $2) \
       ) u ORDER BY id LIMIT $2 \
     )",
    card_select!()
);

const CARDS_SQL: &str = concat!(
    "WITH page AS (SELECT u.id, false AS whole FROM unnest($1::text[]) AS u(id))",
    card_select!()
);

fn card_axes(json: Option<String>) -> Result<Vec<CardAxis>, Error> {
    json.map_or(Ok(Vec::new()), |json| serde_json::from_str(&json).map_err(internal))
}

fn variants(row: &PgRow) -> Result<Vec<CardVariant>, Error> {
    type Columns = (
        Vec<String>,
        Vec<Option<String>>,
        Vec<i64>,
        Vec<String>,
        Vec<i64>,
        Vec<Option<i32>>,
        Vec<Option<i64>>,
        Vec<Option<String>>,
    );
    let get = || -> Result<Columns, sqlx::Error> {
        Ok((
            row.try_get("product_ids")?,
            row.try_get("axes")?,
            row.try_get("prices")?,
            row.try_get("currencies")?,
            row.try_get("available")?,
            row.try_get("vat_rates_bp")?,
            row.try_get("lowest_prices")?,
            row.try_get("reduced_at")?,
        ))
    };
    let (ids, axes, prices, currencies, available, vat_rates, lowest_prices, reduced_at) = get().map_err(internal)?;
    let columns = ids
        .into_iter()
        .zip(axes)
        .zip(prices.into_iter().zip(currencies).zip(available))
        .zip(vat_rates.into_iter().zip(lowest_prices.into_iter().zip(reduced_at)));
    let variant = |(((product_id, axes), ((price, currency), available)), (vat_rate_bp, reduced))| {
        let vat_rate_bp: Option<i32> = vat_rate_bp;
        Ok(CardVariant {
            product_id,
            axes: card_axes(axes)?,
            price,
            currency,
            available,
            vat_rate_bp: vat_rate_bp.map(u32::try_from).transpose().map_err(internal)?,
            reduction: match reduced {
                (Some(lowest_price), Some(starts_at)) => Some(PriceReduction {
                    lowest_price,
                    starts_at,
                }),
                _ => None,
            },
        })
    };
    columns.map(variant).collect()
}

fn card(row: &PgRow) -> Result<FamilyCard, Error> {
    let shop = shop_texts::from_row(row, "shown_name_pl", "shown_name_en")?;
    let variants = variants(row)?;
    let get = || -> Result<FamilyCard, sqlx::Error> {
        let category = match row.try_get("category")? {
            Some(reference) => Some(Category {
                reference,
                name: local(row, "category_pl", "category_en")?,
            }),
            None => None,
        };
        let image = match row.try_get("sha256")? {
            Some(sha256) => Some(CardImage {
                path: path_of(sha256),
                alt: local(row, "alt_pl", "alt_en")?,
            }),
            None => None,
        };
        Ok(FamilyCard {
            id: row.try_get("family_id")?,
            source: row.try_get("family_source")?,
            name: row.try_get("family_name")?,
            names: shop.names,
            tagline: shop.tagline,
            badge: shop.badge,
            tags: shop.tags,
            category,
            image,
            variants,
        })
    };
    get().map_err(internal)
}

impl Service {
    /// `Storefront::list_families`.
    pub(crate) async fn list_families(
        &self,
        cursor: String,
        limit: i64,
        filter: Option<FamilyFilter>,
        sort: Option<FamilySort>,
    ) -> Result<FamilyPage, Error> {
        let limit = resolve_limit(limit)?;
        let question = Question::new(filter, sort)?;
        if question.is_plain() {
            self.plain_page(&cursor, limit).await
        } else {
            self.answer(&question, &cursor, limit).await
        }
    }

    async fn plain_page(&self, cursor: &str, limit: i64) -> Result<FamilyPage, Error> {
        let after = decode_cursor(cursor)?;
        // Postgres plans a kept statement without its values, which makes this one several times slower.
        let rows = sqlx::query(LIST_SQL)
            .persistent(false)
            .bind(after)
            .bind(limit + 1)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let more = rows.len() as i64 > limit;
        let items = rows
            .iter()
            .take(limit as usize)
            .map(card)
            .collect::<Result<Vec<_>, _>>()?;
        let next_cursor = match (more, items.last()) {
            (true, Some(last)) => last.id.clone(),
            _ => String::new(),
        };
        Ok(FamilyPage { items, next_cursor })
    }

    /// The cards of the families found, in their order; one with nothing left on sale is left out.
    pub(crate) async fn found_page(&self, found: Found) -> Result<FamilyPage, Error> {
        let mut items = Vec::new();
        if !found.ids.is_empty() {
            let rows = sqlx::query(CARDS_SQL)
                .persistent(false)
                .bind(&found.ids)
                .fetch_all(&self.pool)
                .await
                .map_err(internal)?;
            items = rows.iter().map(card).collect::<Result<Vec<_>, _>>()?;
        }
        let order: HashMap<&str, usize> = found.ids.iter().enumerate().map(|(n, id)| (id.as_str(), n)).collect();
        items.sort_by_key(|card| order.get(card.id.as_str()).copied());
        Ok(FamilyPage {
            items,
            next_cursor: found.next_cursor,
        })
    }
}
