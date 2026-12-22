//! `storeevents` — the published event vocabulary of the store domain, emitted in the
//! transaction that changes the order.
//!
//! **Store events carry no address**: the delivery address is `shipping`'s.
//!
//! Evolve additively: a new field needs `#[serde(default)]` or must be `Option`; anything
//! else, a new enum variant included, is a new version.

use std::sync::LazyLock;

use bus::{define, EventType, HistoryPolicy};
use serde::{Deserialize, Serialize};

/// One order line. `kind` is the product's fulfillment kind (`"physical"` today; a
/// consumer skips kinds it does not handle). `unit_price` is in minor units.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub index: u32,
    pub product_id: String,
    pub kind: String,
    pub source: String,
    pub external_ref: String,
    pub quantity: i64,
    pub unit_price: i64,
}

/// The delivery a paid order was placed with. `title` is the method's Polish name; `price`, in minor
/// units, is what the order paid for it, 0 when it was free. `erp_ref` is the reference of the ERP
/// product it is sold as.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub key: String,
    pub title: String,
    pub price: i64,
    #[serde(default)]
    pub erp_ref: Option<String>,
}

/// An order was paid (a verified provider event or `status()` answer). Every line is priced
/// in `currency`; `total`, in minor units of `currency`, is the sum of the lines plus the price of
/// `delivery`, which is `null` when the order has none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderPaid {
    pub order_id: String,
    pub user_id: String,
    pub currency: String,
    pub total: i64,
    pub lines: Vec<Line>,
    #[serde(default)]
    pub delivery: Option<Delivery>,
}

/// Why a paid order was reversed. On the wire as `"refund"` or `"chargeback"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefundReason {
    Refund,
    Chargeback,
}

/// A paid order was refunded or charged back; every line is priced in the paid order's
/// currency. At most one event per `(order_id, reason)`: a refund and a later chargeback of
/// one order are two events, so a consumer keys on both.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderRefunded {
    pub order_id: String,
    pub reason: RefundReason,
    pub lines: Vec<Line>,
}

pub static ORDER_PAID: LazyLock<EventType<OrderPaid>> =
    LazyLock::new(|| define("store.order_paid", 1, HistoryPolicy::MinRetention { days: 30 }));

pub static ORDER_REFUNDED: LazyLock<EventType<OrderRefunded>> =
    LazyLock::new(|| define("store.order_refunded", 1, HistoryPolicy::MinRetention { days: 30 }));

fn sample_lines() -> Vec<Line> {
    vec![Line {
        index: 0,
        product_id: "product-1".to_string(),
        kind: "physical".to_string(),
        source: "erp".to_string(),
        external_ref: "SKU-1".to_string(),
        quantity: 2,
        unit_price: 4_999,
    }]
}

fn sample_paid(delivery: Option<Delivery>) -> serde_json::Value {
    let total = 9_998 + delivery.as_ref().map_or(0, |d| d.price);
    serde_json::to_value(OrderPaid {
        order_id: "order-1".to_string(),
        user_id: "user-1".to_string(),
        currency: "PLN".to_string(),
        total,
        lines: sample_lines(),
        delivery,
    })
    .expect("OrderPaid serializes to json")
}

fn sample_delivery(erp_ref: Option<String>) -> Delivery {
    Delivery {
        key: "courier".to_string(),
        title: "Kurier".to_string(),
        price: 1_900,
        erp_ref,
    }
}

#[doc(hidden)]
pub fn golden_samples() -> Vec<(&'static str, u32, serde_json::Value)> {
    vec![
        (
            "store.order_paid",
            1,
            sample_paid(Some(sample_delivery(Some("DELIVERY".to_string())))),
        ),
        ("store.order_paid", 1, sample_paid(Some(sample_delivery(None)))),
        ("store.order_paid", 1, sample_paid(None)),
        (
            "store.order_refunded",
            1,
            serde_json::to_value(OrderRefunded {
                order_id: "order-1".to_string(),
                reason: RefundReason::Chargeback,
                lines: sample_lines(),
            })
            .expect("OrderRefunded serializes to json"),
        ),
    ]
}

#[cfg(test)]
mod tests;
