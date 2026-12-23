//! What a caller may ask of the family listing beside a page: the filters, the order, words and facets.

use serde::{Deserialize, Serialize};

use crate::LocalText;

/// Most values one `FamilyFilter` names: its categories and the values of all its axes together.
pub const MAX_FILTER_VALUES: usize = 100;
/// Longest text a listing is searched for.
pub const MAX_QUERY_BYTES: usize = 200;
/// Most words of that text.
pub const MAX_QUERY_WORDS: usize = 10;
/// Most entries in each list of a `FamilyFacets`: categories, values of all axes together, currencies.
pub const MAX_FACET_VALUES: usize = 200;
/// The most stars a review gives.
pub const MAX_STARS: i64 = 5;
/// Most different words of the shop a suggestion is chosen from.
pub const MAX_SUGGESTION_CANDIDATES: usize = 20_000;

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
    /// The family's `FamilyRating::average_hundredths` is at least this many whole stars, `1..=MAX_STARS`.
    /// A family without a review is left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stars_min: Option<i64>,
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

/// The order of a listing. On the wire as `"price_asc"`, `"price_desc"` and `"rating"`.
///
/// `Rating` puts the highest average first, of those the one with the most reviews; families
/// without a review come last. Equal ones go by id.
///
/// The other two go by price. Amounts of two currencies are never compared: families go by currency code first, in either
/// order, and one with several stands once. Only its variants that match the filter count, and of
/// those only the ones in stock unless all are sold out: the family stands under the first
/// currency they have, by their lowest price in it. Families of one price go by id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FamilySort {
    PriceAsc,
    PriceDesc,
    Rating,
}

/// How many families each filter would leave, as if chosen in place of what is chosen of its own kind
/// now: a facet ignores its own filter and respects the others and the query. Counts are families,
/// never variants, and only of variants on sale; what no family has is left out. A list over
/// `MAX_FACET_VALUES` keeps the entries the filter names, then those of the most families.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyFacets {
    /// The families the whole listing holds.
    pub total: i64,
    /// Most families first.
    pub categories: Vec<CategoryFacet>,
    /// By axis. Each ignores the filter of its own axis only.
    pub axes: Vec<AxisFacet>,
    /// By currency code. Ignores the currency and both price bounds of the filter.
    pub prices: Vec<PriceFacet>,
    /// The families with a matching variant in stock.
    pub in_stock: i64,
    /// Most stars first. Ignores `FamilyFilter::stars_min`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stars: Vec<StarsFacet>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryFacet {
    pub source: String,
    pub reference: String,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub name: LocalText,
    pub families: i64,
}

/// An axis with its values, most families first. The labels are those of the first family by id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxisFacet {
    pub axis: String,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub label: LocalText,
    pub values: Vec<AxisValueFacet>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxisValueFacet {
    pub value: String,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub label: LocalText,
    pub families: i64,
}

/// The lowest and the highest price in one currency, in its minor units.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceFacet {
    pub currency: String,
    pub min: i64,
    pub max: i64,
}

/// The families `FamilyFilter::stars_min` of `stars` lets through, so one of 4.5 is in the count of 4
/// and in those below it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StarsFacet {
    pub stars: i64,
    pub families: i64,
}
