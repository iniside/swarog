//! `giftcardsapi` — the gift cards module's pure, transport-free capability contract: the cards a person has, what is
//! left on them, paying with one ([`Holds`]) and buying one ([`Sales`]). A card is a means of payment, not a discount. The edge glue lives in `giftcardsrpc`.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

mod holds;
mod sales;
pub use holds::*;
pub use sales::*;

/// Byte cap on the opaque paging cursor; a longer one is `Status::Invalid`.
pub const MAX_CURSOR_BYTES: usize = 256;
/// Upper bound on the `limit` of a paged read; a larger value is clamped to this.
pub const MAX_PAGE_LIMIT: i64 = 100;
/// The page size of a paged read when `limit == 0`.
pub const DEFAULT_PAGE_LIMIT: i64 = 50;
/// Byte cap on a code as a person typed it; a longer text is `Status::Invalid` and no try.
pub const MAX_CODE_BYTES: usize = 256;
/// How many wrong codes an account may try in an hour, counted from the first of them.
pub const WRONG_CODES_PER_HOUR: i32 = 10;
/// How many cards with something left on them an account may have when it adds one more.
pub const MAX_CARDS_PER_ACCOUNT: i64 = 100;

// The stable markers a refusal of `Cards::add_card` starts with; a colon and a text for people follow.

/// The code opens no card, whatever the reason: it never did, it was replaced or used, or its card is stopped. The status
/// is `Status::Invalid`.
pub const NO_SUCH_CODE: &str = "no_such_code";
/// The caller tried `WRONG_CODES_PER_HOUR` wrong codes; until the hour is over no code is looked at, right or wrong. The
/// status is `Status::Conflict`.
pub const TOO_MANY_WRONG_CODES: &str = "too_many_wrong_codes";
/// The caller has `MAX_CARDS_PER_ACCOUNT` cards with something left on them. The code stays good. The status is
/// `Status::Conflict`.
pub const TOO_MANY_CARDS: &str = "too_many_cards";
/// The caller is a guest, or the account has no email address, as after its deletion. The status is `Status::Forbidden`.
pub const GUEST_ACCOUNT: &str = "guest_account";
/// The operator has gift cards switched off. The status is `Status::Conflict`.
pub const SWITCHED_OFF: &str = "gift_cards_off";

/// What can be done with a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardState {
    /// It can pay for as much as its balance.
    Active,
    /// The operator stopped it: it pays for nothing new, and its balance stays.
    Blocked,
    /// Ended for good, with nothing on it.
    Closed,
    /// A state this process does not know. Such a card cannot be paid with.
    #[serde(other)]
    Other,
}

/// A card of the caller. Amounts are in minor units of `currency`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    /// What people call the card by. It is not the code, and nothing can be opened or paid with it.
    pub number: String,
    pub currency: String,
    /// The value the card was made with. A correction of the operator can bring `balance` above it.
    pub value: i64,
    /// What is left to pay with now, without `held`. Never below zero.
    pub balance: i64,
    /// What orders that are not paid yet hold. It comes back when such an order is not paid after all.
    pub held: i64,
    pub state: CardState,
    /// Since when the caller has the card, RFC 3339 in UTC.
    pub since: String,
}

/// The answer of `Cards::my_cards`. `cards` is `null` while the operator has gift cards switched off, and the shop then
/// says nothing about them; a person without any has an empty list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MyCards {
    pub cards: Option<Vec<Card>>,
    /// Whether cards of the caller have money on them or held by orders, also while gift cards are switched off: an account that is
    /// deleted loses it. An older process leaves it out, which never means "no".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub money_on_cards: Option<bool>,
}

/// The answer of `Cards::add_card`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddedCard {
    pub card: Card,
    /// `false` when the caller had added this card before.
    pub added: bool,
}

/// Why the balance of a card changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementKind {
    /// The value the card was made with.
    Loaded,
    /// For an order, from the moment the card is put on it.
    Paid,
    /// An order was not paid with the card after all.
    Released,
    /// Money of a paid order that was given back.
    Returned,
    /// By the operator.
    Correction,
    /// The card was closed or taken back, and what was on it is gone.
    Removed,
    /// A kind this process does not know.
    #[serde(other)]
    Other,
}

/// One line of the history. It is never changed, and all lines of a card add up to its balance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Movement {
    pub id: String,
    /// RFC 3339 in UTC.
    pub at: String,
    pub kind: MovementKind,
    /// In minor units of the card's currency; below zero when the balance went down.
    pub amount: i64,
    /// The order of the shop it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
}

/// One page of the history. `next_cursor` is opaque and empty on the last page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryPage {
    pub items: Vec<Movement>,
    pub next_cursor: String,
}

/// The gift cards of the caller.
///
/// An error is no answer and never means "no cards" or "switched off"; a page then leaves the cards out. No call answers
/// `Status::NotFound`: that is a process that does not know the call yet.
#[rpc(prefix = "giftcards")]
#[async_trait]
pub trait Cards: Send + Sync {
    /// The cards the caller has, the newest first, or that gift cards are switched off.
    #[http(verb = "GET", path = "/giftcards/mine", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_cards(&self, identity: Identity) -> Result<MyCards, Error>;

    /// Gives the card that `code` opens to the caller, for good: after that the code opens it for nobody else, and for the
    /// caller it is a repeated call. Case, spaces and dashes of the code do not matter. The refusals are the constants
    /// above. A wrong code is counted at every call, so a lost answer is not asked for again by itself.
    #[http(verb = "POST", path = "/giftcards/mine", auth = "user", success = 200)]
    async fn add_card(&self, identity: Identity, code: String) -> Result<AddedCard, Error>;

    /// What came to one card of the caller and went from it, one page, newest first; empty while gift cards are switched
    /// off, and for an unknown card or one of somebody else. A read starts at an empty `cursor`; `limit == 0` means
    /// `DEFAULT_PAGE_LIMIT` and one above `MAX_PAGE_LIMIT` is clamped to it. A negative `limit` and a cursor that no page
    /// gave are `Status::Invalid`.
    #[http(
        verb = "POST",
        path = "/giftcards/{id}/history",
        auth = "user",
        success = 200,
        path_args(card_id = "id")
    )]
    #[retry_safe]
    async fn card_history(
        &self,
        identity: Identity,
        card_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<HistoryPage, Error>;
}

#[cfg(test)]
mod tests;
