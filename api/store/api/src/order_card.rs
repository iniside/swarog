//! A gift card on an order that is not paid yet.

use serde::{Deserialize, Serialize};

/// The words a refusal of `Storefront::put_card_on_order`, `Storefront::take_card_off_order` and
/// `Storefront::pay_order_with_card` starts with, as with `CHECKOUT_TOTAL_CHANGED`; the status is `Status::Conflict` where nothing else is said. The `METHOD_CHANGE_*` words come
/// too, when the open checkout of the order cannot be closed: the card then stays as it was.
///
/// A card is being put on the order or taken off it by another call, or one taken off is still being given back. Try again
/// in a moment. `Storefront::begin_payment` answers it too.
pub const GIFT_CARD_CHANGING: &str = "gift_card_changing";
/// The gift cards gave no answer, with `Status::Unavailable`. The order cannot be paid until the same call is repeated, the
/// card is taken off or some minutes have passed.
pub const GIFT_CARD_NO_ANSWER: &str = "gift_card_no_answer";
/// The order is paid, cancelled or out of time.
pub const GIFT_CARD_ORDER_NOT_OPEN: &str = "order_not_open";
/// The order is for a company.
pub const GIFT_CARD_ORDER_OF_COMPANY: &str = "order_of_company";
/// The order was made by a subscription.
pub const GIFT_CARD_ORDER_RECURRING: &str = "order_recurring";
/// The order costs nothing. `Storefront::begin_payment` answers it when the card on the order covers all of it.
pub const NOTHING_TO_PAY: &str = "nothing_to_pay";
/// Another card is on the order: take it off first.
pub const GIFT_CARD_ANOTHER: &str = "another_gift_card";
/// The operator has gift cards switched off.
pub const GIFT_CARDS_OFF: &str = "gift_cards_off";
/// The caller has no such card.
pub const GIFT_CARD_UNKNOWN: &str = "no_such_gift_card";
/// The operator stopped the card.
pub const GIFT_CARD_BLOCKED: &str = "gift_card_blocked";
/// The card is closed for good.
pub const GIFT_CARD_CLOSED: &str = "gift_card_closed";
/// The card is in another currency than the order.
pub const GIFT_CARD_OTHER_CURRENCY: &str = "gift_card_other_currency";
/// Nothing is left on the card, or so little of the order that the rest could not be paid another way.
pub const GIFT_CARD_EMPTY: &str = "gift_card_empty";
/// No gift card is on the order, or the one that is leaves something to pay: the answer of
/// `Storefront::pay_order_with_card` alone.
pub const GIFT_CARD_NOT_ENOUGH: &str = "gift_card_not_enough";

/// How a gift card stands on an order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderCardState {
    /// It is being put on and pays nothing yet. The order cannot be paid meanwhile.
    Adding,
    /// It pays `OrderCard::amount`.
    On,
    /// It is being taken off and still pays. The order cannot be paid meanwhile.
    Removing,
    /// A state this process does not know.
    #[serde(other)]
    Other,
}

/// The gift card on an order. Amounts are in minor units of the order's currency.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderCard {
    /// The id the gift cards know it by.
    pub card_id: String,
    /// What people call the card by; absent until it is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    pub state: OrderCardState,
    /// What the card pays of `Order::total`; absent until it is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<i64>,
    /// `Order::total` less `amount`: what is paid another way, 0 when the card covers all.
    pub left_to_pay: i64,
    /// What of `Order::refunded_in_parts` went back to the card, 0 included; absent without partial refunds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refunded_in_parts: Option<i64>,
}
