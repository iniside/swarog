//! Product families: how a feeder groups products into one card with variants, and the views
//! the storefront reads them through.

use serde::{Deserialize, Serialize};

use crate::{CardImage, FamilyExtra, FamilyFacets, PriceReduction, ProductMedia, ProductView};

/// Byte cap on a group reference.
pub const MAX_GROUP_REF_BYTES: usize = 128;
/// Byte cap on a group name.
pub const MAX_GROUP_NAME_BYTES: usize = 200;
/// Most axes one product has a value on.
pub const MAX_PRODUCT_AXES: usize = 3;
/// Byte cap on an axis name.
pub const MAX_AXIS_BYTES: usize = 32;
/// Byte cap on a value on an axis.
pub const MAX_AXIS_VALUE_BYTES: usize = 48;
/// Byte cap on the label of an axis or of its value, per language.
pub const MAX_AXIS_LABEL_BYTES: usize = 48;
/// Byte cap on a category reference.
pub const MAX_CATEGORY_REF_BYTES: usize = 64;
/// Byte cap on a category name, per language.
pub const MAX_CATEGORY_NAME_BYTES: usize = 80;
/// Byte cap on a product title in `ProductTexts`, per language.
pub const MAX_LOCAL_TITLE_BYTES: usize = 200;
/// Byte cap on a product description in `ProductTexts`, per language.
pub const MAX_LOCAL_DESCRIPTION_BYTES: usize = 600;
/// Largest VAT rate in basis points (100 %).
pub const MAX_VAT_RATE_BP: u32 = 10_000;
/// Most products one family holds.
pub const MAX_FAMILY_VARIANTS: usize = 100;

/// Most products one `Storefront::family_cards` call names.
pub const MAX_CARD_PRODUCTS: usize = 50;

/// Most sets a `FamilyView` answers.
pub const MAX_FAMILY_SETS: usize = 3;

/// A text in Polish, English, both or neither. A missing language is absent, never empty.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalText {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pl: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub en: Option<String>,
}

impl LocalText {
    /// Whether neither language is present.
    pub fn is_empty(&self) -> bool {
        self.pl.is_none() && self.en.is_none()
    }
}

/// The group a feeder puts a product in; the products of one source with one `reference` are
/// one family.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductGroup {
    pub reference: String,
    pub name: String,
}

/// A product's value on one axis (size, wood, finish). `axis` and `value` identify it; the
/// labels are what a shopper reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxisValue {
    pub axis: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub axis_label: LocalText,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub value_label: LocalText,
}

/// A category, identified by `reference` within a source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    pub reference: String,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub name: LocalText,
}

/// A product's title and description per language, beside the `title` and `description` of no
/// stated language every product has.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductTexts {
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub title: LocalText,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub description: LocalText,
}

impl ProductTexts {
    /// Whether no text is present in any language.
    pub fn is_empty(&self) -> bool {
        self.title.is_empty() && self.description.is_empty()
    }
}

/// One line of a family's specification table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spec {
    pub label: LocalText,
    pub value: LocalText,
}

/// One product of a family. `vat_rate_bp` is in basis points and information only: the offer's
/// price is gross. `media` is in the order the feeder gave, pictures and 3D models together.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyVariant {
    pub product: ProductView,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub axes: Vec<AxisValue>,
    #[serde(default, skip_serializing_if = "ProductTexts::is_empty")]
    pub texts: ProductTexts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_rate_bp: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<ProductMedia>,
}

/// A family with its variants. A product in no group is a family of one whose `id` is the
/// product's id. `name` has no stated language and is always present; `names` holds the
/// languages the shop has. An operator's words win over the feed's, language by language. The feed's
/// words for one variant, in `FamilyVariant::texts`, never stand for a group.
///
/// `variants` are the ones on sale, in product id order: a sold-out one stays with no stock, and
/// the list is empty when none is on sale. Nothing of a group's variant that is off sale is
/// here, its id included, save words an operator wrote for it before it joined, and those only once
/// its sale has started and while it is not switched off. A caller that asked by a product id which
/// is neither `id` nor in `variants` holds one that is not on sale.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyView {
    pub id: String,
    pub source: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub names: LocalText,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub tagline: LocalText,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub description: LocalText,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub care: LocalText,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub badge: LocalText,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<LocalText>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub specs: Vec<Spec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<Category>,
    pub variants: Vec<FamilyVariant>,
    /// The product sets to offer with this family, at most `MAX_FAMILY_SETS`, the highest percentage first
    /// and then by id: those in force that can be bought whole now with a product of this family. Absent
    /// when there is none, as from an older store.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sets: Vec<FamilySet>,
    /// The extras a customer can add to a variant, by price and then by key. Absent when there is none, as from an older
    /// store.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extras: Vec<FamilyExtra>,
}

/// Products that cost `percent` less bought together, one piece of each of `parts`. One order can hold any
/// choice of its products: they are of one source and priced in `currency` (ISO 4217).
///
/// The cart decides what is paid: a quote also weighs its other sets, a code and the smallest total that can
/// be paid, none of which is judged here. A set that would take nothing off is not answered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilySet {
    pub id: String,
    pub name: LocalText,
    pub text: LocalText,
    pub percent: i64,
    pub currency: String,
    pub parts: Vec<FamilySetPart>,
}

/// A part of a set, which one piece of any of `products` fills. They are the ones on sale and in stock,
/// at least one, in product id order; the set's other products are not told.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilySetPart {
    pub products: Vec<FamilySetProduct>,
}

/// A product that fills a part, of the family of the view or of another one. `name`, `names` and
/// `family_id` are those of the product's own family, `image` is the first picture of the product itself.
///
/// `price` is what a piece costs alone and `set_price` what it costs in the set, gross, in minor units.
/// Every product of a part has its own two prices, whichever is chosen for the other parts, so what a choice
/// costs is the sum of the chosen products' prices.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilySetProduct {
    pub product_id: String,
    pub family_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub names: LocalText,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub axes: Vec<AxisValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<CardImage>,
    pub price: i64,
    pub set_price: i64,
    pub available: i64,
}

/// A product's value on one axis in a listing. The labels are absent when the feed gave none and where
/// `CardVariant` leaves its `code` out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardAxis {
    pub axis: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub axis_label: LocalText,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub value_label: LocalText,
}

/// One product of a family in a listing. `price` is gross, in minor units of `currency`;
/// `available` is 0 for a sold-out one, and `reduction` is that of its `ProductView`.
///
/// `code` is the product's `external_ref`, `title` and `titles` are the feed's for the product itself. They and
/// the labels of `axes` are absent from an older store, and from the last cards of an answer in which all of
/// them would be too much for one message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardVariant {
    pub product_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub titles: LocalText,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub axes: Vec<CardAxis>,
    pub price: i64,
    pub currency: String,
    pub available: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_rate_bp: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduction: Option<PriceReduction>,
    /// The variant does not match the filter or the query its family was found by. Absent when it does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub filtered_out: bool,
}

/// The public reviews of all products of a family, the ones off sale included, as `store` last heard of
/// them. `average_hundredths` is their average in hundredths of a star, 450 for 4.5, rounded half up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyRating {
    pub count: i64,
    pub average_hundredths: i64,
}

/// A family as a listing shows it, without its long texts. `variants` are the ones on sale, at
/// least one, in product id order. `image` is the first picture of the first of them that has one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyCard {
    pub id: String,
    pub source: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub names: LocalText,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub tagline: LocalText,
    #[serde(default, skip_serializing_if = "LocalText::is_empty")]
    pub badge: LocalText,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<LocalText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<Category>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<CardImage>,
    /// Absent without a review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<FamilyRating>,
    pub variants: Vec<CardVariant>,
}

/// A family some of the products asked for belong to, as `Storefront::family_cards` answers.
/// `product_ids` are those products, in id order, on sale or not: one that is not in `card.variants`
/// is not on sale. The variants are empty when nothing of the family is on sale, and then the card
/// has no `image` and no `category` either; its name is always there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedFamily {
    pub product_ids: Vec<String>,
    pub card: FamilyCard,
}

/// One page of families. `next_cursor` is opaque and empty on the last page: a caller pages until it
/// is empty, never on a short page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyPage {
    pub items: Vec<FamilyCard>,
    pub next_cursor: String,
    /// Present when asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facets: Option<FamilyFacets>,
    /// Another query close to the one asked, which finds something. Present only when the one asked
    /// finds nothing even without the filter, and something close exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
}
