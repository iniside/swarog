//! `paymentsevents` — the published event vocabulary of the payments domain, emitted in the transaction that makes the
//! change.
//!
//! **No event carries card data**, the last four digits included: a consumer asks `payments` for them.
//!
//! Evolve additively: a new field needs `#[serde(default)]` or must be `Option`; anything else, a new enum variant
//! included, is a new version.

use std::sync::LazyLock;

use bus::{define, EventType, HistoryPolicy};
use serde::{Deserialize, Serialize};

/// What became of a saved payment method. On the wire as `"saved"`, `"removed"` or `"expired"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MethodChange {
    /// It can be charged from now on.
    Saved,
    /// It can never be charged again.
    Removed,
    /// Its card has run out.
    Expired,
}

/// A person's payment method changed. At most one event per `(method_id, change)`: a consumer keys on both. `user_id` is
/// its owner, `provider` where it is kept.
///
/// `Removed` can arrive before `Saved` when a saving settles while the account is being deleted: who hears it asks
/// `paymentsapi::SavedMethods::saved_method`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodChanged {
    pub method_id: String,
    pub user_id: String,
    pub change: MethodChange,
    pub provider: String,
}

pub static METHOD_CHANGED: LazyLock<EventType<MethodChanged>> =
    LazyLock::new(|| define("payments.method_changed", 1, HistoryPolicy::MinRetention { days: 30 }));

#[doc(hidden)]
pub fn golden_samples() -> Vec<(&'static str, u32, serde_json::Value)> {
    vec![(
        "payments.method_changed",
        1,
        serde_json::to_value(MethodChanged {
            method_id: "method-1".to_string(),
            user_id: "user-1".to_string(),
            change: MethodChange::Saved,
            provider: "fake".to_string(),
        })
        .expect("MethodChanged serializes to json"),
    )]
}

#[cfg(test)]
mod tests;
