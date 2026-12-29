//! An order as the store tells it to its buyer.

use serde::{Deserialize, Serialize};

use crate::{
    LocalText, MismatchedPayment, OrderCard, OrderCompany, OrderDelivery, OrderRecurring, ProductKind, StockChoice,
    StockDecision, VatBreakdown,
};

/// An order's state: `pending → paid → fulfilled`, `refunded`, `chargeback`, and
/// `cancelled` for a pending order whose checkout expired or whose customer cancelled it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderState {
    Pending,
    Paid,
    Fulfilled,
    Refunded,
    Chargeback,
    Cancelled,
}

/// Why an order needs the operator. `payment_mismatch`: a verified payment whose amount or
/// currency does not match the order; the order is not paid by it and the operator refunds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionReason {
    OutOfStock,
    PaidAfterCancel,
    RefundFailed,
    PaymentMismatch,
}

/// One reason an order needs the operator; `since` is an RFC 3339 timestamp.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attention {
    pub reason: AttentionReason,
    pub since: String,
}

/// One line of an order, priced when the checkout started. `unit_price` is what the customer pays for a
/// piece. `list_price` is its price without the promo code: every line of an order with a `code` has it,
/// also one the code takes nothing off, and no other line does.
///
/// `set` is the `OrderSet::id` of the product set the pieces are in, and `price_before_set` the shop's price
/// of a piece before it: both are there or none. What the set took off a piece is `price_before_set` less
/// `list_price`, or less `unit_price` without a `list_price`. Pieces of one asked line that differ in set or
/// price are neighbouring lines.
///
/// `net_price` and `net_total` are the net amounts of `unit_price` and of that times `quantity`, each rounded on
/// its own; only the lines of an order with a `company` have them.
///
/// `extras` are sold with every piece of the line, at prices beside `unit_price`; absent when there is none and
/// from an older store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderLine {
    pub index: u32,
    pub product_id: String,
    pub kind: ProductKind,
    pub external_ref: String,
    pub title: String,
    pub quantity: i64,
    pub unit_price: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_price: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_before_set: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_price: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_total: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extras: Vec<OrderLineExtra>,
}

/// An extra sold with every piece of an order line, such as an engraving, as it was when the order was made: a
/// later change of the offer changes no order. `unit_price`, in minor units of the order's currency, is for one
/// piece and is 0 when it was free. `text` is what the customer wrote for it, absent for an extra without a text
/// and once the account was deleted. `no_return` says that the customer sends the pieces back only when they are
/// damaged, wrong or not as described.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderLineExtra {
    pub key: String,
    pub names: LocalText,
    pub unit_price: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub no_return: bool,
}

/// The promo code an order was made with, in capitals, as it was then: a later change of the code
/// changes no order. `taken_off` is the sum over the lines of quantity times `list_price` less
/// `unit_price`, always above 0, in minor units of the order's currency.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderCode {
    pub code: String,
    pub percent: i64,
    pub taken_off: i64,
}

/// A product set the order was made with `times` times, as it was then: a later change of the set changes no
/// order. `taken_off` is what it took off the shop's prices, without the code, in minor units of the order's
/// currency; it can be 0 when the code took a piece out of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderSet {
    pub id: String,
    pub name: LocalText,
    pub percent: i64,
    pub times: i64,
    pub taken_off: i64,
}

/// An order. Every line has the order's `source`; `total`, in minor units of `currency`, is the amount
/// due: the sum of the lines and of their extras plus the price of the delivery.
///
/// `number` is a short readable name of the order for people; an order without one is named by `id`.
/// `lines_total` is the sum of the lines at their `unit_price`, and `extras_total` that of their extras, absent
/// for an order without extras and from an older store; `code`, absent for an order without a promo
/// code and from an older store, tells what is already taken off it, and so do `sets`, the product sets it was
/// made with in the order they were applied, absent when there is none. `delivery` is absent for an order made without a method.
/// `payable_until` (RFC 3339) is set only while the order can still be paid.
///
/// The times of what happened to the order are RFC 3339 and absent while it did not happen. They are
/// facts beside `state`: an order paid after its cancel has both times, one refunded and then charged
/// back has both of those. An older store sends none of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    pub id: String,
    pub user_id: String,
    pub source: String,
    pub state: OrderState,
    pub currency: String,
    pub total: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines_total: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extras_total: Option<i64>,
    pub lines: Vec<OrderLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<OrderDelivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// The set of reasons the order needs the operator for: at most one entry per reason, in
    /// reason order; empty when none.
    pub attention: Vec<Attention>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payable_until: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_at: Option<String>,
    /// The name of the provider whose payment paid the order; absent when a saved card was charged for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_provider: Option<String>,
    /// The method that payment was made with, a `PAYMENT_METHOD_*` word, as the provider told it; absent when it
    /// did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled_at: Option<String>,
    /// When a refund of the payment that paid the order was first asked for. Without `refunded_at` the
    /// refund is in progress: a request that failed and waits for the operator is not told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refund_requested_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refunded_at: Option<String>,
    /// When the customer's bank took the payment back; never set by a refund.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charged_back_at: Option<String>,
    /// What was given back so far by partial refunds the provider made, in minor units of `currency`; absent
    /// while there is none. What went to a gift card counts and stays. It shrinks when the provider's part fails later. `state` does not change with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refunded_in_parts: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<OrderCode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sets: Vec<OrderSet>,
    /// What the customer chose while the paid order lacked stock; absent while they chose nothing. It stays
    /// after the order was refunded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_choice: Option<StockChoice>,
    /// The stock choices the store would newly take from the customer now: a recorded one is not among them, nor is
    /// any once a refund stands. It does not know of a sent parcel: `shipping` decides about that. Present, though it may be empty,
    /// for a paid order marked `out_of_stock`; absent for any other and from an older store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_stock_choices: Option<Vec<StockDecision>>,
    /// The payments that came for the order and did not pay it, in the order they came; those given back too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mismatched_payments: Vec<MismatchedPayment>,
    /// The VAT in `total`, at the rates of the lines and the delivery when the order was made; a refund does
    /// not change it. Absent when the rate of a line, or of a delivery that costs something, was not known,
    /// and from an older store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat: Option<VatBreakdown>,
    /// The company the order was made for; absent for a private order and from an older store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company: Option<OrderCompany>,
    /// The request for approval the order was made with, `CompanyApproval::id`; absent for an order made without one
    /// and from an older store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    /// Present for an order a subscription made; absent for any other and from an older store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recurring: Option<OrderRecurring>,
    /// The gift card that pays a part of `total` or all of it, which stays what it is; absent without one and from an
    /// older store. A cancelled order has it until its value is given back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<OrderCard>,
}
