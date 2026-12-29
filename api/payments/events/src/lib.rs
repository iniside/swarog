//! `paymentsevents` — the published event vocabulary of the payments domain, emitted in the transaction that makes the
//! change.
//!
//! **No event carries card data**, the last four digits included: a consumer asks `payments` for them.
//!
//! Evolve additively: a new field needs `#[serde(default)]` or must be `Option`. A new [`MethodChange`] is additive too, as
//! an older consumer reads it as [`MethodChange::Other`]. Anything else is a new version.

use std::sync::LazyLock;

use bus::{define, EventType, HistoryPolicy};
use serde::{Deserialize, Serialize};

/// What became of a saved payment method. On the wire as `"saved"`, `"removed"`, `"expired"` or `"renewed"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MethodChange {
    /// It can be charged from now on.
    Saved,
    /// It can never be charged again.
    Removed,
    /// Its card has run out. A renewal can bring it back.
    Expired,
    /// Its card had run out, and the bank renewed it: it can be charged again.
    Renewed,
    /// A change this process does not know: ask `paymentsapi::SavedMethods::saved_method` for the state.
    #[serde(other)]
    Other,
}

/// A person's payment method changed. At most one event per real change of its state: `Saved` and `Removed` come once for
/// a method, `Expired` and `Renewed` can come again. So a consumer keys on the event, not on `(method_id, change)`, and
/// asks `paymentsapi::SavedMethods::saved_method` for the state. `user_id` is its owner, `provider` where it is kept.
///
/// A card renewed before it ran out is no change here. `Removed` can arrive before `Saved` when a saving settles while the
/// account is being deleted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodChanged {
    pub method_id: String,
    pub user_id: String,
    pub change: MethodChange,
    pub provider: String,
}

pub static METHOD_CHANGED: LazyLock<EventType<MethodChanged>> =
    LazyLock::new(|| define("payments.method_changed", 1, HistoryPolicy::MinRetention { days: 30 }));

/// What became of a charge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargeChange {
    Succeeded,
    /// Declined, and it can no longer be paid.
    Declined,
    /// It waits for the person; the only change here that is no end.
    NeedsCustomer,
    Cancelled,
    /// It never came to a payment.
    NotMade,
    /// It was paid after it had ended another way. The end holds and the money has to go back.
    SucceededLate,
}

/// A charge changed. At most one event per `(charge_id, change)`: a consumer keys on both. `caller` and `key` are the
/// words the charge was asked for with: a consumer takes only those of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChargeChanged {
    pub charge_id: String,
    pub caller: String,
    pub key: String,
    pub user_id: String,
    pub change: ChargeChange,
    pub provider: String,
    /// In minor units.
    pub amount: i64,
    pub currency: String,
}

pub static CHARGE_CHANGED: LazyLock<EventType<ChargeChanged>> =
    LazyLock::new(|| define("payments.charge_changed", 1, HistoryPolicy::MinRetention { days: 30 }));

#[doc(hidden)]
pub fn golden_samples() -> Vec<(&'static str, u32, serde_json::Value)> {
    let charge = ChargeChanged {
        charge_id: "charge-1".to_string(),
        caller: "store".to_string(),
        key: "order-1".to_string(),
        user_id: "user-1".to_string(),
        change: ChargeChange::Succeeded,
        provider: "fake".to_string(),
        amount: 1299,
        currency: "PLN".to_string(),
    };
    let charge = serde_json::to_value(charge).expect("ChargeChanged serializes to json");
    vec![
        ("payments.charge_changed", 1, charge),
        (
            "payments.method_changed",
            1,
            serde_json::to_value(MethodChanged {
                method_id: "method-1".to_string(),
                user_id: "user-1".to_string(),
                change: MethodChange::Saved,
                provider: "fake".to_string(),
            })
            .expect("MethodChanged serializes to json"),
        ),
    ]
}

#[cfg(test)]
mod tests;
