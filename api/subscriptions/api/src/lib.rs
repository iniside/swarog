//! `subscriptionsapi` — the subscriptions module's pure, transport-free capability contract: what the shop delivers
//! again and again, at which discount, how a person subscribes ([`Subscribing`]) and manages that ([`Keeping`]). The edge glue
//! lives in `subscriptionsrpc`.

use async_trait::async_trait;
use opsapi::Error;
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

mod keeping;
mod subscribing;

pub use keeping::*;
pub use subscribing::*;

/// The most products one call of `Offers::list_offers` may name.
pub const MAX_ASKED_PRODUCTS: usize = 100;

/// The rhythms an offer can have, in months between two deliveries.
pub const RHYTHM_MONTHS: [i64; 4] = [1, 2, 3, 6];

/// The largest discount of an offer, in percent of the unit price.
pub const MAX_DISCOUNT_PERCENT: i64 = 50;

/// A product that can be subscribed to. `discount_percent` is a whole percentage of its unit price, from 0 to
/// `MAX_DISCOUNT_PERCENT`; `rhythms` are the months between two deliveries to choose from, some of `RHYTHM_MONTHS`,
/// rising and never empty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub product_id: String,
    pub discount_percent: i64,
    pub rhythms: Vec<i64>,
}

/// What every visitor reads about subscribing, signed in or not, and all of them the same.
#[rpc(prefix = "subscriptions")]
#[async_trait]
pub trait Offers: Send + Sync {
    /// The offers of the named products, each once. A product that cannot be subscribed to now is left out, an
    /// unknown and a malformed id included. More than `MAX_ASKED_PRODUCTS` ids are `Status::Invalid`.
    ///
    /// An error is no answer and never means "no offer". It is never `Status::NotFound`: that is a process that does
    /// not know the call yet.
    #[http(verb = "POST", path = "/subscriptions/offers/list", auth = "none", success = 200)]
    #[retry_safe]
    async fn list_offers(&self, product_ids: Vec<String>) -> Result<Vec<Offer>, Error>;
}

#[cfg(test)]
mod tests;
