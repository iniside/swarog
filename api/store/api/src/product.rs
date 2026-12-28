//! A product with its offer and stock, as the storefront shows it and as a feeder declares it.

use serde::{Deserialize, Serialize};

use crate::{AxisValue, Category, ProductGroup, ProductTexts};

/// The source of products the store owns itself (created by the operator in admin).
pub const SOURCE_OWN: &str = "own";

/// Reserved for in-game products; refused as a product source until the in-game plan.
pub const SOURCE_VIRTUAL: &str = "virtual";

/// How a product is fulfilled. On the wire as `"physical"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductKind {
    Physical,
}

/// What a price is paid in. On the wire as `"fiat"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriceSource {
    Fiat,
}

/// A catalog product, keyed `(source, external_ref)`. Store never interprets `source`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Product {
    pub id: String,
    pub source: String,
    pub external_ref: String,
    pub kind: ProductKind,
    pub title: String,
    pub description: String,
}

/// A product's offer. `price` is in minor units of `currency` (ISO 4217). The window bounds
/// are RFC 3339 timestamps; an absent bound is open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub price: i64,
    pub price_source: PriceSource,
    pub currency: String,
    pub available_from: Option<String>,
    pub available_until: Option<String>,
    pub active: bool,
}

/// Units a customer can still buy: level minus live reservations minus committed paid lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockView {
    pub available: i64,
}

/// A price reduction the store can prove. `lowest_price` is the lowest price of the 30 days before
/// the reduction, in minor units of the offer's currency and above the offer's price; a percentage is
/// counted from it. `starts_at` is when the reduction began, an RFC 3339 timestamp.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceReduction {
    pub lowest_price: i64,
    pub starts_at: String,
}

/// A product as the storefront shows it. `reduction` is absent when there is none to announce; it
/// speaks of the offer's price, on sale or not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductView {
    pub product: Product,
    pub offer: Offer,
    pub stock: StockView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduction: Option<PriceReduction>,
}

/// A feeder's declaration of one product and its offer under the feeder's source.
///
/// The fields after `offer` are optional and an absent one clears what an earlier declaration
/// gave: no `group` takes the product out of its family. `axes` need a `group`. Their texts hold
/// no control character, except that `texts.description` may hold newlines and tabs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductDecl {
    pub external_ref: String,
    pub kind: ProductKind,
    pub title: String,
    pub description: String,
    pub offer: Offer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ProductGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub axes: Vec<AxisValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<Category>,
    /// In basis points: 2300 is 23 %.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_rate_bp: Option<u32>,
    #[serde(default, skip_serializing_if = "ProductTexts::is_empty")]
    pub texts: ProductTexts,
}

/// A feeder's stock level for one product. `source_rev` is monotonic per source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockLevel {
    pub external_ref: String,
    pub level: i64,
    pub source_rev: i64,
}

/// One page of products. `next_cursor` is opaque and empty on the last page: a caller pages
/// until it is empty, never on a short page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductPage {
    pub items: Vec<ProductView>,
    pub next_cursor: String,
}
