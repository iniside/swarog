//! `paymentsevents` — the published event vocabulary of the payments domain, emitted in the transaction that makes the
//! change.
//!
//! **No event carries card data**, the last four digits included: a consumer asks `payments` for them.
//!
//! Evolve additively: a new field needs `#[serde(default)]` or must be `Option`. A new [`MethodChange`], [`ScheduleChange`],
//! [`ReversalKind`], [`ReversalState`] or [`PayoutState`] is additive too, as an older consumer reads it as `Other`. Anything else is a new version.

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

/// How money of a charge went back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReversalKind {
    Refund,
    /// The bank took it back for the person.
    Dispute,
    /// A kind this process does not know: ask `paymentsapi::Charges::charge_by_key`.
    #[serde(other)]
    Other,
}

/// What became of a refund (`Made`, `Failed`) or a dispute (`Opened`, `Won`, `Lost`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReversalState {
    Made,
    /// It was never made, or it was made and the money came back.
    Failed,
    /// The bank has taken the money and decides.
    Opened,
    /// The money is back with us.
    Won,
    Lost,
    /// A state this process does not know: ask `paymentsapi::Charges::charge_by_key`.
    #[serde(other)]
    Other,
}

/// A refund or a dispute of a charge changed its state. The states between two looks at the provider are not told, so a dispute can be
/// told as `Lost` first, and a state can come again: a consumer keys on the event and asks
/// `paymentsapi::Charges::charge_by_key` for what holds. `caller` and `key` are the words the charge was asked for with: a consumer takes only
/// those of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChargeReversed {
    pub charge_id: String,
    pub caller: String,
    pub key: String,
    pub user_id: String,
    pub kind: ReversalKind,
    pub state: ReversalState,
    /// The key the caller asked for the refund with; `None` for a dispute and for a refund made at the provider.
    #[serde(default)]
    pub refund_key: Option<String>,
    /// The provider's reference of the refund or dispute; `None` for a refund that was never made.
    #[serde(default)]
    pub reference: Option<String>,
    pub provider: String,
    /// Of this refund or dispute, in minor units.
    pub amount: i64,
    pub currency: String,
    /// What is gone of the whole charge now: refunds made and disputes not won.
    pub returned: i64,
}

pub static CHARGE_REVERSED: LazyLock<EventType<ChargeReversed>> =
    LazyLock::new(|| define("payments.charge_reversed", 1, HistoryPolicy::MinRetention { days: 30 }));

/// A date of a schedule has come. One event per `(schedule_id, period)`. `caller` and `reference` are the words the schedule was started
/// with: a consumer takes only those of its own. Nothing was charged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodDue {
    pub schedule_id: String,
    pub caller: String,
    pub reference: String,
    pub user_id: String,
    /// The method the schedule had then.
    pub method_id: String,
    pub period: i64,
    /// The date it was due, as `2027-01-31`: today, or earlier when it could not be told in time.
    pub day: String,
    /// How many dates before it were due too and are never told, since the last period told.
    pub skipped: i64,
    pub next_day: String,
    /// The time zone the days are of.
    pub zone: String,
}

pub static PERIOD_DUE: LazyLock<EventType<PeriodDue>> =
    LazyLock::new(|| define("payments.period_due", 1, HistoryPolicy::MinRetention { days: 30 }));

/// What became of the method of a schedule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleChange {
    /// It can never be charged again: the schedule tells no period until it is given another one.
    MethodRemoved,
    /// Its card has run out: the schedule tells no period until it is given another one or the bank renews it.
    MethodExpired,
    /// The bank renewed its card: periods are told again.
    MethodRenewed,
    /// A change this process does not know: ask `paymentsapi::Schedules::schedule` for the state.
    #[serde(other)]
    Other,
}

/// A schedule that has not ended lost its method or can use it again. As the changes of a method, these can repeat: a consumer keys on the
/// event. What the caller changed itself, and the end with the account, are not told.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleChanged {
    pub schedule_id: String,
    pub caller: String,
    pub reference: String,
    pub user_id: String,
    pub method_id: String,
    pub change: ScheduleChange,
}

pub static SCHEDULE_CHANGED: LazyLock<EventType<ScheduleChanged>> =
    LazyLock::new(|| define("payments.schedule_changed", 1, HistoryPolicy::MinRetention { days: 30 }));

/// How a payout stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayoutState {
    /// Its lines are not all here, or do not add up to its net.
    Reading,
    /// All its lines are here and add up to its net.
    Closed,
    /// The bank did not take it or it was cancelled, also after `Closed`, and for good.
    Failed,
    /// A state this process does not know: ask `paymentsapi::Payouts::payout`.
    #[serde(other)]
    Other,
}

/// A payout is new, or its state or the reason why it does not close changed. So `Reading` can come many times: a consumer keys on the
/// event and asks `paymentsapi::Payouts::payout` how the payout stands, the reason included.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayoutChanged {
    pub payout_id: String,
    pub provider: String,
    pub state: PayoutState,
}

pub static PAYOUT_CHANGED: LazyLock<EventType<PayoutChanged>> =
    LazyLock::new(|| define("payments.payout_changed", 1, HistoryPolicy::MinRetention { days: 30 }));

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
    let refund = ChargeReversed {
        charge_id: "charge-1".to_string(),
        caller: "store".to_string(),
        key: "order-1".to_string(),
        user_id: "user-1".to_string(),
        kind: ReversalKind::Refund,
        state: ReversalState::Made,
        refund_key: Some("refund-1".to_string()),
        reference: Some("re-1".to_string()),
        provider: "fake".to_string(),
        amount: 500,
        currency: "PLN".to_string(),
        returned: 500,
    };
    let without_references = ChargeReversed {
        state: ReversalState::Failed,
        refund_key: None,
        reference: None,
        returned: 0,
        ..refund.clone()
    };
    let reversed = |sample: &ChargeReversed| serde_json::to_value(sample).expect("ChargeReversed serializes to json");
    vec![
        ("payments.charge_changed", 1, charge),
        ("payments.charge_reversed", 1, reversed(&refund)),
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
        (
            "payments.period_due",
            1,
            serde_json::to_value(PeriodDue {
                schedule_id: "schedule-1".to_string(),
                caller: "subscriptions".to_string(),
                reference: "subscription-1".to_string(),
                user_id: "user-1".to_string(),
                method_id: "method-1".to_string(),
                period: 2,
                day: "2027-01-31".to_string(),
                skipped: 0,
                next_day: "2027-02-28".to_string(),
                zone: "Europe/Warsaw".to_string(),
            })
            .expect("PeriodDue serializes to json"),
        ),
        (
            "payments.schedule_changed",
            1,
            serde_json::to_value(ScheduleChanged {
                schedule_id: "schedule-1".to_string(),
                caller: "subscriptions".to_string(),
                reference: "subscription-1".to_string(),
                user_id: "user-1".to_string(),
                method_id: "method-1".to_string(),
                change: ScheduleChange::MethodRemoved,
            })
            .expect("ScheduleChanged serializes to json"),
        ),
        ("payments.charge_reversed", 1, reversed(&without_references)),
        (
            "payments.payout_changed",
            1,
            serde_json::to_value(PayoutChanged {
                payout_id: "payout-1".to_string(),
                provider: "fake".to_string(),
                state: PayoutState::Closed,
            })
            .expect("PayoutChanged serializes to json"),
        ),
    ]
}

#[cfg(test)]
mod tests;
