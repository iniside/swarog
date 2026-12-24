//! The one rule of promo codes: what the lines of a cart cost with a code, or why the code does not
//! apply. It reads nothing; [`crate::promo_codes`] and [`crate::order_promo`] bring it its code.

use opsapi::Error;
use storeapi::{
    CODE_ALREADY_USED, CODE_HELD_BY_UNPAID_ORDER, CODE_NOT_VALID, CODE_NO_PRODUCT, CODE_OTHER_CURRENCY,
    CODE_SETS_CHEAPER, CODE_SUM_TOO_SMALL, CODE_TAKES_NOTHING, CODE_TOTAL_TOO_SMALL, MAX_PRICE,
};

/// The smallest total, delivery included, that an order with a code or a product set may have, in minor units of any
/// currency; unset or empty is [`DEFAULT_SMALLEST_PAYABLE`].
pub(crate) const SMALLEST_PAYABLE_ENV: &str = "STORE_SMALLEST_PAYABLE";

pub(crate) const DEFAULT_SMALLEST_PAYABLE: i64 = 200;

pub(crate) fn smallest_payable(value: Option<&str>) -> anyhow::Result<i64> {
    let Some(raw) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(DEFAULT_SMALLEST_PAYABLE);
    };
    let amount = raw.parse().ok().filter(|n| (1..=MAX_PRICE).contains(n));
    amount.ok_or_else(|| {
        anyhow::anyhow!("invalid {SMALLEST_PAYABLE_ENV} {raw:?}: must be a whole number from 1 to {MAX_PRICE}")
    })
}

/// Why a code does not apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Unknown, off, not started, ended or used up; the customer is not told which.
    NotValid,
    /// The account has an order with the code that keeps its use.
    AlreadyUsed,
    /// Only an unpaid order of the same account stands in the way.
    HeldByOwnOrder,
    /// Its smallest sum is in another currency than the cart.
    OtherCurrency,
    /// It is for named products and the cart has none of them.
    NoProduct,
    /// The products it applies to come to less than this.
    SumTooSmall(SmallestSum),
    TakesNothing,
    /// With it the order would cost less than this many minor units.
    TotalTooSmall(i64),
    /// The cart costs no less with it than with its product sets alone.
    SetsCheaper,
}

impl Refusal {
    /// The word of the contract for this reason.
    pub(crate) fn word(&self) -> &'static str {
        match self {
            Refusal::NotValid => CODE_NOT_VALID,
            Refusal::AlreadyUsed => CODE_ALREADY_USED,
            Refusal::HeldByOwnOrder => CODE_HELD_BY_UNPAID_ORDER,
            Refusal::OtherCurrency => CODE_OTHER_CURRENCY,
            Refusal::NoProduct => CODE_NO_PRODUCT,
            Refusal::SumTooSmall(_) => CODE_SUM_TOO_SMALL,
            Refusal::TakesNothing => CODE_TAKES_NOTHING,
            Refusal::TotalTooSmall(_) => CODE_TOTAL_TOO_SMALL,
            Refusal::SetsCheaper => CODE_SETS_CHEAPER,
        }
    }

    /// The refusal of a checkout: a conflict whose message starts with the word.
    pub(crate) fn into_error(self) -> Error {
        let text = match &self {
            Refusal::NotValid => "the promo code is not valid".to_owned(),
            Refusal::AlreadyUsed => "the account has already used the promo code".to_owned(),
            Refusal::HeldByOwnOrder => "an unpaid order of the account holds the promo code".to_owned(),
            Refusal::OtherCurrency => "the promo code is for carts in another currency".to_owned(),
            Refusal::NoProduct => "the promo code applies to no product of the cart".to_owned(),
            Refusal::SumTooSmall(least) => format!(
                "the products the promo code applies to come to less than {} (minor units of {})",
                least.amount, least.currency
            ),
            Refusal::TakesNothing => "the promo code takes nothing off this cart".to_owned(),
            Refusal::TotalTooSmall(least) => {
                format!("with the promo code the order would cost less than {least} (minor units)")
            }
            Refusal::SetsCheaper => "the cart costs no less with the promo code than with its sets alone".to_owned(),
        };
        Error::conflict(format!("{}: {text}", self.word()))
    }

    /// The amount the cart does not reach.
    pub(crate) fn least(&self) -> Option<i64> {
        match self {
            Refusal::SumTooSmall(smallest) => Some(smallest.amount),
            Refusal::TotalTooSmall(smallest) => Some(*smallest),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SmallestSum {
    pub(crate) amount: i64,
    pub(crate) currency: String,
}

/// A code that is in force and has a use left for the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PromoCode {
    pub(crate) code: String,
    pub(crate) percent: i32,
    pub(crate) smallest_sum: Option<SmallestSum>,
    /// The products of the cart it was read for that it applies to; `None` is every product.
    pub(crate) covered: Option<Vec<String>>,
}

impl PromoCode {
    pub(crate) fn covers(&self, product_id: &str) -> bool {
        self.covered
            .as_ref()
            .is_none_or(|ids| ids.iter().any(|id| id == product_id))
    }
}

/// A line of a cart at its list price.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ListLine<'a> {
    pub(crate) product_id: &'a str,
    pub(crate) quantity: i64,
    pub(crate) list_price: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PricedLine {
    pub(crate) list_price: i64,
    pub(crate) unit_price: i64,
}

/// The lines in the order they were given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Priced {
    pub(crate) lines: Vec<PricedLine>,
    /// The sum of the lines with the code, without the delivery.
    pub(crate) products_total: i64,
    pub(crate) taken_off: i64,
}

/// The discount is rounded to the nearest minor unit, halves up, and leaves a priced piece at least one.
pub(crate) fn unit_price(list_price: i64, percent: i32) -> i64 {
    let discount = (list_price * i64::from(percent) + 50) / 100;
    (list_price - discount).max(list_price.min(1))
}

pub(crate) fn list_total(lines: &[ListLine<'_>]) -> i64 {
    lines.iter().map(|l| l.list_price * l.quantity).sum()
}

/// The lines without a code.
pub(crate) fn at_list_prices(lines: &[ListLine<'_>]) -> Priced {
    let priced = |l: &ListLine<'_>| PricedLine {
        list_price: l.list_price,
        unit_price: l.list_price,
    };
    Priced {
        lines: lines.iter().map(priced).collect(),
        products_total: list_total(lines),
        taken_off: 0,
    }
}

/// `delivery` is what the order pays for delivery, 0 when it is free or there is none to choose, and
/// `None` while no method is chosen: the smallest payable amount is then not judged.
pub(crate) fn price(
    lines: &[ListLine<'_>],
    currency: &str,
    code: &PromoCode,
    delivery: Option<i64>,
    smallest_payable: i64,
) -> Result<Priced, Refusal> {
    check(lines, currency, code)?;
    let covered = |at: usize| code.covers(lines[at].product_id);
    lower(lines, code.percent, covered, delivery, smallest_payable)
}

/// What the code asks of a cart at its list prices, whatever else lowers them.
pub(crate) fn check(lines: &[ListLine<'_>], currency: &str, code: &PromoCode) -> Result<(), Refusal> {
    if code.smallest_sum.as_ref().is_some_and(|s| s.currency != currency) {
        return Err(Refusal::OtherCurrency);
    }
    let covered = || lines.iter().filter(|l| code.covers(l.product_id));
    if covered().next().is_none() {
        return Err(Refusal::NoProduct);
    }
    if let Some(smallest) = &code.smallest_sum {
        if covered().map(|l| l.list_price * l.quantity).sum::<i64>() < smallest.amount {
            return Err(Refusal::SumTooSmall(smallest.clone()));
        }
    }
    Ok(())
}

/// Takes the percentage off the lines at the positions `lowered` picks. Their `list_price` is the price
/// before the code; `delivery` is that of [`price`].
pub(crate) fn lower(
    lines: &[ListLine<'_>],
    percent: i32,
    lowered: impl Fn(usize) -> bool,
    delivery: Option<i64>,
    smallest_payable: i64,
) -> Result<Priced, Refusal> {
    let mut priced = Priced {
        lines: Vec::with_capacity(lines.len()),
        products_total: 0,
        taken_off: 0,
    };
    for (at, line) in lines.iter().enumerate() {
        let unit_price = if lowered(at) {
            unit_price(line.list_price, percent)
        } else {
            line.list_price
        };
        priced.lines.push(PricedLine {
            list_price: line.list_price,
            unit_price,
        });
        priced.products_total += unit_price * line.quantity;
        priced.taken_off += (line.list_price - unit_price) * line.quantity;
    }
    if priced.taken_off == 0 {
        return Err(Refusal::TakesNothing);
    }
    if delivery.is_some_and(|d| priced.products_total + d < smallest_payable) {
        return Err(Refusal::TotalTooSmall(smallest_payable));
    }
    Ok(priced)
}

#[cfg(test)]
#[path = "promo_rule_tests.rs"]
mod tests;
