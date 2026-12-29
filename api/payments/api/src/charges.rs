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
/// Byte cap on the key of a refund.
pub const MAX_REFUND_KEY_BYTES: usize = 200;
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

/// How a refund stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefundState {
    /// Not made yet, or it is not known. While a dispute of the payment is open nothing is sent.
    Waiting,
    /// The money is on its way to the person. It can still fail.
    Made,
    /// The person did not get it: it was never made, or it failed later. Another try has another key. What a lookup finds at
    /// the provider afterwards still counts, so it can become `Made`.
    Failed,
}

/// Money of a charge given back, asked for by the caller or made at the provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refund {
    pub id: String,
    /// The caller's key; `None` for one made at the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub state: RefundState,
    pub amount: i64,
    pub currency: String,
    /// The provider's reference of the refund, once it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refund_ref: Option<String>,
}

/// How a dispute stands. No state is the last one: a lost dispute can still be won.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisputeState {
    /// Not decided; the bank has taken the money.
    Opened,
    /// The money is back with us.
    Won,
    Lost,
}

/// Money of a charge that the bank took back for the person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dispute {
    /// The provider's reference of the dispute.
    pub dispute_ref: String,
    pub state: DisputeState,
    /// The disputed part, which can differ from what was paid.
    pub amount: i64,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Charge {
    pub id: String,
    /// Every state but `Waiting` and `NeedsCustomer` is an end and never changes.
    pub state: ChargeState,
    /// There in the state `Declined` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decline_reason: Option<DeclineReason>,
    /// Empty for a charge that was paid on a page ([`crate::Pages`]).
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
    /// What went back of the payment and is not back with us: refunds that are `Made` and disputes that are not `Won`. A dispute
    /// after a refund can bring it over `amount`. Only [`Charges::charge_by_key`] tells this and the two lists below, and an
    /// older process does not: `None` is never "nothing".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returned: Option<i64>,
    /// The oldest first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refunds: Option<Vec<Refund>>,
    /// The oldest first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disputes: Option<Vec<Dispute>>,
}

/// What `Charges::charge` did. On every answer but `Charge` nothing is kept and nothing will be charged by this call.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargeAnswer {
    /// The charge under this key, made now or before, as it stands.
    Charge(Charge),
    /// The key names a charge with other contents, or a page ([`crate::Pages`]).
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

/// What `Charges::refund_charge` did. On every answer but `Refund` nothing is kept and nothing will be given back by this
/// call.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefundAnswer {
    /// The refund under this key, asked for now or before, as it stands.
    Refund(Refund),
    /// The key names a refund of this charge with another amount.
    OtherContents,
    /// Only `left` can be given back: refunds that wait count as given, and so does a dispute that is not won.
    TooMuch {
        left: i64,
    },
    /// The charge has not been paid, or that is not known yet.
    NotPaid,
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

    /// Gives back `amount`, in minor units, of the charge under `key`, once per `(caller, key, refund_key)`, however often it
    /// is asked: the whole or a part, never more than was paid. A payment that came late is given back in the same way. It
    /// does not wait for the provider: a new refund is `Waiting`, and the event `payments.charge_reversed` tells its end.
    ///
    /// `refund_key` is ASCII without spaces, at most [`MAX_REFUND_KEY_BYTES`], else `Status::Invalid`, as for an amount
    /// below 1; `Status::Unavailable` while the provider of the charge is not armed, and then nothing was kept.
    #[retry_safe]
    async fn refund_charge(
        &self,
        caller: String,
        key: String,
        refund_key: String,
        amount: i64,
    ) -> Result<RefundAnswer, Error>;
}
