//! The cards of a listing. The plain one, in id order, is one statement with a row per family, its
//! variants on sale as arrays in product id order. For a question `listing_read` brings the families
//! and their variants, and one statement here adds the rest. What a card shows of a variant and of its
//! family has one definition for both. The cards of products asked by id share the plain one's statement
//! parts, but keep a family with nothing on sale.

use std::collections::HashMap;

use opsapi::Error;
use sqlx::postgres::PgRow;
use sqlx::Row;
use storeapi::{
    AskedFamily, CardAxis, CardImage, CardVariant, Category, FamilyCard, FamilyFilter, FamilyPage, FamilyRating,
    FamilySort, LocalText, PriceReduction, MAX_CARD_PRODUCTS,
};

use crate::card_words::keep_what_fits;
use crate::catalog::{decode_cursor, is_uuid_text, on_sale, resolve_limit};
use crate::delivery::is_goods;
use crate::family_reads::local;
use crate::listing::Question;
use crate::listing_read::{Ask, Found, FoundFamily};
use crate::media_route::path_of;
use crate::prices::current_claim_join;
use crate::ratings::{rating, review_sums};
use crate::service::{internal, Service};
use crate::shop_texts::{self, shop_texts_columns, shop_texts_join, shown_name};
use crate::{bulk_available, bulk_stock_join};

/// The column `$column` of `s` over a family's variants on sale that pass `$and`, in product id order;
/// NULL when there is none. Ids are lower-case uuids, which `"C"` orders as the database's own
/// collation does, only faster.
macro_rules! per_variant {
    ($column:literal, $and:literal) => {
        concat!(
            "array_agg(s.",
            $column,
            " ORDER BY s.product_id COLLATE \"C\") FILTER (WHERE s.on_sale",
            $and,
            ")"
        )
    };
    ($column:literal) => {
        concat!("COALESCE(", per_variant!($column, ""), ", '{}')")
    };
}

/// One row per product of `$from`, which names `store.products p`, with what its variant shows on a
/// card and whether it is on sale. Every listing takes its variants from here.
///
/// `OFFSET 0` keeps `on_sale` out of the joins: after a large import Postgres expects almost no
/// product to be on sale until the tables are analyzed, and would join them row by row.
macro_rules! variant_rows {
    ($family:literal, $axes:literal, $from:literal, $more:literal, $joins:expr) => {
        concat!(
            "SELECT ",
            $family,
            " AS id, p.id AS product_id, p.source, p.external_ref, p.title, pd.title_pl, pd.title_en, ",
            $axes,
            "::text AS axes, o.price, o.currency, GREATEST(",
            bulk_available!(),
            ", 0) AS available, pd.vat_rate_bp, pd.category_id, pc.lowest_price, \
             to_char(pc.starts_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS reduced_at, \
             g.product_id IS NOT NULL AS pictured, ",
            $more,
            on_sale!(),
            " AS on_sale FROM ",
            $from,
            " JOIN store.offers o ON o.product_id = p.id ",
            current_claim_join!(),
            "LEFT JOIN store.product_details pd ON pd.product_id = p.id \
             LEFT JOIN (SELECT DISTINCT product_id FROM store.product_media WHERE kind = 'image') g \
               ON g.product_id = p.id ",
            $joins,
            bulk_stock_join!(),
            "OFFSET 0"
        )
    };
}
pub(crate) use variant_rows;

/// What a card shows beside its variants, for the ids in `page k (id, whole)` that have a row in
/// `v (id, source, title, category_id, pictured)`; `$variants` are further columns of `v`, `$more` of `k`.
macro_rules! family_select {
    ($variants:literal $(, $more:literal)?) => {
        concat!(
            "SELECT k.id AS family_id, COALESCE(f.source, v.source) AS family_source, \
                    COALESCE(f.name, v.title) AS family_name, ",
            shown_name!("pl"),
            " AS shown_name_pl, ",
            shown_name!("en"),
            " AS shown_name_en, ",
            shop_texts_columns!(),
            ", c.reference AS category, c.name_pl AS category_pl, c.name_en AS category_en, \
               i.sha256, i.alt_pl, i.alt_en",
            $variants,
            $($more,)?
            " FROM page k \
               JOIN v ON v.id = k.id \
               LEFT JOIN store.families f ON f.id = k.id \
               LEFT JOIN store.product_details d ON d.product_id = k.id \
               LEFT JOIN store.categories c ON c.id = v.category_id ",
            shop_texts_join!(),
            "LEFT JOIN LATERAL ( \
               SELECT pm.sha256, pm.alt_pl, pm.alt_en FROM store.product_media pm \
                WHERE pm.product_id = v.pictured AND pm.kind = 'image' ORDER BY pm.position LIMIT 1 \
             ) i ON true "
        )
    };
}

/// Whether the family `$id` has a member on sale.
macro_rules! group_sells {
    ($id:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM store.family_members gm \
                       JOIN store.products p ON p.id = gm.product_id \
                       JOIN store.offers o ON o.product_id = p.id \
                      WHERE gm.family_id = ",
            $id,
            " AND ",
            on_sale!(),
            ")"
        )
    };
}

/// Whether the product `p` with the offer `o` is on sale and in no family.
macro_rules! sells_alone {
    () => {
        concat!(
            on_sale!(),
            " AND NOT EXISTS (SELECT 1 FROM store.family_members gm WHERE gm.product_id = p.id)"
        )
    };
}

/// The families of `page k (id, whole)` with their variants on sale: `member`, `v` and `rated`, which
/// [`card_select`] reads. `$products` narrows the products `s` that make a row of `v`.
macro_rules! card_parts {
    ($products:literal) => {
        concat!(
            "member AS NOT MATERIALIZED ( \
               SELECT k.id, m.product_id, m.axes FROM page k JOIN store.family_members m ON m.family_id = k.id \
               UNION ALL \
               SELECT k.id, k.id, NULL FROM page k \
                WHERE NOT EXISTS (SELECT 1 FROM store.family_members gm WHERE gm.product_id = k.id) \
             ), v AS ( \
               SELECT s.id, min(s.source) AS source, min(s.title) AS title, ",
            per_variant!("product_id"),
            " AS product_ids, ",
            per_variant!("external_ref"),
            " AS codes, ",
            per_variant!("title"),
            " AS titles, ",
            per_variant!("title_pl"),
            " AS titles_pl, ",
            per_variant!("title_en"),
            " AS titles_en, ",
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
            per_variant!("category_id", " AND s.category_id IS NOT NULL"),
            ")[1] AS category_id, (",
            per_variant!("product_id", " AND s.pictured"),
            ")[1] AS pictured FROM (",
            variant_rows!(
                "x.id",
                "x.axes",
                "member x JOIN store.products p ON p.id = x.product_id",
                "",
                ""
            ),
            ") s ",
            $products,
            "GROUP BY s.id \
             ), rated AS ( \
               SELECT x.id, ",
            review_sums!(),
            " FROM member x JOIN store.review_totals t ON t.product_id = x.product_id GROUP BY x.id \
             ) "
        )
    };
}

/// What [`listed_card`] reads, over [`card_parts`], and `$more` columns of `k`.
macro_rules! card_select {
    ($more:literal) => {
        concat!(
            family_select!(
                ", v.product_ids, v.codes, v.titles, v.titles_pl, v.titles_en, v.axes, v.prices, \
                 v.currencies, v.available, v.vat_rates_bp, v.lowest_prices, v.reduced_at, rated.review_count, rated.review_stars",
                $more
            ),
            "LEFT JOIN rated ON rated.id = k.id ORDER BY k.id"
        )
    };
}

/// The plain listing. An id with nothing on sale is no row, and neither is a product that is in a family.
const LIST_SQL: &str = concat!(
    "WITH page AS ( \
       SELECT id, false AS whole FROM ( \
         (SELECT g.id FROM store.families g \
           WHERE ($1::text IS NULL OR g.id > $1) AND ",
    group_sells!("g.id"),
    " ORDER BY g.id LIMIT $2) \
         UNION ALL \
         (SELECT p.id FROM store.products p JOIN store.offers o ON o.product_id = p.id \
           WHERE ($1::text IS NULL OR p.id > $1) AND ",
    sells_alone!(),
    " ORDER BY p.id LIMIT $2) \
       ) u ORDER BY id LIMIT $2 \
     ), ",
    card_parts!("WHERE s.on_sale "),
    card_select!("")
);

/// The families of the products `$1`, with something on sale or nothing.
const ASKED_SQL: &str = concat!(
    "WITH page AS ( \
       SELECT COALESCE(m.family_id, p.id) AS id, false AS whole, \
              array_agg(p.id ORDER BY p.id COLLATE \"C\") AS asked_ids \
         FROM store.products p LEFT JOIN store.family_members m ON m.product_id = p.id \
        WHERE p.id = ANY ($1) AND ",
    is_goods!(),
    " GROUP BY 1 \
     ), ",
    card_parts!(""),
    card_select!(", k.asked_ids")
);

/// The families a question found, over what the first read says of them. One with nothing on sale any
/// more, or a product that has joined a family, is no row.
const FOUND_SQL: &str = concat!(
    "WITH v AS ( \
       SELECT * FROM unnest($1::text[], $2::text[], $3::text[], $4::text[], $5::text[]) \
                  AS u(id, source, title, category_id, pictured) \
     ), page AS (SELECT v.id, false AS whole FROM v) ",
    family_select!(""),
    "WHERE ",
    group_sells!("k.id"),
    " OR EXISTS (SELECT 1 FROM store.products p JOIN store.offers o ON o.product_id = p.id \
                  WHERE p.id = k.id AND ",
    sells_alone!(),
    ")"
);

pub(crate) fn card_axes(json: Option<String>) -> Result<Vec<CardAxis>, Error> {
    json.map_or(Ok(Vec::new()), |json| serde_json::from_str(&json).map_err(internal))
}

pub(crate) fn rate_bp(stored: Option<i32>) -> Result<Option<u32>, Error> {
    stored.map(u32::try_from).transpose().map_err(internal)
}

/// What a listing reads of one variant.
pub(crate) struct VariantRow {
    pub(crate) product_id: String,
    pub(crate) code: String,
    pub(crate) title: String,
    pub(crate) titles: LocalText,
    pub(crate) axes: Option<String>,
    pub(crate) price: i64,
    pub(crate) currency: String,
    pub(crate) available: i64,
    pub(crate) vat_rate_bp: Option<i32>,
    pub(crate) lowest_price: Option<i64>,
    pub(crate) reduced_at: Option<String>,
}

impl VariantRow {
    pub(crate) fn into_variant(self) -> Result<CardVariant, Error> {
        Ok(CardVariant {
            product_id: self.product_id,
            code: Some(self.code),
            title: Some(self.title),
            titles: self.titles,
            axes: card_axes(self.axes)?,
            price: self.price,
            currency: self.currency,
            available: self.available,
            vat_rate_bp: rate_bp(self.vat_rate_bp)?,
            reduction: match (self.lowest_price, self.reduced_at) {
                (Some(lowest_price), Some(starts_at)) => Some(PriceReduction {
                    lowest_price,
                    starts_at,
                }),
                _ => None,
            },
            filtered_out: false,
        })
    }
}

fn variants(row: &PgRow) -> Result<Vec<CardVariant>, Error> {
    type Words = (Vec<String>, Vec<String>, Vec<Option<String>>, Vec<Option<String>>);
    let words = || -> Result<Words, sqlx::Error> {
        Ok((
            row.try_get("codes")?,
            row.try_get("titles")?,
            row.try_get("titles_pl")?,
            row.try_get("titles_en")?,
        ))
    };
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
    let (codes, titles, titles_pl, titles_en) = words().map_err(internal)?;
    let words = codes.into_iter().zip(titles).zip(
        titles_pl
            .into_iter()
            .zip(titles_en)
            .map(|(pl, en)| LocalText { pl, en }),
    );
    let columns = ids
        .into_iter()
        .zip(words)
        .zip(axes)
        .zip(prices.into_iter().zip(currencies).zip(available))
        .zip(vat_rates.into_iter().zip(lowest_prices.into_iter().zip(reduced_at)));
    columns
        .map(
            |(
                (((product_id, ((code, title), titles)), axes), ((price, currency), available)),
                (vat_rate_bp, reduced),
            )| {
                let (lowest_price, reduced_at) = reduced;
                let row = VariantRow {
                    product_id,
                    code,
                    title,
                    titles,
                    axes,
                    price,
                    currency,
                    available,
                    vat_rate_bp,
                    lowest_price,
                    reduced_at,
                };
                row.into_variant()
            },
        )
        .collect()
}

fn card(row: &PgRow, variants: Vec<CardVariant>, rating: Option<FamilyRating>) -> Result<FamilyCard, Error> {
    let shop = shop_texts::from_row(row, "shown_name_pl", "shown_name_en")?;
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
            rating,
            variants,
        })
    };
    get().map_err(internal)
}

/// The card of a row of [`card_select`].
fn listed_card(row: &PgRow) -> Result<FamilyCard, Error> {
    let sums = || Ok((row.try_get("review_count")?, row.try_get("review_stars")?));
    let (count, stars) = sums().map_err(internal::<sqlx::Error>)?;
    card(row, variants(row)?, rating(count, stars))
}

impl Service {
    /// `Storefront::family_cards`.
    pub(crate) async fn family_cards(&self, mut product_ids: Vec<String>) -> Result<Vec<AskedFamily>, Error> {
        if product_ids.len() > MAX_CARD_PRODUCTS {
            return Err(Error::invalid(format!("at most {MAX_CARD_PRODUCTS} products per call")));
        }
        product_ids.retain(|id| is_uuid_text(id));
        if product_ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(ASKED_SQL)
            .persistent(false)
            .bind(product_ids)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let asked = rows.iter().map(|row| {
            Ok(AskedFamily {
                product_ids: row.try_get("asked_ids").map_err(internal)?,
                card: listed_card(row)?,
            })
        });
        let mut asked = asked.collect::<Result<Vec<_>, Error>>()?;
        keep_what_fits(asked.iter_mut().map(|a| &mut a.card));
        Ok(asked)
    }

    /// `Storefront::list_families`.
    pub(crate) async fn list_families(
        &self,
        cursor: String,
        limit: i64,
        filter: Option<FamilyFilter>,
        sort: Option<FamilySort>,
        query: Option<String>,
        facets: Option<bool>,
    ) -> Result<FamilyPage, Error> {
        let limit = resolve_limit(limit)?;
        let facets = facets.unwrap_or(false);
        let question = Question::new(filter, sort, query.as_deref())?;
        if question.is_plain() && !facets {
            return self.plain_page(&cursor, limit).await;
        }
        let after = question.decode(&cursor)?;
        self.answer(Ask {
            question,
            query,
            after,
            limit: limit as usize,
            facets,
        })
        .await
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
        let mut items = rows
            .iter()
            .take(limit as usize)
            .map(listed_card)
            .collect::<Result<Vec<_>, _>>()?;
        keep_what_fits(items.iter_mut());
        let next_cursor = match (more, items.last()) {
            (true, Some(last)) => last.id.clone(),
            _ => String::new(),
        };
        Ok(FamilyPage {
            items,
            next_cursor,
            facets: None,
            suggestion: None,
        })
    }

    /// The answer with the cards of the families found, in their order.
    pub(crate) async fn found_page(&self, found: Found) -> Result<FamilyPage, Error> {
        let mut items = Vec::with_capacity(found.families.len());
        if !found.families.is_empty() {
            let column =
                |of: fn(&FoundFamily) -> Option<&str>| -> Vec<Option<&str>> { found.families.iter().map(of).collect() };
            let rows = sqlx::query(FOUND_SQL)
                .persistent(false)
                .bind(column(|f| Some(&f.id)))
                .bind(column(|f| Some(&f.source)))
                .bind(column(|f| Some(&f.title)))
                .bind(column(|f| f.category_id.as_deref()))
                .bind(column(|f| f.pictured.as_deref()))
                .fetch_all(&self.pool)
                .await
                .map_err(internal)?;
            let mut by_id = HashMap::with_capacity(rows.len());
            for row in &rows {
                by_id.insert(row.try_get::<&str, _>("family_id").map_err(internal)?, row);
            }
            for family in found.families {
                if let Some(row) = by_id.get(family.id.as_str()) {
                    items.push(card(row, family.variants, family.rating)?);
                }
            }
            keep_what_fits(items.iter_mut());
        }
        Ok(FamilyPage {
            items,
            next_cursor: found.next_cursor,
            facets: found.facets,
            suggestion: found.suggestion,
        })
    }
}

#[cfg(test)]
#[path = "asked_cards_tests.rs"]
mod tests;
