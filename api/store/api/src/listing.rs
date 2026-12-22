//! What a caller may ask of the family listing beside a page: the filters and the order.

use serde::{Deserialize, Serialize};

/// Most values one `FamilyFilter` names: its categories and the values of all its axes together.
pub const MAX_FILTER_VALUES: usize = 100;

/// Which families a listing shows. Every field is optional and the default filter lets all through.
///
/// `currency`, `price_min`, `price_max`, `in_stock` and `axes` are tested on one variant: a family
/// is shown when a single variant on sale satisfies all of them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyFilter {
    /// The card's category is one of these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<CategoryKey>,
    /// An ISO 4217 code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// The lowest price allowed, in minor units of `currency`, which a price bound needs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_min: Option<i64>,
    /// The highest price allowed, in minor units of `currency`, which a price bound needs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_max: Option<i64>,
    #[serde(default)]
    pub in_stock: bool,
    /// The variant has one of the values on every axis named here; entries of one axis add up to one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub axes: Vec<AxisFilter>,
}

/// A category as a card names it: `FamilyCard::source` with the `reference` of its category.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryKey {
    pub source: String,
    pub reference: String,
}

/// The values of one axis that a variant may have, at least one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxisFilter {
    pub axis: String,
    pub values: Vec<String>,
}

/// The order of a listing by price. On the wire as `"price_asc"` and `"price_desc"`.
///
/// Amounts of two currencies are never compared: families go by currency code first, in either
/// order, and one with several stands once. Only its variants that match the filter count, and of
/// those only the ones in stock unless all are sold out: the family stands under the first
/// currency they have, by their lowest price in it. Families of one price go by id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FamilySort {
    PriceAsc,
    PriceDesc,
}
