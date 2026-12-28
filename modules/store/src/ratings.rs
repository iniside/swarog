//! The stars a listing shows. `store` keeps the newest totals `opinions` sent of each product and adds
//! them up per family when it reads, over all its products, off sale or not: the set
//! `Orders::family_product_ids` answers, which the product page counts by.

use opinionsevents::TotalsChanged;
use sqlx::PgConnection;
use storeapi::FamilyRating;

/// `Genesis`, with a topic that is kept forever: a store that starts to listen later still gets every total.
pub(crate) const TOTALS_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "store.opinions-totals-changed.v1",
    start: bus::StartPosition::Genesis,
};

/// No foreign key: the totals can arrive before the product. A row stays at zero reviews, since its
/// `revision` keeps an older event out.
pub(crate) const REVIEW_TOTALS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.review_totals (
	product_id text   CONSTRAINT review_totals_pkey PRIMARY KEY,
	revision   bigint NOT NULL,
	stars_1    bigint NOT NULL,
	stars_2    bigint NOT NULL,
	stars_3    bigint NOT NULL,
	stars_4    bigint NOT NULL,
	stars_5    bigint NOT NULL
);
"#;

const KEEP_SQL: &str = "\
INSERT INTO store.review_totals AS t (product_id, revision, stars_1, stars_2, stars_3, stars_4, stars_5) \
VALUES ($1, $2, $3, $4, $5, $6, $7) \
ON CONFLICT (product_id) DO UPDATE \
   SET revision = EXCLUDED.revision, stars_1 = EXCLUDED.stars_1, stars_2 = EXCLUDED.stars_2, \
       stars_3 = EXCLUDED.stars_3, stars_4 = EXCLUDED.stars_4, stars_5 = EXCLUDED.stars_5 \
 WHERE t.revision < EXCLUDED.revision";

/// The reviews and the sum of their stars over a group of rows of `store.review_totals t`.
macro_rules! review_sums {
    () => {
        "sum(t.stars_1 + t.stars_2 + t.stars_3 + t.stars_4 + t.stars_5)::bigint AS review_count, \
         sum(t.stars_1 + 2 * t.stars_2 + 3 * t.stars_3 + 4 * t.stars_4 + 5 * t.stars_5)::bigint AS review_stars"
    };
}
pub(crate) use review_sums;

pub(crate) async fn keep_newest(conn: &mut PgConnection, totals: &TotalsChanged) -> Result<(), bus::Error> {
    sqlx::query(KEEP_SQL)
        .bind(&totals.product_id)
        .bind(totals.revision)
        .bind(totals.stars_1)
        .bind(totals.stars_2)
        .bind(totals.stars_3)
        .bind(totals.stars_4)
        .bind(totals.stars_5)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

/// The rating of the [`review_sums`] of a family, rounded as `opinions` rounds that of the product page;
/// none without a review.
pub(crate) fn rating(count: Option<i64>, stars: Option<i64>) -> Option<FamilyRating> {
    let (count, stars) = (count?, stars?);
    (count > 0).then(|| FamilyRating {
        count,
        average_hundredths: (stars * 100 + count / 2) / count,
    })
}

#[cfg(test)]
#[path = "ratings_tests.rs"]
pub(crate) mod tests;
