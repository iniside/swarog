//! What the extras of an order's lines, such as an engraving, mean for a return.

use opsapi::Error;
use shippingapi::{ReturnReason, RETURN_ONLY_FAULTY};
use storeapi::OrderLine;

use crate::order_mail_extras::extra_name;
use crate::order_mail_text::{clean, money};

/// Byte cap on the text of an extra on a form, above what store lets a customer write.
const MAX_WRITTEN_BYTES: usize = 400;

/// What was paid for one piece of the line with its extras, in minor units of the order's currency.
pub(crate) fn paid_for_piece(line: &OrderLine) -> i64 {
    line.extras
        .iter()
        .fold(line.unit_price, |sum, e| sum.saturating_add(e.unit_price))
}

/// Whether the customer sends pieces of the line back only when they are faulty.
pub(crate) fn only_faulty(line: &OrderLine) -> bool {
    line.extras.iter().any(|e| e.no_return)
}

/// Whether the reason is a fault of the piece or of the shop, for which any line comes back.
fn is_fault(reason: ReturnReason) -> bool {
    match reason {
        ReturnReason::Damaged | ReturnReason::WrongItem | ReturnReason::NotAsDescribed => true,
        ReturnReason::ChangedMind | ReturnReason::TooSmall | ReturnReason::TooLarge | ReturnReason::Other => false,
    }
}

/// Refuses a customer's return of `lines` for a `reason` that one of them does not come back for.
pub(crate) fn check_reason(reason: ReturnReason, lines: &[&OrderLine]) -> Result<(), Error> {
    if is_fault(reason) {
        return Ok(());
    }
    match lines.iter().find(|l| only_faulty(l)) {
        Some(line) => Err(Error::conflict(format!(
            "{RETURN_ONLY_FAULTY}: line {} of the order comes back only when it is damaged, wrong or not as described",
            line.index + 1
        ))),
        None => Ok(()),
    }
}

/// The extras of one piece of the line by name, each with what the customer wrote when `with_texts`.
pub(crate) fn extras_of_piece(line: &OrderLine, with_texts: bool) -> Vec<String> {
    line.extras
        .iter()
        .map(|e| {
            let name = extra_name(e, false);
            match e.text.as_deref().filter(|t| with_texts && !t.is_empty()) {
                Some(text) => format!("{name} \"{}\"", clean(text, MAX_WRITTEN_BYTES)),
                None => name,
            }
        })
        .collect()
}

/// The extras of a line as an operator reads them, each with its price and its text; empty without any.
pub(crate) fn told_to_operator(line: &OrderLine, currency: &str) -> String {
    if line.extras.is_empty() {
        return String::new();
    }
    let told: Vec<String> = line
        .extras
        .iter()
        .map(|e| {
            let name = extra_name(e, false);
            let price = money(i128::from(e.unit_price), currency, false);
            match &e.text {
                Some(text) => format!("{name} {price} \"{}\"", clean(text, MAX_WRITTEN_BYTES)),
                None => format!("{name} {price}"),
            }
        })
        .collect();
    let rule = if only_faulty(line) {
        " The customer can ask for this only when it is damaged, wrong or not as described."
    } else {
        ""
    };
    format!(" With {}.{rule}", told.join(", "))
}
