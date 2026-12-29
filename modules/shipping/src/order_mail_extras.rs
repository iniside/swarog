//! The rows of an order mail for the extras of the lines, such as an engraving. No row has the text a customer wrote.

use storeapi::{Order, OrderLine, OrderLineExtra};

use crate::order_mail_text::{clean, money};

/// Byte cap on an extra's name in a mail.
const MAX_EXTRA_NAME_BYTES: usize = 80;
/// Most extras a mail writes one by one: the body has a limit, and an order can have hundreds.
pub(crate) const MAX_EXTRA_ROWS: usize = 50;

/// The name of an extra in the language, or in the other one when it has none.
pub(crate) fn extra_name(extra: &OrderLineExtra, polish: bool) -> String {
    let (first, second) = if polish {
        (&extra.names.pl, &extra.names.en)
    } else {
        (&extra.names.en, &extra.names.pl)
    };
    let name = first.as_deref().or(second.as_deref()).unwrap_or(&extra.key);
    clean(name, MAX_EXTRA_NAME_BYTES)
}

/// How the extras of the order are written: each under its line, or as one sum when they are too many.
pub(crate) struct ExtraRows<'a> {
    order: &'a Order,
    polish: bool,
    one_by_one: bool,
}

impl<'a> ExtraRows<'a> {
    pub(crate) fn new(order: &'a Order, polish: bool) -> ExtraRows<'a> {
        let count: usize = order.lines.iter().map(|l| l.extras.len()).sum();
        ExtraRows {
            order,
            polish,
            one_by_one: count <= MAX_EXTRA_ROWS,
        }
    }

    fn amount(&self, minor: i128) -> String {
        money(minor, &self.order.currency, self.polish)
    }

    /// The rows under `quantity` pieces of `line`.
    pub(crate) fn under(&self, line: &OrderLine, quantity: i64) -> String {
        if !self.one_by_one {
            return String::new();
        }
        let row = |e: &OrderLineExtra| {
            let name = extra_name(e, self.polish);
            let each = self.amount(i128::from(e.unit_price));
            let sum = self.amount(i128::from(quantity) * i128::from(e.unit_price));
            if self.polish {
                format!("  + {name}, {quantity} szt. po {each}: {sum}\n")
            } else {
                format!("  + {name}, {quantity} at {each} each: {sum}\n")
            }
        };
        line.extras.iter().map(row).collect()
    }

    /// The row for all extras of the order when they are not written one by one.
    pub(crate) fn sum(&self) -> String {
        if self.one_by_one {
            return String::new();
        }
        let sum = self
            .order
            .lines
            .iter()
            .flat_map(|l| {
                l.extras
                    .iter()
                    .map(|e| i128::from(l.quantity) * i128::from(e.unit_price))
            })
            .fold(0_i128, i128::saturating_add);
        let label = if self.polish {
            "Dodatki do produktów"
        } else {
            "Extras of the products"
        };
        format!("{label}: {}\n", self.amount(sum))
    }
}

#[cfg(test)]
#[path = "order_mail_extras_tests.rs"]
mod tests;
