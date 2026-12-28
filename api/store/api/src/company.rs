//! What a cart costs a company, asked by a signed-in customer who may buy for it.

use serde::{Deserialize, Serialize};

use crate::{ApprovalFit, CodeRefusal, VatBreakdown, MAX_FAMILY_VARIANTS};

/// Most product ids of one `Storefront::company_prices` call.
pub const MAX_PRICED_PRODUCTS: usize = MAX_FAMILY_VARIANTS;

/// The fixed words that start the message of a refused request for a company, as the `CHECKOUT_*` words do.
///
/// The caller may not buy for the company, it is switched off or it does not exist; which of them is not told.
/// The status is `Status::Forbidden`.
pub const COMPANY_NOT_ALLOWED: &str = "company_not_allowed";
/// What the caller may do for the company could not be found out. The request did nothing and may be
/// repeated. The status is `Status::Unavailable`.
pub const COMPANY_NO_ANSWER: &str = "company_no_answer";
/// Something of the cart has no known VAT rate, so a company cannot order it: the word of
/// `CompanyObstacle::reason`, and that of a checkout refused with `Status::Conflict`.
pub const COMPANY_VAT_UNKNOWN: &str = "company_vat_unknown";
/// The order is over the limit of the buyer, or in another currency than it: the word of `CompanyObstacle::reason`, and
/// that of a checkout refused with `Status::Conflict`, whose message goes on with the limit in minor units and its
/// currency, as in `company_over_limit: 50000 PLN: ...`.
pub const COMPANY_OVER_LIMIT: &str = "company_over_limit";
/// Promo codes do not apply for a company: a `CodeRefusal::reason` whatever the code, and the word of a
/// checkout refused with `Status::Conflict`.
pub const CODE_NOT_FOR_COMPANY: &str = "code_not_for_company";

/// The gross price of a piece when the cart has `least_quantity` pieces of the product or more. `net_price`
/// is absent when the VAT rate of the product is not known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceBreak {
    pub least_quantity: i64,
    pub price: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_price: Option<i64>,
}

/// What a product costs a company, in minor units of `currency` (ISO 4217). `public_price` is the price of
/// the offer. `breaks` starts with the price from one piece up, and each next one takes more pieces and costs
/// less; no price is above `public_price`. A product whose breaks have no `net_price` cannot be ordered for a
/// company.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyPrice {
    pub product_id: String,
    pub currency: String,
    pub public_price: i64,
    pub breaks: Vec<PriceBreak>,
}

/// A line of a cart priced for a company. `public_price` is the price of the offer, `unit_price` what the
/// company pays for a piece and `total` that times `quantity`, all gross. `net_price` and `net_total` are the
/// net amounts of `unit_price` and `total`, each rounded on its own, so the first times `quantity` can differ
/// from the second; both are absent when the VAT rate of the product is not known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyQuoteLine {
    pub product_id: String,
    pub quantity: i64,
    pub public_price: i64,
    pub unit_price: i64,
    pub total: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_price: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_total: Option<i64>,
}

/// The most the caller may spend on one order for the company: the net total with the delivery, in minor units of
/// `currency` (ISO 4217).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyOrderLimit {
    pub amount: i64,
    pub currency: String,
}

/// Why the cart cannot be ordered for a company. `reason` is `COMPANY_VAT_UNKNOWN`, `COMPANY_OVER_LIMIT` or a word of
/// a newer store. With the first, `lines` are the positions of the lines in the way, counted from 0 as they were
/// asked, and `delivery` is true when the delivery is. Only the second has a `limit`; it is told once every VAT rate
/// is known, and without a chosen delivery method the delivery is not counted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyObstacle {
    pub reason: String,
    #[serde(default)]
    pub lines: Vec<u32>,
    #[serde(default)]
    pub delivery: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<CompanyOrderLimit>,
}

/// What a cart costs a company now, every amount gross and in minor units of `currency` unless named net.
///
/// `lines`, `left_out`, `delivery` and `total` are as in `CartQuote`, at the prices of the company. No product
/// set and no promo code applies: an asked code is always in `refusal` with `CODE_NOT_FOR_COMPANY`.
///
/// With an `obstacle` the prices are there, but a checkout for the company would be refused. `approval` tells whether the
/// request for approval the quote was asked with counts for the cart; one that does takes `COMPANY_OVER_LIMIT` away. It
/// is absent when none was named and from an older store. `delivery_net` is the net amount of `delivery`. `vat` is the VAT in `total`, counted on the whole document, so its net can
/// differ from the sum of the net amounts of the lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyQuote {
    pub currency: String,
    pub lines: Vec<CompanyQuoteLine>,
    pub left_out: Vec<u32>,
    pub products_total: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_net: Option<i64>,
    pub total: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<CodeRefusal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obstacle: Option<CompanyObstacle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<ApprovalFit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat: Option<VatBreakdown>,
}

/// The seat of the company of an order. `line2` may be empty; `country` is an ISO 3166-1 alpha-2 code.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderCompanyAddress {
    pub line1: String,
    pub line2: String,
    pub postal_code: String,
    pub city: String,
    pub country: String,
}

/// The company an order was made for, as it was then: a later change of the company changes no order.
/// `tax_number` is its Polish VAT number (NIP), ten digits without separators.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderCompany {
    pub id: String,
    pub name: String,
    pub tax_number: String,
    pub address: OrderCompanyAddress,
}

#[cfg(test)]
#[path = "company_tests.rs"]
mod tests;
