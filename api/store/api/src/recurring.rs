//! Orders a subscription makes for a person who is not there: what one costs, opening it and giving it up.

use serde::{Deserialize, Serialize};

use crate::{Order, VatBreakdown};

/// The largest discount of a recurring order, in per cent.
pub const MAX_RECURRING_DISCOUNT: i64 = 50;

/// What each order of a subscription holds: one product and its delivery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecurringCart {
    pub product_id: String,
    pub quantity: i64,
    /// Per cent off the public price of a piece, `0..=MAX_RECURRING_DISCOUNT`.
    pub discount_percent: i64,
    /// The key of a `DeliveryMethod` that brings the parcel to an address.
    pub delivery_method: String,
}

/// What a recurring order would cost now, in minor units of `currency`. `unit_price` is `list_price` less the discount,
/// rounded to the nearest unit. The delivery is priced by `DeliveryMethod::price_for` the products at `unit_price`.
/// `vat` is absent when the rate of the product, or of a delivery that costs something, is not known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecurringPrice {
    pub currency: String,
    pub list_price: i64,
    pub unit_price: i64,
    pub products_total: i64,
    pub delivery: i64,
    pub total: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat: Option<VatBreakdown>,
}

/// Why no recurring order is made. Nothing is held and nothing was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecurringRefusal {
    /// Unknown products too.
    NotOnSale,
    /// Never told by a price, which does not look at the stock.
    OutOfStock,
    /// The delivery method is unknown, off, in another currency or not to an address.
    NoDelivery,
    /// The order would cost less than `least`, the smallest total that can be paid.
    TotalTooSmall {
        least: i64,
    },
    /// The order would cost `total`, which is more than `most_total`.
    TotalHigher {
        total: i64,
    },
    /// The person's key belongs to another order.
    KeyUsed,
    AccountDeleted,
}

#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecurringPriceAnswer {
    Price(RecurringPrice),
    Refused(RecurringRefusal),
}

#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecurringOrderAnswer {
    /// The order of the key as it stands now, made by this call or an earlier one; it may have ended since.
    Order(Box<Order>),
    Refused(RecurringRefusal),
}

/// Why the bank declined a charge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargeDecline {
    NoFunds,
    /// The card has run out.
    Expired,
    /// The bank gives no reason, or one without a word here.
    Refused,
}

/// Why a saved method was not charged. The order is open as before, and another method can be charged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargeRefusal {
    /// Unknown, removed, or another person's.
    NoSuchMethod,
    MethodExpired,
    AccountDeleted,
    /// No saved method can be charged for this order, as when its total is too large.
    NotChargeable,
}

/// Where the charge of a recurring order stands.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecurringCharge {
    /// It is not known yet how the charge ended: ask again. The order and its stock are held for as long as that takes.
    Charging,
    /// The order was paid, by this charge or by the customer, whatever became of it since.
    Paid,
    /// The bank wants the customer. The charge is surely cancelled, and the customer can pay the order as any other until
    /// its `payable_until`, three days from then.
    ByHand,
    /// Nothing is charged: the customer opened a checkout of the order.
    CheckoutOpen,
    /// The order ended unpaid; `declined` is there when the bank declined the charge. Before another order is made for the
    /// same thing, `RecurringOrders::give_up_recurring_order` has to answer `RecurringGiveUp::GivenUp`.
    GivenUp {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        declined: Option<ChargeDecline>,
    },
    Refused(ChargeRefusal),
    /// The store has no such recurring order.
    UnknownOrder,
}

/// Where a recurring order stands after it was asked to be given up.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecurringGiveUp {
    /// The order is cancelled, and no charge or checkout can pay it any more.
    GivenUp,
    /// The order can still be paid: its provider has not confirmed that its checkout is closed or its charge cancelled.
    /// Ask again; the next answer may be `Paid`.
    Closing,
    /// The order was paid, whatever became of it since. Nothing changed.
    Paid,
    /// The store has no such recurring order.
    UnknownOrder,
}

/// That an order came from a subscription, and the discount it was made with. `list_price` is the public price of a
/// piece then; its line has the lowered `unit_price`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderRecurring {
    pub percent: i64,
    pub list_price: i64,
    /// Whether a saved card is being charged for the order. Without it a pending order that has no `payable_until` was not
    /// paid in time. Absent from an older store, which tells the two apart by nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charging: Option<bool>,
}
