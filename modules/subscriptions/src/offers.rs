//! The stored offers. Nobody but this file writes `subscriptions.offers`.

use std::collections::HashMap;

use sqlx::PgPool;
use subscriptionsapi::RHYTHM_MONTHS;

macro_rules! select_offers {
    ($rest:literal) => {
        concat!(
            "SELECT product_id, active, discount_percent, rhythms, version, updated_by, \
                    to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS updated_at \
               FROM subscriptions.offers ",
            $rest
        )
    };
}

/// An offer as it is kept, whether or not anybody is told of it. `version` is what a change of it names.
#[derive(Clone, Debug, PartialEq, sqlx::FromRow)]
pub(crate) struct StoredOffer {
    pub product_id: String,
    pub active: bool,
    pub discount_percent: i64,
    /// Those this version knows, rising.
    pub rhythms: Vec<i64>,
    pub version: i64,
    pub updated_by: String,
    pub updated_at: String,
}

/// What the operator chooses. The rhythms are some of `RHYTHM_MONTHS`, rising.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Terms {
    pub active: bool,
    pub discount_percent: i64,
    pub rhythms: Vec<i64>,
}

/// The ids an offer can have: the database takes no NUL.
fn askable(ids: &[String]) -> Vec<&str> {
    ids.iter().map(String::as_str).filter(|id| !id.contains('\0')).collect()
}

fn known(mut offers: Vec<StoredOffer>) -> Vec<StoredOffer> {
    for offer in &mut offers {
        offer.rhythms.retain(|m| RHYTHM_MONTHS.contains(m));
    }
    offers
}

/// The offers of the named products that are switched on, by product id.
pub(crate) async fn active_offers(pool: &PgPool, ids: &[String]) -> sqlx::Result<Vec<StoredOffer>> {
    let sql = select_offers!("WHERE active AND product_id = ANY($1) ORDER BY product_id");
    sqlx::query_as(sql).bind(askable(ids)).fetch_all(pool).await.map(known)
}

/// The offers of the named products, on or off.
pub(crate) async fn offers_of(pool: &PgPool, ids: &[String]) -> sqlx::Result<HashMap<String, StoredOffer>> {
    let sql = select_offers!("WHERE product_id = ANY($1)");
    let offers = sqlx::query_as(sql)
        .bind(askable(ids))
        .fetch_all(pool)
        .await
        .map(known)?;
    Ok(offers.into_iter().map(|o| (o.product_id.clone(), o)).collect())
}

/// At most `limit` offers by product id, those after `after`.
pub(crate) async fn page_of_offers(pool: &PgPool, after: Option<&str>, limit: usize) -> sqlx::Result<Vec<StoredOffer>> {
    let sql = select_offers!("WHERE $1::text IS NULL OR product_id > $1 ORDER BY product_id LIMIT $2");
    let page = sqlx::query_as(sql).bind(after).bind(limit as i64);
    page.fetch_all(pool).await.map(known)
}

/// Stores the terms when the offer is still at `seen_version`, `None` for a product without one. `false` when
/// somebody else changed it since; nothing is written then.
pub(crate) async fn save_offer(
    pool: &PgPool,
    product_id: &str,
    terms: &Terms,
    seen_version: Option<i64>,
    by: &str,
) -> sqlx::Result<bool> {
    let statement = match seen_version {
        None => {
            "INSERT INTO subscriptions.offers (product_id, active, discount_percent, rhythms, updated_by) \
             SELECT $1, $2, $3, $4, $5 WHERE $6::bigint IS NULL ON CONFLICT (product_id) DO NOTHING"
        }
        Some(_) => {
            "UPDATE subscriptions.offers SET active = $2, discount_percent = $3, rhythms = $4, updated_by = $5, \
             version = version + 1, updated_at = now() WHERE product_id = $1 AND version = $6"
        }
    };
    let written = sqlx::query(statement)
        .bind(product_id)
        .bind(terms.active)
        .bind(terms.discount_percent)
        .bind(&terms.rhythms)
        .bind(by)
        .bind(seen_version)
        .execute(pool)
        .await?;
    Ok(written.rows_affected() == 1)
}
