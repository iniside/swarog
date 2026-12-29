//! Paying for an order with a card.

use async_trait::async_trait;
use opsapi::Error;
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// Byte cap on the key of a hold.
pub const MAX_HOLD_KEY_BYTES: usize = 200;
/// Byte cap on the key of a return.
pub const MAX_RETURN_KEY_BYTES: usize = 200;
/// Byte cap on the id of an order.
pub const MAX_ORDER_ID_BYTES: usize = 200;

/// What a card is to be held for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewHold {
    /// The caller's name for this hold, a new one for each attempt. All callers share one space of keys, so it is a random
    /// uuid or begins with the caller's name. ASCII without spaces, at most [`MAX_HOLD_KEY_BYTES`].
    pub key: String,
    pub card_id: String,
    /// The person who pays. The card has to be theirs.
    pub user_id: String,
    /// The order it is for, as the history of the card tells it. ASCII without spaces, at most [`MAX_ORDER_ID_BYTES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
    /// The currency of the order, three capital letters.
    pub currency: String,
    /// What there is to pay, in minor units and at least 1. No more than this is held.
    pub at_most: i64,
    /// What must be left to pay another way when the card does not cover all of `at_most`: at least 0.
    pub least_left: i64,
}

/// What `Holds::hold` did. A key has one answer for good, until the hold ends: what was refused stays refused under it,
/// so a late copy of the call holds nothing.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldAnswer {
    /// `amount` is off the card and kept for the order, by this call or before.
    Held {
        amount: i64,
        /// `Card::number` of the card; absent from an older process.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<String>,
    },
    /// The hold was made before and is spent.
    Spent {
        amount: i64,
    },
    /// The key was released, also when that came before the hold. Nothing is held.
    Released,
    /// The key names a hold with other contents, which stays as it is.
    OtherContents,
    /// The operator has gift cards switched off.
    SwitchedOff,
    /// Unknown, or not a card of this person.
    NoSuchCard,
    CardBlocked,
    CardClosed,
    /// The card is in another currency.
    OtherCurrency,
    /// The card is empty, or nothing can be taken from it so that `least_left` stays.
    Nothing,
}

/// What `Holds::release` did. Both are for good.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseAnswer {
    /// Nothing is held under the key, and nothing ever will be.
    Released,
    /// The hold was spent before, and only a return brings its value back.
    Spent { amount: i64 },
}

/// What `Holds::spend` did.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpendAnswer {
    /// By this call or before, and for good.
    Spent { amount: i64 },
    /// The key was released or refused: the card paid nothing.
    Released,
    /// The key is not known. Nothing is kept.
    NoSuchHold,
}

/// What `Holds::give_back` did. On every answer but `Returned` the card got nothing.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GiveBackAnswer {
    /// The amount is on the card, by this call or before.
    Returned,
    /// The key names a return of this hold with another amount.
    OtherContents,
    /// Only `left` of what was spent is not given back yet.
    TooMuch {
        left: i64,
    },
    /// The card is closed for good, as after the deletion of its account. The operator has to settle it; the amount does
    /// not count as given back.
    CardClosed,
    /// The key was released or refused: the card paid nothing.
    Released,
    NoSuchHold,
}

/// Payments with a card, for the module that sells. No person has a route to them, and the caller says who pays.
///
/// A hold lowers the balance at once and never runs out by itself. It ends released or spent, and stays so. Ending it and
/// giving back work on a blocked card and while gift cards are switched off too.
///
/// Every call may be repeated with the same key. An error, `NotFound` from a process that does not know the call
/// included, is never an answer: ask again with the same key. `Status::Invalid` is for a value that breaks the rules
/// told here, and then nothing was kept.
#[rpc(prefix = "giftcards")]
#[async_trait]
pub trait Holds: Send + Sync {
    /// Holds as much of `at_most` as the card has: all of it, or else at most `at_most - least_left`.
    #[retry_safe]
    async fn hold(&self, hold: NewHold) -> Result<HoldAnswer, Error>;

    /// Puts what is held back on the card; on a closed one it is removed at once. A key that is not known is kept as
    /// released.
    #[retry_safe]
    async fn release(&self, key: String) -> Result<ReleaseAnswer, Error>;

    /// Makes a hold final: its order is paid.
    #[retry_safe]
    async fn spend(&self, key: String) -> Result<SpendAnswer, Error>;

    /// Puts `amount`, in minor units and at least 1, of what the hold `key` spent back on the card, once per
    /// `(key, return_key)` and together never more than was spent. A hold that is not spent yet is spent first, whatever
    /// the answer. `return_key` is ASCII without spaces, at most [`MAX_RETURN_KEY_BYTES`].
    #[retry_safe]
    async fn give_back(&self, key: String, return_key: String, amount: i64) -> Result<GiveBackAnswer, Error>;
}
