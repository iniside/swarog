//! What a cart costs before an order exists, with a promo code or without one.

use serde::{Deserialize, Serialize};

use crate::{ExtraRefusal, LocalText, QuotedExtra, VatBreakdown};

/// Why a promo code does not apply: the fixed words of `CodeRefusal::reason`, and of the message of a
/// refused checkout, which each of them starts. A quote never answers `CODE_ALREADY_USED` or
/// `CODE_HELD_BY_UNPAID_ORDER`, which speak of an account.
///
/// Unknown, switched off, not started, ended or used up; which of them is not told.
pub const CODE_NOT_VALID: &str = "code_not_valid";
/// The account has already used a code it may use once.
pub const CODE_ALREADY_USED: &str = "code_already_used";
/// Only an unpaid order of the same account keeps the code from it.
pub const CODE_HELD_BY_UNPAID_ORDER: &str = "code_held_by_unpaid_order";
/// The smallest sum of the code is in another currency than the cart.
pub const CODE_OTHER_CURRENCY: &str = "code_other_currency";
/// The code is for named products and the cart has none of them.
pub const CODE_NO_PRODUCT: &str = "code_no_product";
/// The products the code applies to come to less than its smallest sum, at list prices.
pub const CODE_SUM_TOO_SMALL: &str = "code_sum_too_small";
/// The code would take nothing off this cart.
pub const CODE_TAKES_NOTHING: &str = "code_takes_nothing";
/// With the code the order would cost less than the smallest total that can be paid.
pub const CODE_TOTAL_TOO_SMALL: &str = "code_total_too_small";
/// The cart costs no less with the code than with its product sets alone, by the shop's setting for the
/// two together.
pub const CODE_SETS_CHEAPER: &str = "code_sets_cheaper";

/// A priced line of a cart. `list_price` is the shop's price of a piece, before any set and the code, and
/// `list_total` that times `quantity`. `unit_price` is what the customer pays for a piece; when the
/// pieces of the line cost different amounts it is the highest of them. `total` is what the customer pays
/// for the line: the sum of its `pieces`, or `unit_price` times `quantity` without them.
///
/// `pieces` parts the quantity by set and price. Every line has them when `CartQuote::sets` has a set, and
/// none has them otherwise.
///
/// No price of the line counts its extras. Every asked one is either in `extras` or in `refused_extras`, in the order
/// asked; both are absent when empty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteLine {
    pub product_id: String,
    pub quantity: i64,
    pub list_price: i64,
    pub unit_price: i64,
    pub list_total: i64,
    pub total: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pieces: Vec<QuotedPieces>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extras: Vec<QuotedExtra>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused_extras: Vec<ExtraRefusal>,
}

/// Pieces of a line in one set, or in none, that cost the same. `list_price` is the shop's price,
/// `set_price` the price in the set and `unit_price` what the customer pays, less than `set_price` when the
/// code lowers the piece. `set` is the `QuotedSet::id`; outside a set it is absent and `set_price` is
/// `list_price`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotedPieces {
    pub quantity: i64,
    pub list_price: i64,
    pub set_price: i64,
    pub unit_price: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<String>,
}

/// A product set the cart has whole `times` times. `taken_off` is what it takes off the list prices, without
/// the code; it can be 0 when the code took a piece out of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotedSet {
    pub id: String,
    pub name: LocalText,
    pub percent: i64,
    pub times: i64,
    pub taken_off: i64,
}

/// The code a quote is counted with, in capitals, and its percentage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotedCode {
    pub code: String,
    pub percent: i64,
}

/// Why the asked code does not apply. `reason` is one of the `CODE_*` words. `least` is the amount
/// that is not reached: the smallest sum of the products for `CODE_SUM_TOO_SMALL`, the smallest total
/// for `CODE_TOTAL_TOO_SMALL`, absent for the others.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeRefusal {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub least: Option<i64>,
}

/// What a cart costs now, every amount in minor units of `currency` (ISO 4217).
///
/// `lines` are the asked lines that are on sale, in the order asked, a product named twice included
/// twice. `left_out` holds the positions, from 0, of the others, which no sum counts and with which a
/// checkout is refused. `list_total` is the sum of `lines` at list prices. `taken_off` is what the code
/// takes off, counted from the prices in the sets. `products_total` is what is left of `list_total` after the
/// code and all `sets`; `total` is that, `extras_total` and `delivery`.
///
/// `extras_total` is the sum of the extras of all `lines`, absent when it is 0. Neither a set nor the code lowers it, and
/// it does not count towards a free delivery.
///
/// `sets` are the product sets that apply, in the order they were applied. They need no code and are absent
/// when none applies, as from an older store.
///
/// `delivery` is 0 when it is free or the store delivers by no method in the currency. It is absent
/// while a method is still to be chosen, and `total` is then without it.
///
/// When a code was asked exactly one of `code` and `refusal` is there; with a `refusal` the amounts are
/// those without a code, the sets still counted.
///
/// `vat` is the VAT in `total`, so without a `delivery` it is that of the products and extras. It is absent when the
/// rate of a line, or of a delivery that costs something, is not known, and from an older store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartQuote {
    pub currency: String,
    pub lines: Vec<QuoteLine>,
    pub left_out: Vec<u32>,
    pub list_total: i64,
    pub taken_off: i64,
    pub products_total: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub extras_total: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<i64>,
    pub total: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<QuotedCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<CodeRefusal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sets: Vec<QuotedSet>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat: Option<VatBreakdown>,
}

fn is_zero(amount: &i64) -> bool {
    *amount == 0
}
