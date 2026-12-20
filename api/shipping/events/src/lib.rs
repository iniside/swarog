//! `shippingevents` — the published event vocabulary of the shipping domain, emitted in the
//! transaction that changes the shipment.
//!
//! **Shipping events carry no address**: the delivery address stays in `shipping`.
//!
//! Evolve additively: a new field needs `#[serde(default)]` or must be `Option`; anything
//! else, a new enum variant included, is a new version.

use std::sync::LazyLock;

use bus::{define, EventType, HistoryPolicy};
use serde::{Deserialize, Serialize};

/// A shipment's status. On the wire as `"awaiting"`, `"shipped"`, `"delivered"` or
/// `"cancelled"`, the same spelling as `shippingapi::ShipmentStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Awaiting,
    Shipped,
    Delivered,
    Cancelled,
}

/// An order's shipment changed status. At most one event per `(order_id, status)`: a consumer
/// keys on both. `user_id` is the buyer; `tracking` is empty when none is recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusChanged {
    pub order_id: String,
    pub user_id: String,
    pub status: Status,
    pub tracking: String,
}

pub static STATUS_CHANGED: LazyLock<EventType<StatusChanged>> =
    LazyLock::new(|| define("shipping.status_changed", 1, HistoryPolicy::MinRetention { days: 30 }));

#[doc(hidden)]
pub fn golden_samples() -> Vec<(&'static str, u32, serde_json::Value)> {
    vec![(
        "shipping.status_changed",
        1,
        serde_json::to_value(StatusChanged {
            order_id: "order-1".to_string(),
            user_id: "user-1".to_string(),
            status: Status::Shipped,
            tracking: "TRACK-1".to_string(),
        })
        .expect("StatusChanged serializes to json"),
    )]
}

#[cfg(test)]
mod tests;
