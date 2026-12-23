//! What a cart costs before an order exists, with a promo code or without one.

use serde::{Deserialize, Serialize};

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

/// A priced line of a cart. `list_price` is the price of a piece without the code, `unit_price` what
/// the customer pays for it; `list_total` and `total` are those times `quantity`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteLine {
    pub product_id: String,
    pub quantity: i64,
    pub list_price: i64,
    pub unit_price: i64,
    pub list_total: i64,
    pub total: i64,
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
/// checkout is refused. `list_total` is the sum of `lines` without the code, `taken_off` what the code
/// takes off it and `products_total` what is left; `total` is that and `delivery`.
///
/// `delivery` is 0 when it is free or the store delivers by no method in the currency. It is absent
/// while a method is still to be chosen, and `total` is then that of the products.
///
/// When a code was asked exactly one of `code` and `refusal` is there; with a `refusal` the amounts are
/// those without a code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartQuote {
    pub currency: String,
    pub lines: Vec<QuoteLine>,
    pub left_out: Vec<u32>,
    pub list_total: i64,
    pub taken_off: i64,
    pub products_total: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<i64>,
    pub total: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<QuotedCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<CodeRefusal>,
}
