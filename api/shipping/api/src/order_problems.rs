//! What a customer decides about an order with a problem, and why it is refused.

use serde::{Deserialize, Serialize};

/// What the customer asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemChoice {
    /// Wait for the missing goods of a paid order.
    Wait,
    /// The whole money back for a paid order that lacks stock. Final.
    Refund,
    /// Every mismatched payment an unpaid order holds, back the way it came. The order can still be paid.
    ReturnMismatched,
}

/// Why a choice is refused: the message of the `Status::Conflict` starts with one of these `PROBLEM_*` words and
/// a colon. A newer server may answer a word not listed here.
///
/// The parcel was sent or delivered.
pub const PROBLEM_ALREADY_SENT: &str = "already_sent";
/// `Wait` or `Refund` for an order that is not paid.
pub const PROBLEM_NOT_PAID: &str = "not_paid";
/// The store has the order as done.
pub const PROBLEM_FULFILLED: &str = "fulfilled";
/// The customer's bank took the payment back.
pub const PROBLEM_CHARGED_BACK: &str = "charged_back";
/// The paid order does not lack stock, or no longer.
pub const PROBLEM_NOT_SHORT: &str = "not_short";
/// The customer already chose the money back.
pub const PROBLEM_REFUND_CHOSEN: &str = "refund_chosen";
/// A refund, whole or in part, was asked for or made by somebody else.
pub const PROBLEM_REFUND_BEGUN: &str = "refund_begun";
/// `ReturnMismatched` for an unpaid order that holds no mismatched payment.
pub const PROBLEM_NO_MISMATCH: &str = "no_mismatch";
/// `ReturnMismatched` for an order that was paid: the operator returns a payment beside that one.
pub const PROBLEM_ALREADY_PAID: &str = "already_paid";
