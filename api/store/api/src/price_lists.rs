//! The price lists a feeder keeps for the companies that buy in the shop.

use serde::{Deserialize, Serialize};

/// Byte cap on the name of a price list.
pub const MAX_PRICE_LIST_NAME_BYTES: usize = 200;

/// A price list as the feeder names it, with rows of it. `reference` is the feeder's own key of the list,
/// stable across runs. The prices of its rows are in `currency` (ISO 4217).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceListDecl {
    pub reference: String,
    pub name: String,
    pub currency: String,
    pub rows: Vec<PriceRowDecl>,
}

/// The gross price of one piece, in minor units of the list's currency, from `least_quantity` pieces up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceRowDecl {
    pub external_ref: String,
    pub least_quantity: i64,
    pub price: i64,
}

/// The store's answer to a call of a run.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriceRunAnswer {
    Accepted,
    /// The run is over: a newer one began, or this one was finished before these rows came. Nothing changed,
    /// and no later call of this run is accepted.
    Closed,
}

#[cfg(test)]
#[path = "price_lists_tests.rs"]
mod tests;
