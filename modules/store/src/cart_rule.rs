//! The one rule of a cart's price: its product sets and a promo code together, by the setting of the shop, or
//! the price list of the company it is bought for, which takes neither.
//! It reads nothing. The parts are [`crate::set_rule`] and [`crate::promo_rule`].

use std::cmp::Reverse;
use std::collections::HashMap;

use storeapi::MAX_CART_LINES;

use crate::code_with_sets::CodeWithSets;
use crate::product_sets::InForce;
use crate::promo_rule::{check, list_total, lower, unit_price, ListLine, PromoCode, Refusal};
use crate::service::Service;
use crate::set_rule::{price_in_sets, AppliedSet, Cart, CartInSets, Pieces};

/// Pieces of one line that cost the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PaidPieces {
    /// `set_price` is the price before the code.
    pub(crate) pieces: Pieces,
    pub(crate) unit_price: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PricedCart<'a> {
    /// The pieces of each line, in the order the lines were given.
    pub(crate) lines: Vec<Vec<PaidPieces>>,
    /// In the order they were applied; [`Pieces::set`] is a position here.
    pub(crate) sets: Vec<AppliedSet<'a>>,
    /// Without the delivery.
    pub(crate) products_total: i64,
    /// By the code alone.
    pub(crate) taken_off: i64,
    /// Why the asked code does not apply; the prices are then those without a code.
    pub(crate) refusal: Option<Refusal>,
}

/// Prices the cart with its sets and the code. `currency` is that of the lines.
pub(crate) fn price_cart<'a>(
    cart: &Cart<'a>,
    currency: &str,
    with_code: CodeWithSets,
    code: Option<&PromoCode>,
) -> PricedCart<'a> {
    let without = price_in_sets(cart);
    let refusal = match code.map(|code| price_with(cart, currency, with_code, code, &without)) {
        Some(Ok(priced)) => return priced,
        Some(Err(refusal)) => Some(refusal),
        None => None,
    };
    let at_set_price = |pieces: Vec<Pieces>| {
        let paid = pieces.into_iter().map(|pieces| PaidPieces {
            unit_price: pieces.set_price,
            pieces,
        });
        paid.collect()
    };
    PricedCart {
        lines: without.lines.into_iter().map(at_set_price).collect(),
        sets: without.sets,
        products_total: without.products_total,
        taken_off: 0,
        refusal,
    }
}

/// `without` is the same cart without a code. The code applies only when it makes the cart cheaper.
fn price_with<'a>(
    cart: &Cart<'a>,
    currency: &str,
    with_code: CodeWithSets,
    code: &PromoCode,
    without: &CartInSets<'a>,
) -> Result<PricedCart<'a>, Refusal> {
    check(cart.lines, currency, code)?;
    let priced = match with_code {
        CodeWithSets::Both => lower_covered(cart, without.clone(), code)?,
        CodeWithSets::OneOfThem => lower_covered(cart, price_in_sets(&Cart { sets: &[], ..*cart }), code)?,
        CodeWithSets::DearestPiece | CodeWithSets::CheapestPiece => {
            // The lowered piece can need a line of its own.
            let most_lines = cart.most_lines.saturating_sub(1);
            let in_sets = price_in_sets(&Cart { most_lines, ..*cart });
            if in_sets.sets.is_empty() {
                lower_covered(cart, in_sets, code)?
            } else {
                lower_one(cart, in_sets, code, with_code)?
            }
        }
    };
    if priced.products_total < without.products_total {
        Ok(priced)
    } else {
        Err(Refusal::SetsCheaper)
    }
}

fn lower_covered<'a>(cart: &Cart<'a>, in_sets: CartInSets<'a>, code: &PromoCode) -> Result<PricedCart<'a>, Refusal> {
    lower_pieces(cart, in_sets, code, |_, line| code.covers(line.product_id))
}

/// Takes one piece out of its set and lowers it alone, from its list price.
fn lower_one<'a>(
    cart: &Cart<'a>,
    mut in_sets: CartInSets<'a>,
    code: &PromoCode,
    with_code: CodeWithSets,
) -> Result<PricedCart<'a>, Refusal> {
    let (line, at) = chosen_piece(cart, &in_sets, code, with_code).ok_or(Refusal::NoProduct)?;
    let from = in_sets.lines[line][at];
    if let Some(set) = from.set {
        in_sets.sets[set].taken_off -= from.list_price - from.set_price;
    }
    let lowered = Pieces {
        quantity: 1,
        set: None,
        list_price: from.list_price,
        set_price: from.list_price,
    };
    let pieces = &mut in_sets.lines[line];
    if from.quantity > 1 {
        pieces[at].quantity -= 1;
        pieces.insert(at, lowered);
    } else {
        pieces[at] = lowered;
    }
    let chosen = in_sets.lines[..line].iter().map(Vec::len).sum::<usize>() + at;
    lower_pieces(cart, in_sets, code, |at, _| at == chosen)
}

/// The covered piece of the highest or the lowest list price, by its line and its place there. Of equal
/// ones it is that which the code lowers most, then that of the lower product id, then of the lower set id.
fn chosen_piece(
    cart: &Cart<'_>,
    in_sets: &CartInSets<'_>,
    code: &PromoCode,
    with_code: CodeWithSets,
) -> Option<(usize, usize)> {
    let of_lines = cart.lines.iter().zip(&in_sets.lines).enumerate();
    let covered = of_lines.filter(|(_, (line, _))| code.covers(line.product_id));
    let every = covered.flat_map(|(at, (line, pieces))| {
        let placed = pieces.iter().enumerate();
        placed.map(move |(place, p)| ((at, place), line.product_id, p))
    });
    let chosen = every.min_by_key(|(_, product_id, p)| {
        let by_price = match with_code {
            CodeWithSets::DearestPiece => -p.list_price,
            _ => p.list_price,
        };
        let lowers = p.set_price - unit_price(p.list_price, code.percent);
        let set = p.set.map(|set| in_sets.sets[set].set.id.as_str());
        (by_price, Reverse(lowers), *product_id, set)
    });
    chosen.map(|(place, ..)| place)
}

/// Lowers the pieces that `lowered` picks by their position among all pieces of the cart and their line.
fn lower_pieces<'a>(
    cart: &Cart<'a>,
    in_sets: CartInSets<'a>,
    code: &PromoCode,
    lowered: impl Fn(usize, &ListLine<'_>) -> bool,
) -> Result<PricedCart<'a>, Refusal> {
    let of_lines = cart.lines.iter().zip(&in_sets.lines);
    let before: Vec<ListLine<'_>> = of_lines
        .flat_map(|(line, pieces)| {
            pieces.iter().map(|p| ListLine {
                product_id: line.product_id,
                quantity: p.quantity,
                list_price: p.set_price,
            })
        })
        .collect();
    let priced = lower(
        &before,
        code.percent,
        |at| lowered(at, &before[at]),
        cart.beside,
        cart.smallest_payable,
    )?;
    let mut unit_prices = priced.unit_prices.into_iter();
    let paid = |pieces: Vec<Pieces>| {
        let paid = pieces.into_iter().zip(&mut unit_prices);
        paid.map(|(pieces, unit_price)| PaidPieces { pieces, unit_price })
            .collect()
    };
    Ok(PricedCart {
        lines: in_sets.lines.into_iter().map(paid).collect(),
        sets: in_sets.sets,
        products_total: priced.products_total,
        taken_off: priced.taken_off,
        refusal: None,
    })
}

/// The price of a piece in a company's price list from `least_quantity` pieces of the product up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct QuantityPrice {
    pub(crate) least_quantity: i64,
    pub(crate) price: i64,
}

/// What a company pays for a piece when it buys `quantity` pieces of the product. `listed` are the rows of the
/// product in its price list.
fn company_price(public_price: i64, listed: &[QuantityPrice], quantity: i64) -> i64 {
    let reached = listed.iter().filter(|row| row.least_quantity <= quantity);
    reached.map(|row| row.price).fold(public_price, i64::min)
}

/// The prices of a product for a company: that of one piece, then each lower one with the pieces it takes.
pub(crate) fn breaks(public_price: i64, listed: &[QuantityPrice]) -> Vec<QuantityPrice> {
    let mut quantities: Vec<i64> = listed.iter().map(|row| row.least_quantity).filter(|q| *q > 1).collect();
    quantities.sort_unstable();
    let at = |least_quantity| QuantityPrice {
        least_quantity,
        price: company_price(public_price, listed, least_quantity),
    };
    let mut found = vec![at(1)];
    for next in quantities.into_iter().map(at) {
        if found.last().is_none_or(|last| next.price < last.price) {
            found.push(next);
        }
    }
    found
}

/// A cart priced for a company. No line is parted, as no set and no code applies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompanyCart {
    /// For each line, in the order they were given; the list price is that of the company.
    pub(crate) lines: Vec<PaidPieces>,
    /// Without the delivery.
    pub(crate) products_total: i64,
    pub(crate) delivery: Option<i64>,
    /// Why the asked code does not apply.
    pub(crate) refusal: Option<Refusal>,
}

/// Prices the cart, given at the public prices, for a company. `listed` has the rows of each product in its price
/// list, and `delivery` tells what delivery costs for a sum of the products; no line has extras.
pub(crate) fn price_company_cart(
    lines: &[ListLine<'_>],
    currency: &str,
    listed: &HashMap<&str, Vec<QuantityPrice>>,
    delivery: impl Fn(i64) -> Option<i64>,
    smallest_payable: i64,
    has_code: bool,
) -> CompanyCart {
    let mut pieces: HashMap<&str, i64> = HashMap::new();
    for line in lines {
        *pieces.entry(line.product_id).or_default() += line.quantity;
    }
    let for_company = |line: &ListLine<'_>| {
        let rows = listed.get(line.product_id).map_or(&[][..], Vec::as_slice);
        company_price(line.list_price, rows, pieces[line.product_id])
    };
    let mut at_prices: Vec<ListLine<'_>> = lines.to_vec();
    for line in &mut at_prices {
        line.list_price = for_company(line);
    }
    let sum = list_total(&at_prices);
    if delivery(sum).is_some_and(|d| sum + d < smallest_payable) {
        at_prices = lines.to_vec();
    }
    let delivery = delivery(list_total(&at_prices));
    let cart = Cart {
        lines: &at_prices,
        sets: &[],
        beside: delivery,
        smallest_payable,
        most_lines: MAX_CART_LINES,
    };
    let priced = price_cart(&cart, currency, CodeWithSets::default(), None);
    CompanyCart {
        lines: priced.lines.into_iter().flatten().collect(),
        products_total: priced.products_total,
        delivery,
        refusal: has_code.then_some(Refusal::ForCompany),
    }
}

impl Service {
    /// [`price_company_cart`] with the smallest payable amount of this store.
    pub(crate) fn price_company_cart(
        &self,
        lines: &[ListLine<'_>],
        currency: &str,
        listed: &HashMap<&str, Vec<QuantityPrice>>,
        delivery: impl Fn(i64) -> Option<i64>,
        has_code: bool,
    ) -> CompanyCart {
        price_company_cart(lines, currency, listed, delivery, self.smallest_payable, has_code)
    }

    /// [`price_cart`] with the limits of this store and what [`crate::product_sets`] read for the cart. `beside` is
    /// [`Cart::beside`].
    pub(crate) fn price_cart<'a>(
        &self,
        lines: &'a [ListLine<'a>],
        currency: &str,
        in_force: &'a InForce,
        code: Option<&PromoCode>,
        beside: Option<i64>,
    ) -> PricedCart<'a> {
        let cart = Cart {
            lines,
            sets: &in_force.sets,
            beside,
            smallest_payable: self.smallest_payable,
            most_lines: MAX_CART_LINES,
        };
        price_cart(&cart, currency, in_force.with_code, code)
    }
}

#[cfg(test)]
#[path = "cart_rule_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "company_cart_tests.rs"]
mod company_tests;
