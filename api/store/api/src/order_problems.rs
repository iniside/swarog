use serde::{Deserialize, Serialize};

use crate::Order;

/// What the customer chose for a paid order that lacks stock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StockDecision {
    Wait,
    /// The whole order's money back. Final.
    Refund,
}

/// The customer's standing choice for a paid order that lacks stock. `chosen_at` (RFC 3339) is when this
/// `decision` was made; `revision` starts at 1 and grows by one with each change of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockChoice {
    pub decision: StockDecision,
    pub chosen_at: String,
    pub revision: i64,
}

/// Where a payment that did not match its order stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MismatchState {
    /// The store holds it and nobody asked for its return.
    Held,
    /// Its return was asked for, by the customer or an operator, and the provider has not confirmed it. One that
    /// failed and waits for an operator is told the same.
    Asked,
    Returned,
}

/// A payment that came for an order and did not pay it: of another amount or currency, or a second one.
/// `amount` is what was received, in minor units of `currency`, which may not be the order's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MismatchedPayment {
    pub amount: i64,
    pub currency: String,
    pub state: MismatchState,
}

/// What the customer asks for on an order with a problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemChoice {
    /// Wait for the missing goods of a paid order.
    Wait,
    /// The whole money back for a paid order that lacks stock.
    Refund,
    /// Every mismatched payment an unpaid order holds, back the way it came. The order can still be paid.
    ReturnMismatched,
}

/// Why the store did not take a choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemRefusal {
    /// `Wait` or `Refund` for an order that is not paid.
    NotPaid,
    Fulfilled,
    ChargedBack,
    /// The paid order does not lack stock.
    NotShort,
    /// The customer already chose the money back, which is final.
    RefundChosen,
    /// A refund of the payment, whole or in part, was asked for or made by somebody else.
    RefundBegun,
    /// `ReturnMismatched` for an unpaid order that holds no mismatched payment.
    NoMismatch,
    /// `ReturnMismatched` for an order that was paid: a payment beside that one is the operator's.
    AlreadyPaid,
}

/// The store's definite answer to a customer's choice.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemAnswer {
    /// The choice is recorded, now or by an earlier call, with the refunds it needs asked for. The order is as it
    /// reads after that.
    Accepted(Box<Order>),
    /// Nothing changed.
    Refused(ProblemRefusal),
    /// The store has no such order, or it is another user's: the two are not told apart.
    UnknownOrder,
}
