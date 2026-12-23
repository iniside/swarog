//! The user's writes of their own list: adding a product, removing one, importing a list kept elsewhere.
//! The families are asked of `store` before the user's lock is taken.

use std::collections::{HashMap, HashSet};

use futures::future::{try_join, try_join_all};
use opsapi::{Error, Identity};
use storeapi::MAX_CARD_PRODUCTS;
use wishesapi::{ImportAnswer, Wish, MAX_IMPORT_PRODUCTS, MAX_WISHES};

use crate::service::{caller, internal, product_key, Service};

const ADD_SQL: &str = "\
SELECT o_outcome, o_product, to_char(o_added_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') \
  FROM wishes.add_item($1, $2, $3, $4)";

const IMPORT_SQL: &str = "SELECT o_purged, o_unasked, o_did_not_fit FROM wishes.import_items($1, $2, $3, $4, $5)";

/// An import starts over when the list holds products it did not ask `store` about. One start over is
/// usual; more take another device adding between two of them.
const IMPORT_ROUNDS: usize = 4;

fn no_product() -> Error {
    Error::not_found("no such product")
}

fn account_deleted() -> Error {
    Error::forbidden("this account was deleted")
}

fn try_again() -> Error {
    Error::unavailable("the list could not be changed now, try again in a moment")
}

/// Every error of `store` is one to try again: a `NotFound` comes from one too old to know the read.
fn store_is_away(e: Error) -> Error {
    tracing::warn!(error = %e, "wishes: store did not tell the family of a product");
    try_again()
}

impl Service {
    /// Every product of the family, itself included, also one that is not sold as goods; empty for a
    /// product `store` does not know.
    async fn family_of(&self, product_id: &str) -> Result<Vec<String>, Error> {
        self.orders()?
            .family_product_ids(product_id.to_owned())
            .await
            .map_err(store_is_away)
    }

    /// The family id of each product `store` knows as goods, which a delivery method is not.
    async fn families_of(&self, product_ids: &[String]) -> Result<HashMap<String, String>, Error> {
        let storefront = self.storefront()?;
        let asked = product_ids
            .chunks(MAX_CARD_PRODUCTS)
            .map(|chunk| storefront.family_cards(chunk.to_vec()));
        let answers = try_join_all(asked).await.map_err(store_is_away)?;
        let mut families = HashMap::new();
        for family in answers.into_iter().flatten() {
            for product_id in family.product_ids {
                families.insert(product_id, family.card.id.clone());
            }
        }
        Ok(families)
    }

    pub(crate) async fn add(&self, identity: &Identity, product_id: &str) -> Result<Wish, Error> {
        let user = caller(identity, "adding a wish")?;
        let product_id = product_key(product_id).ok_or_else(no_product)?;
        let asked = [product_id.clone()];
        let (family, goods) = try_join(self.family_of(&product_id), self.families_of(&asked)).await?;
        if family.is_empty() || !goods.contains_key(&product_id) {
            return Err(no_product());
        }
        let row: (String, Option<String>, Option<String>) = sqlx::query_as(ADD_SQL)
            .bind(user)
            .bind(&product_id)
            .bind(family)
            .bind(MAX_WISHES as i64)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match row {
            (outcome, Some(product_id), Some(added_at)) if outcome == "kept" => Ok(Wish { product_id, added_at }),
            (outcome, ..) if outcome == "full" => Err(Error::conflict(format!(
                "the list is full: it holds at most {MAX_WISHES} products"
            ))),
            (outcome, ..) if outcome == "purged" => Err(account_deleted()),
            other => Err(internal(format!("unknown answer {other:?} of add_item"))),
        }
    }

    pub(crate) async fn remove(&self, identity: &Identity, product_id: &str) -> Result<(), Error> {
        let user = caller(identity, "removing a wish")?;
        let Some(product_id) = product_key(product_id) else {
            return Ok(());
        };
        let mut products = self.family_of(&product_id).await?;
        products.push(product_id);
        sqlx::query("SELECT wishes.remove_items($1, $2)")
            .bind(user)
            .bind(products)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    pub(crate) async fn import(&self, identity: &Identity, product_ids: Vec<String>) -> Result<ImportAnswer, Error> {
        let user = caller(identity, "importing a list")?;
        if product_ids.len() > MAX_IMPORT_PRODUCTS {
            return Err(Error::invalid(format!(
                "at most {MAX_IMPORT_PRODUCTS} products per call"
            )));
        }
        let mut seen = HashSet::new();
        let asked: Vec<String> = product_ids
            .iter()
            .filter_map(|id| product_key(id))
            .filter(|id| seen.insert(id.clone()))
            .collect();
        let mut families = self.families_of(&asked).await?;
        let is_known = |id: &String| product_key(id).is_some_and(|key| families.contains_key(&key));
        let unknown = product_ids.iter().filter(|id| !is_known(id)).cloned().collect();
        let products: Vec<String> = asked.into_iter().filter(|id| families.contains_key(id)).collect();
        if products.is_empty() {
            return Ok(ImportAnswer {
                did_not_fit: Vec::new(),
                unknown,
            });
        }
        for _ in 0..IMPORT_ROUNDS {
            let (known, family): (Vec<&String>, Vec<&String>) = families.iter().unzip();
            let (purged, unasked, did_not_fit): (bool, Vec<String>, Vec<String>) = sqlx::query_as(IMPORT_SQL)
                .bind(user)
                .bind(&products)
                .bind(known)
                .bind(family)
                .bind(MAX_WISHES as i64)
                .fetch_one(&self.pool)
                .await
                .map_err(internal)?;
            if purged {
                return Err(account_deleted());
            }
            if unasked.is_empty() {
                return Ok(ImportAnswer { did_not_fit, unknown });
            }
            let mut found = self.families_of(&unasked).await?;
            for id in unasked {
                let family = found.remove(&id).unwrap_or_else(|| id.clone());
                families.insert(id, family);
            }
        }
        tracing::warn!("wishes: the list changed during every round of an import");
        Err(try_again())
    }
}

#[cfg(test)]
#[path = "keep_tests.rs"]
mod tests;
