//! What a provider paid out to the bank account, for another module that has to find the payments behind a transfer.

use async_trait::async_trait;
use opsapi::Error;
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// The most lines one answer of [`Payouts::payout_lines`] has.
pub const MAX_PAYOUT_LINES: u32 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayoutState {
    /// Its lines are not all here, or do not add up to its net.
    Reading,
    /// All its lines are here and add up to its net.
    Closed,
    /// The bank did not take it or it was cancelled, also after `Closed`, and for good.
    Failed,
    /// A state this process does not know. It is neither `Closed` nor `Failed`.
    #[serde(other)]
    Other,
}

/// Why a payout in [`PayoutState::Reading`] does not close. Each is tried again without an end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayoutReason {
    /// No key of its account is stored.
    NoKey,
    /// The provider gave no page.
    NoAnswer,
    /// The provider's pages have no end.
    NoEnd,
    /// The nets of the lines do not add up to the net of the payout.
    NotAddingUp,
    /// A reason this process does not know.
    #[serde(other)]
    Other,
}

/// One sum a provider paid out. Its times are RFC 3339 in UTC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payout {
    pub id: String,
    pub provider: String,
    /// The provider's own id of it.
    pub reference: String,
    pub currency: String,
    /// In minor units. Negative when the provider took money back.
    pub net: i64,
    /// The day it is to arrive, as `2027-01-31`.
    pub arrives_on: String,
    pub state: PayoutState,
    /// `None` while it is just being read, and in every other state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<PayoutReason>,
    /// More of the reason in English, for the operator. It can change without an event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// When its lines were complete. It stays when the payout fails later; without it no line is given out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayoutLineKind {
    Payment,
    Refund,
    /// The money of a refund that failed is back.
    RefundFailed,
    Dispute,
    /// The money of a dispute is back.
    DisputeReturned,
    Fee,
    /// Anything else, a kind this process does not know included; `provider_kind` has the provider's words.
    #[serde(other)]
    Other,
}

/// The charge of [`crate::Charges`] a line is of. `caller` and `key` are the words it was asked for with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayoutCharge {
    pub id: String,
    pub caller: String,
    pub key: String,
}

/// One movement of money in a payout. `amount`, `fee` and `net` are in minor units of the currency of the payout and
/// signed: what goes away from us is negative, but a fee that is taken is positive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayoutLine {
    /// The provider's id of the movement, once in a payout.
    pub reference: String,
    pub kind: PayoutLineKind,
    /// The provider's own words for the kind.
    pub provider_kind: String,
    pub amount: i64,
    pub fee: i64,
    pub net: i64,
    /// The amount of the payment, refund or dispute itself, in minor units of `own_currency`. Never negative, also when the money goes
    /// away from us: only `amount` has the sign, and a refund of 400 has `amount` -400 and `own_amount` 400.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_amount: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_currency: Option<String>,
    /// The provider's id of the payment it is about, also for a refund or a dispute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refund_ref: Option<String>,
    /// `None` for a payment that was not made by a charge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charge: Option<PayoutCharge>,
    /// RFC 3339 in UTC.
    pub made_at: String,
}

/// Some lines of a payout, always in the same order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayoutLinePage {
    pub lines: Vec<PayoutLine>,
    /// What to ask for the lines after these with; `None` when these are the last.
    pub next: Option<i64>,
}

#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayoutLinesAnswer {
    Lines(PayoutLinePage),
    /// It has no `closed_at`: its lines are not complete and nobody gets them.
    NotClosed,
    NoSuchPayout,
}

/// Why the payouts of a provider, or their lines, could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayoutTrouble {
    /// The provider does not take the key.
    KeyRefused,
    /// The key is good, but lacks the right to read this.
    NoRight,
    /// The provider gave no answer, or none that can be used.
    NoAnswer,
    /// Anything else, a trouble this process does not know included.
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedLook {
    /// RFC 3339 in UTC.
    pub at: String,
    pub trouble: PayoutTrouble,
}

/// How the last looks at the payouts of a provider went, for the account its key is of. Each is tried again without an end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayoutLook {
    pub provider: String,
    /// When the list of its payouts was last read to the end, RFC 3339 in UTC; `None` when it never was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    /// The last look at the list, when it failed: payouts can be missing here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<FailedLook>,
    /// The last question for the lines of a payout that had no answer, while a payout still waits for its lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines_failed: Option<FailedLook>,
}

/// The most payments and refunds one call of [`Payouts::pretend`] takes.
pub const MAX_HANDED: usize = 200;
/// The most bytes of a reference in [`Handed`].
pub const MAX_HANDED_REF_BYTES: usize = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandedKind {
    Payment,
    Refund,
}

/// A payment or refund another module made at a pretended provider of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handed {
    pub kind: HandedKind,
    /// The payment, also for a refund. What a payout holds is told apart by the references, so they never repeat.
    pub payment_ref: String,
    /// Names the refund; needed for one, and none for a payment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refund_ref: Option<String>,
    /// In minor units and above 0, also for a refund.
    pub amount: i64,
    pub currency: String,
}

/// The payouts of the providers, for another module, by calls without a route. The event `payments.payout_changed` tells
/// when to ask.
///
/// An error is never an answer, `Status::NotFound` included: a process that does not know the call gives it.
#[rpc(prefix = "payments")]
#[async_trait]
pub trait Payouts: Send + Sync {
    /// How a payout stands; `Ok(None)` when there is none.
    #[retry_safe]
    async fn payout(&self, payout_id: String) -> Result<Option<Payout>, Error>;

    /// At most `limit` lines of a payout that has a `closed_at`, never more than [`MAX_PAYOUT_LINES`]; `after` is
    /// `next` of the answer before, `None` for the first lines. They never change, so a reading can go on at its place
    /// at any time.
    #[retry_safe]
    async fn payout_lines(&self, payout_id: String, after: Option<i64>, limit: u32)
        -> Result<PayoutLinesAnswer, Error>;

    /// How the last looks at the payouts went, one for each provider that is armed and was looked at.
    #[retry_safe]
    async fn payout_looks(&self) -> Result<Vec<PayoutLook>, Error>;

    /// Makes pretended payouts, one per currency, of what is handed over and of the pretended payments of `payments` itself,
    /// and gives their references: none when nothing is left to pay out. What an earlier payout has is left out, so a repeat
    /// pays nothing twice. `stray` adds a line of a payment nobody made. At most [`MAX_HANDED`] at once.
    /// `Status::Unavailable` with [`crate::NO_PROVIDER`] when the pretended provider is not armed.
    async fn pretend(&self, handed: Vec<Handed>, stray: bool) -> Result<Vec<String>, Error>;
}
