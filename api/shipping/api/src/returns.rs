//! What a customer asks and reads about the returns of a delivered order.

use serde::{Deserialize, Serialize};

/// Byte cap on the note of a return, trimmed.
pub const MAX_RETURN_NOTE_BYTES: usize = 1000;
/// Most lines one return names, as many as an order can have.
pub const MAX_RETURN_LINES: usize = 50;
/// How many returns a customer can ask for on one order in 24 hours, withdrawn ones included.
pub const MAX_RETURNS_PER_DAY: i64 = 3;

/// The word that starts the message of `Delivery::ask_return`'s `Status::Conflict`, before a colon, when a named line has
/// an extra with `storeapi::OrderLineExtra::no_return` and the reason is none of `Damaged`, `WrongItem` and
/// `NotAsDescribed`. The other lines can be returned for that reason in a return of their own.
pub const RETURN_ONLY_FAULTY: &str = "return_only_faulty";

/// Why the customer returns the products.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReturnReason {
    ChangedMind,
    TooSmall,
    TooLarge,
    NotAsDescribed,
    Damaged,
    WrongItem,
    #[default]
    Other,
}

/// Where a return stands. `Requested`, `Accepted`, `Received` and `RefundAsked` are open. `Refunded` is not
/// surely the last one: a refund that fails later takes the return back to `Received`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReturnState {
    Requested,
    /// The customer can send the parcel.
    Accepted,
    /// The parcel is back.
    Received,
    /// The refund was asked for and is not confirmed yet.
    RefundAsked,
    Refunded,
    Rejected,
    /// The customer took the request back.
    Withdrawn,
    /// The operator ended it without a refund.
    Closed,
    /// The whole payment was refunded or charged back, so there is nothing left to give back here.
    Stopped,
}

/// Pieces of one order line, named by the `index` the store gave the line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnPieces {
    pub index: u32,
    pub quantity: i64,
}

/// What a customer asks to return. A body that leaves out `lines` or `reason` is refused.
///
/// `lines` names 1 to `MAX_RETURN_LINES` lines of the order, each once and with a quantity from 1. `note` is trimmed
/// and a blank one is none; it is capped at `MAX_RETURN_NOTE_BYTES` and may hold newlines and tabs, but no other
/// control character and no invisible one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnRequest {
    pub lines: Vec<ReturnPieces>,
    pub reason: ReturnReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One state a return took and when, RFC 3339 in UTC. `text` is what was written with it: with `Requested` the
/// note of the one who opened the return, with the others the operator's text to the customer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnChange {
    pub state: ReturnState,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// One return. `changes` holds the states it took, the oldest first, without a refund that store refused to ask the
/// payment provider for; an older process shows that one as `RefundAsked` and `Received` again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderReturn {
    pub id: String,
    pub order_id: String,
    pub state: ReturnState,
    pub reason: ReturnReason,
    pub lines: Vec<ReturnPieces>,
    pub changes: Vec<ReturnChange>,
    /// What was given back for this return, in minor units of the order's currency, the delivery price included.
    /// Present only while store says that the refund is made: absent before that and again when it failed later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refunded: Option<i64>,
    /// Whether the shop opened the return for the customer; absent from an older process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_by_shop: Option<bool>,
}

/// The returns of one order, the newest first, and whether another can be asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderReturns {
    /// The last day to ask for a return, `YYYY-MM-DD` and in UTC to its end; absent while the order is not
    /// delivered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_day: Option<String>,
    /// Whether the order is delivered, the last day has not passed, no return is open and the whole payment was
    /// not given back. The pieces left and the daily limit are checked only when a return is asked for.
    pub can_ask: bool,
    /// The pieces that cannot be returned again: those in returns not rejected, withdrawn or closed.
    pub held: Vec<ReturnPieces>,
    pub returns: Vec<OrderReturn>,
}
