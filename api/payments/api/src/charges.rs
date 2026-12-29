//! Charging a saved method without the person.

use async_trait::async_trait;
use opsapi::Error;
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// Byte cap on the word a caller names itself with.
pub const MAX_CALLER_BYTES: usize = 40;
/// Byte cap on the key of a charge.
pub const MAX_CHARGE_KEY_BYTES: usize = 200;
/// Byte cap on the text for the bank statement; it is ASCII, so also characters.
pub const MAX_STATEMENT_BYTES: usize = 22;
/// The largest amount of a charge, in minor units.
pub const MAX_CHARGE_AMOUNT: i64 = 99_999_999;

/// What is to be charged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewCharge {
    /// The word of the calling module, the same in all its calls: it keeps the keys of the callers apart and is no
    /// permission. ASCII without spaces, at most [`MAX_CALLER_BYTES`].
    pub caller: String,
    /// The caller's name for this charge. ASCII without spaces, at most [`MAX_CHARGE_KEY_BYTES`].
    pub key: String,
    pub user_id: String,
    /// A method of that person.
    pub method_id: String,
    /// In minor units, from 1 to [`MAX_CHARGE_AMOUNT`].
    pub amount: i64,
    /// Three capital letters, as `PLN`.
    pub currency: String,
    /// What the person reads on the bank statement: printable ASCII with a letter in it and without `< > \ ' " *`, at
    /// most [`MAX_STATEMENT_BYTES`].
    pub statement: String,
}

/// How a charge stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargeState {
    /// Not sent yet, or it is not known how it ended.
    Waiting,
    Succeeded,
    /// Declined, and the provider confirmed that it can no longer be paid.
    Declined,
    /// Only the person can go on, with the bank. There is no page for that here: cancel it and, once that is certain, let
    /// the person pay in a checkout.
    NeedsCustomer,
    /// Cancelled before it was paid.
    Cancelled,
    /// It never came to a payment.
    NotMade,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeclineReason {
    NoFunds,
    /// The card has run out.
    Expired,
    /// The bank does not say why, or the reason has no word here.
    Refused,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Charge {
    pub id: String,
    /// Every state but `Waiting` and `NeedsCustomer` is an end and never changes.
    pub state: ChargeState,
    /// There in the state `Declined` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decline_reason: Option<DeclineReason>,
    pub method_id: String,
    pub amount: i64,
    pub currency: String,
    /// The provider it is charged at, by its name.
    pub provider: String,
    /// The provider's reference of the payment, once it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_ref: Option<String>,
    /// It was paid after it had ended another way: `state` stays, and the money has to go back.
    pub paid_late: bool,
}

/// What `Charges::charge` did. On every answer but `Charge` nothing is kept and nothing will be charged by this call.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargeAnswer {
    /// The charge under this key, made now or before, as it stands.
    Charge(Charge),
    /// The key names a charge with other contents.
    OtherContents,
    /// Unknown, removed, or another person's.
    NoSuchMethod,
    /// The card of the method has run out.
    MethodExpired,
    AccountDeleted,
}

/// What `Charges::cancel_charge` did.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelAnswer {
    /// It is certain: the charge has ended, by this call or before, and `state` tells how. `Succeeded` is an end too.
    Ended(Charge),
    /// The provider was not asked yet or has not confirmed it. The charge can still end in any way, also as
    /// `Succeeded`; the event `payments.charge_changed` tells it.
    Asked(Charge),
    /// The key names no charge, and nothing stops one from being made under it later.
    NoSuchCharge,
}

/// Charges of saved methods, for another module. No person has a route to them.
///
/// An error, `NotFound` from a process that does not know the call included, is never an answer: ask again with the
/// same key.
#[rpc(prefix = "payments")]
#[async_trait]
pub trait Charges: Send + Sync {
    /// Charges a method once per `(caller, key)`, however often it is asked. It does not wait for the provider: a new
    /// charge is `Waiting`, and the event `payments.charge_changed` tells the end. A charge is one try; another try
    /// has another key.
    ///
    /// `Status::Invalid` for a value that breaks the rules of [`NewCharge`]; `Status::Unavailable` while the provider of
    /// the method is not armed, and then nothing was kept.
    #[retry_safe]
    async fn charge(&self, charge: NewCharge) -> Result<ChargeAnswer, Error>;

    /// The charge under a key; `None` when there is none. It never makes one.
    #[retry_safe]
    async fn charge_by_key(&self, caller: String, key: String) -> Result<Option<Charge>, Error>;

    /// Cancels the charge under a key. It does not wait for the provider; asking again tells how it stands then. Only
    /// `CancelAnswer::Ended` allows the caller to have the same thing paid another way.
    #[retry_safe]
    async fn cancel_charge(&self, caller: String, key: String) -> Result<CancelAnswer, Error>;
}
