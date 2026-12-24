//! The one rule of a cart's price: its product sets and a promo code together, by the setting of the shop.
//! It reads nothing. The parts are [`crate::set_rule`] and [`crate::promo_rule`].

use std::cmp::Reverse;

use storeapi::MAX_CART_LINES;

use crate::code_with_sets::CodeWithSets;
use crate::product_sets::InForce;
use crate::promo_rule::{check, lower, unit_price, ListLine, PromoCode, Refusal};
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
        cart.delivery,
        cart.smallest_payable,
    )?;
    let mut unit_prices = priced.lines.iter().map(|l| l.unit_price);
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

impl Service {
    /// [`price_cart`] with the limits of this store and what [`crate::product_sets`] read for the cart.
    pub(crate) fn price_cart<'a>(
        &self,
        lines: &'a [ListLine<'a>],
        currency: &str,
        in_force: &'a InForce,
        code: Option<&PromoCode>,
        delivery: Option<i64>,
    ) -> PricedCart<'a> {
        let cart = Cart {
            lines,
            sets: &in_force.sets,
            delivery,
            smallest_payable: self.smallest_payable,
            most_lines: MAX_CART_LINES,
        };
        price_cart(&cart, currency, in_force.with_code, code)
    }
}

#[cfg(test)]
#[path = "cart_rule_tests.rs"]
mod tests;
