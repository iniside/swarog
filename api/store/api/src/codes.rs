//! Looking products up by the code a customer knows them by.

use serde::{Deserialize, Serialize};

use crate::{CardAxis, LocalText};

/// Most codes one `Storefront::products_by_code` call names.
pub const MAX_ASKED_CODES: usize = 50;
/// Most products answered for one code.
pub const MAX_PRODUCTS_PER_CODE: usize = 5;

/// What a code of `Storefront::products_by_code` fits. `products` are on sale, at most
/// `MAX_PRODUCTS_PER_CODE`, by source and then by code; `more` tells that others fit too. No products means
/// that nothing on sale has the code, whether or not something ever had it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeMatch {
    pub products: Vec<CodeProduct>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
}

/// A product on sale found by its code. `code` is as the feeder wrote it. `name` and `names` are those of its
/// family; `title` and `titles` are the feed's for the product itself. `price` is the public one, gross, in minor
/// units of `currency`; `available` is 0 for a sold-out product. `vat_rate_bp` is absent when it is not known,
/// and then the product cannot be ordered for a company.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeProduct {
    pub product_id: String,
    pub source: String,
    pub code: String,
    pub family_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub names: LocalText,
    pub title: String,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub titles: LocalText,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub axes: Vec<CardAxis>,
    pub price: i64,
    pub currency: String,
    pub available: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_rate_bp: Option<u32>,
}

#[cfg(test)]
#[path = "codes_tests.rs"]
mod tests;
