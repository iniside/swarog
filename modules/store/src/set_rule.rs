//! The one rule of product sets: which pieces of a cart are in a set, and what each piece costs then. It
//! reads nothing; [`crate::product_sets`] brings it its sets.

use std::cmp::Reverse;
use std::collections::{HashMap, VecDeque};

use crate::promo_rule::{list_total, unit_price, ListLine};

/// A set that is on and inside its window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProductSet {
    pub(crate) id: String,
    pub(crate) name_pl: String,
    pub(crate) name_en: String,
    pub(crate) percent: i32,
    /// For each part the products of the cart that fill it; a product is in one part at most.
    pub(crate) parts: Vec<Vec<String>>,
}

/// A cart to price. Every line of one product has the same list price.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cart<'a> {
    pub(crate) lines: &'a [ListLine<'a>],
    /// In any order.
    pub(crate) sets: &'a [ProductSet],
    /// What the order pays beside its products: the delivery, 0 when it is free or there is none to choose, and the
    /// extras. `None` while no method is chosen: the smallest payable amount is then not judged.
    pub(crate) beside: Option<i64>,
    pub(crate) smallest_payable: i64,
    /// The most lines the order may have once the pieces of a line are split by price.
    pub(crate) most_lines: usize,
}

/// Pieces of one line with the same set and the same prices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pieces {
    pub(crate) quantity: i64,
    /// The position in [`CartInSets::sets`].
    pub(crate) set: Option<usize>,
    pub(crate) list_price: i64,
    /// The list price for a piece outside every set.
    pub(crate) set_price: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AppliedSet<'a> {
    pub(crate) set: &'a ProductSet,
    /// How many times the cart has it whole.
    pub(crate) times: i64,
    pub(crate) taken_off: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CartInSets<'a> {
    /// The pieces of each line, in the order the lines were given.
    pub(crate) lines: Vec<Vec<Pieces>>,
    /// In the order they were applied.
    pub(crate) sets: Vec<AppliedSet<'a>>,
    /// Without the delivery and the extras.
    pub(crate) products_total: i64,
    pub(crate) taken_off: i64,
}

/// The pieces of one product.
struct Held {
    list_price: i64,
    /// The pieces in no set yet.
    left: i64,
    in_sets: VecDeque<Pieces>,
}

/// Prices the cart with its sets and no code. No set applies when with them the order would cost less
/// than the smallest payable amount.
pub(crate) fn price_in_sets<'a>(cart: &Cart<'a>) -> CartInSets<'a> {
    let mut held: HashMap<&str, Held> = HashMap::new();
    for line in cart.lines {
        let of_product = held.entry(line.product_id).or_insert_with(|| Held {
            list_price: line.list_price,
            left: 0,
            in_sets: VecDeque::new(),
        });
        of_product.left += line.quantity;
    }
    let mut applied = apply_sets(&mut held, cart);
    let listed = list_total(cart.lines);
    let mut taken_off: i64 = applied.iter().map(|a| a.taken_off).sum();
    if cart
        .beside
        .is_some_and(|b| listed - taken_off + b < cart.smallest_payable)
    {
        for of_product in held.values_mut() {
            of_product.in_sets.clear();
        }
        applied.clear();
        taken_off = 0;
    }
    CartInSets {
        lines: cart.lines.iter().map(|l| take_line(&mut held, l)).collect(),
        sets: applied,
        products_total: listed - taken_off,
        taken_off,
    }
}

/// Moves pieces into the sets, the highest percentage first. A set that takes nothing off, or that
/// would split the order into more than [`Cart::most_lines`] lines, is passed over.
fn apply_sets<'a>(held: &mut HashMap<&str, Held>, cart: &Cart<'a>) -> Vec<AppliedSet<'a>> {
    let mut in_order: Vec<&ProductSet> = cart.sets.iter().collect();
    in_order.sort_by_key(|s| (Reverse(s.percent), s.id.as_str()));
    // At most this many lines, however the pieces of a product fall on its lines.
    let mut order_lines = cart.lines.len();
    let mut applied = Vec::new();
    for set in in_order {
        let free = |id: &String| held.get(id.as_str()).map_or(0, |h| h.left);
        let whole = set.parts.iter().map(|part| part.iter().map(free).sum::<i64>());
        let times = whole.min().unwrap_or(0);
        if times == 0 {
            continue;
        }
        let chosen: Vec<(&str, i64)> = set.parts.iter().flat_map(|part| dearest(held, part, times)).collect();
        let (mut taken_off, mut split) = (0, 0);
        for (id, quantity) in &chosen {
            let of_product = &held[id];
            taken_off += (of_product.list_price - unit_price(of_product.list_price, set.percent)) * quantity;
            split += usize::from(*quantity < of_product.left);
        }
        if taken_off == 0 || order_lines + split > cart.most_lines {
            continue;
        }
        order_lines += split;
        for (id, quantity) in chosen {
            if let Some(of_product) = held.get_mut(id) {
                of_product.left -= quantity;
                of_product.in_sets.push_back(Pieces {
                    quantity,
                    set: Some(applied.len()),
                    list_price: of_product.list_price,
                    set_price: unit_price(of_product.list_price, set.percent),
                });
            }
        }
        applied.push(AppliedSet { set, times, taken_off });
    }
    applied
}

/// The `wanted` pieces that fill a part: the dearest first, then those of the lower product id.
fn dearest<'s>(held: &HashMap<&str, Held>, part: &'s [String], mut wanted: i64) -> Vec<(&'s str, i64)> {
    let mut free: Vec<(Reverse<i64>, &str, i64)> = part
        .iter()
        .filter_map(|id| {
            held.get(id.as_str())
                .map(|h| (Reverse(h.list_price), id.as_str(), h.left))
        })
        .collect();
    free.sort_unstable();
    let mut chosen = Vec::new();
    for (_, id, left) in free {
        let quantity = left.min(wanted);
        if quantity > 0 {
            chosen.push((id, quantity));
            wanted -= quantity;
        }
    }
    chosen
}

/// The pieces of the next line of a product: those in sets go to its first lines.
fn take_line(held: &mut HashMap<&str, Held>, line: &ListLine<'_>) -> Vec<Pieces> {
    let mut wanted = line.quantity;
    let mut taken = Vec::new();
    if let Some(of_product) = held.get_mut(line.product_id) {
        while wanted > 0 {
            let Some(next) = of_product.in_sets.front_mut() else {
                break;
            };
            let quantity = next.quantity.min(wanted);
            taken.push(Pieces { quantity, ..*next });
            wanted -= quantity;
            next.quantity -= quantity;
            if next.quantity == 0 {
                of_product.in_sets.pop_front();
            }
        }
    }
    if wanted > 0 {
        taken.push(Pieces {
            quantity: wanted,
            set: None,
            list_price: line.list_price,
            set_price: line.list_price,
        });
    }
    taken
}

#[cfg(test)]
#[path = "set_rule_tests.rs"]
pub(crate) mod tests;
