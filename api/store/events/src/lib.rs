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

/// An order was paid (a verified provider event or `status()` answer). Every line is priced
/// in `currency`; `total` is in minor units of `currency`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderPaid {
    pub order_id: String,
    pub user_id: String,
    pub currency: String,
    pub total: i64,
    pub lines: Vec<Line>,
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

#[doc(hidden)]
pub fn golden_samples() -> Vec<(&'static str, u32, serde_json::Value)> {
    vec![
        (
            "store.order_paid",
            1,
            serde_json::to_value(OrderPaid {
                order_id: "order-1".to_string(),
                user_id: "user-1".to_string(),
                currency: "PLN".to_string(),
                total: 9_998,
                lines: sample_lines(),
            })
            .expect("OrderPaid serializes to json"),
        ),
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
