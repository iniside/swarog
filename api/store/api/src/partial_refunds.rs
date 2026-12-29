use serde::{Deserialize, Serialize};

/// Pieces of one order line that are refunded, named by `OrderLine::index`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefundPieces {
    pub index: u32,
    pub quantity: i64,
}

/// Where a partial refund stands. Only the provider's word makes it `Made`.
///
/// No state is surely the last one: a refund can fail after it was made, and one taken as failed waits for
/// an operator when the provider holds it after all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartialRefundState {
    /// The store sends it, or waits for the provider's word.
    Asked,
    Made,
    /// No money moved, or it came back; the amount and the pieces can be asked for again under a new key. A part that went to
    /// a gift card before stays there and is not free again; `store.partial_refund_settled` tells how much.
    Failed,
    /// Its outcome is unknown and the store no longer sends it. The money may have moved: a new key could
    /// refund twice.
    WaitingForOperator,
}

/// A partial refund the store holds. Amounts are minor units of `currency`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialRefund {
    pub id: String,
    pub key: String,
    pub order_id: String,
    pub state: PartialRefundState,
    pub lines_amount: i64,
    pub delivery_amount: i64,
    pub currency: String,
}

/// Why the store did not take a request for a partial refund.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefundRefusal {
    /// The request itself is wrong: a key that is empty or over `MAX_IDEMPOTENCY_KEY_BYTES`, more than
    /// `MAX_CART_LINES` lines, a line named twice, a quantity below 1, a negative amount or none at all.
    Malformed,
    /// The key belongs to a request with other content, accepted or refused, which stands as it was.
    KeyUsed,
    ChargedBack,
    /// The order was never paid, or was cancelled.
    NotPaid,
    /// The whole payment was refunded, or a refund of it was asked for.
    WholeRefund,
    NoSuchLine,
    /// More pieces of a line than are left to refund.
    Quantity,
    /// More than the named pieces cost with their extras not yet given back.
    LinesAmount,
    /// More than is left of the delivery price.
    DeliveryAmount,
    /// More than is left of the payment.
    Amount,
}

/// The store's definite answer to a request for a partial refund.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartialRefundAnswer {
    /// The store holds the refund, asked for now or by an earlier call; `state` is where it stands.
    Accepted {
        refund_id: String,
        state: PartialRefundState,
    },
    /// The store asks for nothing and keeps the refusal under the key: the same request stays refused with the
    /// same reason, also when it would fit later. Asking again takes a new key. `Malformed` and `NoSuchLine`
    /// depend on the request alone and are not kept.
    Refused(RefundRefusal),
    /// Nothing is kept under the key.
    UnknownOrder,
}

/// What became of the request made under a key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartialRefundByKey {
    Accepted(PartialRefund),
    /// Refused for good under this key; no money moves for it.
    Refused(RefundRefusal),
}
