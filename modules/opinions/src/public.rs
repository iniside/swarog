//! What visitors read: the public reviews of a product's family and their totals. A review is public when
//! it has a published version, is not hidden and its author is not deleted. The deleted one's reviews are
//! left out here from the tombstone on, before the sweep takes them.

use opinionsapi::{
    PublicReview, ReviewPage, ReviewSort, ReviewTotals, DEFAULT_REVIEW_PAGE_LIMIT, MAX_REVIEW_CURSOR_BYTES,
    MAX_REVIEW_PAGE_LIMIT,
};
use opsapi::Error;
use sqlx::postgres::PgRow;
use sqlx::Row;

use crate::service::{internal, is_uuid_text, product_key, Service};

const _: () = assert!(MAX_REVIEW_PAGE_LIMIT as usize <= storeapi::MAX_CART_LINES);

/// `$1` the products, `$2` what a star weighs in the order, `$3` to `$5` the place of the last review
/// shown, NULL on the first page, `$6` the rows to read. One row with the totals comes back even without
/// a review. The place is a value and not a row, so the walk goes on when its review is hidden.
const PAGE_SQL: &str = "\
WITH public AS MATERIALIZED ( \
  SELECT r.id, v.version, v.stars, v.stars * $2::bigint AS rank, \
         (extract(epoch FROM v.sent_at) * 1000000)::bigint AS at \
    FROM opinions.reviews r \
    JOIN opinions.review_versions v ON v.review_id = r.id AND v.state = 'published' \
   WHERE r.product_id = ANY ($1) AND r.hidden_at IS NULL \
     AND NOT EXISTS (SELECT 1 FROM opinions.purged_users u WHERE u.user_id = r.user_id) \
), totals AS ( \
  SELECT count(*) FILTER (WHERE stars = 1) AS stars_1, count(*) FILTER (WHERE stars = 2) AS stars_2, \
         count(*) FILTER (WHERE stars = 3) AS stars_3, count(*) FILTER (WHERE stars = 4) AS stars_4, \
         count(*) FILTER (WHERE stars = 5) AS stars_5 \
    FROM public \
), page AS ( \
  SELECT p.id, p.version, p.rank, p.at FROM public p \
   WHERE $3::bigint IS NULL OR p.rank > $3 OR (p.rank = $3 AND (p.at, p.id) < ($4::bigint, $5::text)) \
   ORDER BY p.rank, p.at DESC, p.id DESC LIMIT $6 \
) \
SELECT t.stars_1, t.stars_2, t.stars_3, t.stars_4, t.stars_5, i.* \
  FROM totals t \
  LEFT JOIN ( \
    SELECT p.id, p.rank, p.at, r.product_id, r.verified, v.stars::bigint AS stars, v.body, v.signature, v.language, \
           to_char(v.sent_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS sent_at, a.body AS reply \
      FROM page p \
      JOIN opinions.reviews r ON r.id = p.id \
      JOIN opinions.review_versions v ON v.review_id = p.id AND v.version = p.version \
      LEFT JOIN opinions.replies a ON a.review_id = p.id \
  ) i ON true \
 ORDER BY i.rank, i.at DESC, i.id DESC";

/// Where a review stands in the order: `rank` first, then the newest, then the id.
#[derive(Debug, PartialEq, Eq)]
struct Place {
    rank: i64,
    at: i64,
    id: String,
}

fn letter(sort: ReviewSort) -> &'static str {
    match sort {
        ReviewSort::Newest => "n",
        ReviewSort::Highest => "h",
        ReviewSort::Lowest => "l",
    }
}

fn star_weight(sort: ReviewSort) -> i64 {
    match sort {
        ReviewSort::Newest => 0,
        ReviewSort::Highest => -1,
        ReviewSort::Lowest => 1,
    }
}

fn encode(sort: ReviewSort, place: &Place) -> String {
    format!("{}.{}.{}.{}", letter(sort), place.rank, place.at, place.id)
}

fn decode(sort: ReviewSort, cursor: &str) -> Result<Option<Place>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    let place = || {
        if cursor.len() > MAX_REVIEW_CURSOR_BYTES {
            return None;
        }
        let parts: Vec<&str> = cursor.split('.').collect();
        let [of, rank, at, id] = parts[..] else { return None };
        if of != letter(sort) || !is_uuid_text(id) {
            return None;
        }
        Some(Place {
            rank: rank.parse().ok()?,
            at: at.parse().ok()?,
            id: id.to_owned(),
        })
    };
    place()
        .map(Some)
        .ok_or_else(|| Error::invalid("malformed cursor, or one of another order"))
}

fn page_limit(limit: i64) -> Result<i64, Error> {
    match limit {
        i64::MIN..=-1 => Err(Error::invalid("limit must not be negative")),
        0 => Ok(DEFAULT_REVIEW_PAGE_LIMIT),
        _ => Ok(limit.min(MAX_REVIEW_PAGE_LIMIT)),
    }
}

/// Every error of `store` here is one to try again: a `NotFound` comes from one too old to know the read.
fn store_is_away(e: Error) -> Error {
    tracing::warn!(error = %e, "opinions: store did not tell the family of a product");
    Error::unavailable("the reviews cannot be read now, try again in a moment")
}

fn no_product() -> Error {
    Error::not_found("no such product")
}

impl Service {
    pub(crate) async fn public_reviews(
        &self,
        product_id: String,
        sort: ReviewSort,
        cursor: &str,
        limit: i64,
    ) -> Result<ReviewPage, Error> {
        let after = decode(sort, cursor)?;
        let limit = page_limit(limit)?;
        let asked = product_key(&product_id).ok_or_else(no_product)?;
        let family = self
            .orders()?
            .family_product_ids(asked.clone())
            .await
            .map_err(store_is_away)?;
        if family.is_empty() {
            return Err(no_product());
        }
        let mut rows = sqlx::query(PAGE_SQL)
            .bind(&family)
            .bind(star_weight(sort))
            .bind(after.as_ref().map(|p| p.rank))
            .bind(after.as_ref().map(|p| p.at))
            .bind(after.as_ref().map(|p| p.id.as_str()))
            .bind(limit + 1)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let totals = totals(rows.first().ok_or_else(|| internal("the totals gave no row"))?).map_err(internal)?;
        let more = rows.len() as i64 > limit;
        rows.truncate(limit as usize);
        let mut items = Vec::with_capacity(rows.len());
        let mut last = None;
        for row in &rows {
            if let Some((place, review)) = review(row).map_err(internal)? {
                last = Some(place);
                items.push(review);
            }
        }
        self.name_only_known_variants(&asked, &mut items).await?;
        Ok(ReviewPage {
            totals,
            items,
            next_cursor: match last {
                Some(place) if more => encode(sort, &place),
                _ => String::new(),
            },
        })
    }

    /// Takes away the product of a review whose variant is not on sale, save for the product asked about:
    /// the shop's pages show no such variant.
    async fn name_only_known_variants(&self, asked: &str, items: &mut [PublicReview]) -> Result<(), Error> {
        let mut others: Vec<String> = items
            .iter()
            .filter_map(|i| i.product_id.clone())
            .filter(|id| id != asked)
            .collect();
        others.sort();
        others.dedup();
        if others.is_empty() {
            return Ok(());
        }
        let on_sale: Vec<String> = self
            .storefront()?
            .check_products(others)
            .await
            .map_err(store_is_away)?
            .into_iter()
            .filter(|p| p.on_sale)
            .map(|p| p.product_id)
            .collect();
        for item in items {
            item.product_id = item.product_id.take().filter(|id| id == asked || on_sale.contains(id));
        }
        Ok(())
    }
}

fn totals(row: &PgRow) -> Result<ReviewTotals, sqlx::Error> {
    let stars: [i64; 5] = [
        row.try_get("stars_1")?,
        row.try_get("stars_2")?,
        row.try_get("stars_3")?,
        row.try_get("stars_4")?,
        row.try_get("stars_5")?,
    ];
    let count: i64 = stars.iter().sum();
    let sum: i64 = stars.iter().zip(1..).map(|(n, star)| n * star).sum();
    let [stars_1, stars_2, stars_3, stars_4, stars_5] = stars;
    Ok(ReviewTotals {
        count,
        average_hundredths: (count > 0).then(|| (sum * 100 + count / 2) / count),
        stars_1,
        stars_2,
        stars_3,
        stars_4,
        stars_5,
    })
}

/// `None` for the row that holds the totals alone.
fn review(row: &PgRow) -> Result<Option<(Place, PublicReview)>, sqlx::Error> {
    let Some(id) = row.try_get::<Option<String>, _>("id")? else {
        return Ok(None);
    };
    let place = Place {
        rank: row.try_get("rank")?,
        at: row.try_get("at")?,
        id: id.clone(),
    };
    let review = PublicReview {
        id,
        product_id: row.try_get("product_id")?,
        stars: row.try_get("stars")?,
        text: row.try_get("body")?,
        signature: row.try_get("signature")?,
        language: row.try_get("language")?,
        sent_at: row.try_get("sent_at")?,
        verified: row.try_get("verified")?,
        reply: row.try_get("reply")?,
    };
    Ok(Some((place, review)))
}

#[cfg(test)]
#[path = "public_tests.rs"]
mod tests;
