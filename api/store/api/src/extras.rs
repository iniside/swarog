//! Extras: what a customer adds to the pieces of a cart line for a price, such as an engraving or a gift wrap.

use serde::{Deserialize, Serialize};

use crate::LocalText;

/// Most extras of one cart line.
pub const MAX_LINE_EXTRAS: usize = 10;

/// Why an extra cannot be had: the fixed words of `ExtraRefusal::reason`, and those that start the message of a checkout
/// refused for it, as with `CHECKOUT_TOTAL_CHANGED`.
///
/// There is no such extra, or it is switched off.
pub const EXTRA_NOT_OFFERED: &str = "extra_not_offered";
/// It is offered, but not with this product.
pub const EXTRA_NOT_FOR_PRODUCT: &str = "extra_not_for_product";
/// It is in another currency than the product.
pub const EXTRA_OTHER_CURRENCY: &str = "extra_other_currency";
/// The line names it already. The first one counts.
pub const EXTRA_TWICE: &str = "extra_twice";
/// The text is longer than the extra takes, has a character it cannot have, or the extra takes none. A text is one
/// line of letters, digits, spaces and simple punctuation; the spaces around it do not count.
pub const EXTRA_TEXT_WRONG: &str = "extra_text_wrong";
/// The extra needs a text and has none, or a blank one. A quote never says it.
pub const EXTRA_TEXT_MISSING: &str = "extra_text_missing";

/// The call takes no extras at all: the word that starts the message of its `Status::Invalid`.
pub const EXTRAS_NOT_TAKEN: &str = "extras_not_taken";

/// An extra asked for with every piece of a cart line. `text` is what the customer wrote for an extra that takes a
/// text; `Debug` leaves it out, so that no log has it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineExtra {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl std::fmt::Debug for LineExtra {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LineExtra")
            .field("key", &self.key)
            .field("text", &self.text.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// An extra that a quote counts on a line. `price` is for one piece and `total` for all pieces of the line, gross, in
/// minor units of the quote's currency. With `no_return` the customer can send the piece back only when it is damaged,
/// wrong or not as described.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotedExtra {
    pub key: String,
    pub names: LocalText,
    pub price: i64,
    pub total: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_return: bool,
}

/// An asked extra that a quote does not count. `key` is as it was asked and `reason` one of the `EXTRA_*` words.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraRefusal {
    pub key: String,
    pub reason: String,
}

/// An extra a customer can add to some variants of a family now: those of `product_ids`, in id order, which are all in
/// `currency`. `price` is for one piece, gross, in minor units, and `vat_rate_bp` its rate in basis points.
///
/// `text_max` is how many characters the customer can write; it is absent for an extra without a text. `no_return` is
/// as in `QuotedExtra`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FamilyExtra {
    pub key: String,
    pub names: LocalText,
    pub description: LocalText,
    pub price: i64,
    pub currency: String,
    pub vat_rate_bp: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_max: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_return: bool,
    pub product_ids: Vec<String>,
}

#[cfg(test)]
#[path = "extras_tests.rs"]
mod tests;
