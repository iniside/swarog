//! Buying a card for somebody, who gets its code by mail on a chosen day.

use std::fmt;

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// Byte cap on the recipient's email.
pub const MAX_RECIPIENT_EMAIL_BYTES: usize = 320;
/// How many characters the recipient's name can have.
pub const MAX_RECIPIENT_NAME_CHARS: usize = 60;
/// Byte cap on that name; no name of `MAX_RECIPIENT_NAME_CHARS` is longer.
pub const MAX_RECIPIENT_NAME_BYTES: usize = 4 * MAX_RECIPIENT_NAME_CHARS;
/// How many characters the message to the recipient can have.
pub const MAX_MESSAGE_CHARS: usize = 200;
/// Byte cap on that message; no message of `MAX_MESSAGE_CHARS` is longer.
pub const MAX_MESSAGE_BYTES: usize = 4 * MAX_MESSAGE_CHARS;
/// How far ahead the day of the mail can be.
pub const MAX_DAYS_AHEAD: i32 = 365;
/// How many purchases an account may start in an hour, paid or not.
pub const MAX_PURCHASES_PER_HOUR: i64 = 10;
/// How many times the buyer can have the mail of a card sent again.
pub const MAX_SENDS_AGAIN: i32 = 3;

// The stable markers a refusal of `Sales::buy_card` starts with, beside `GUEST_ACCOUNT`; a colon and a text for people
// follow.

/// The caller has not verified the account's email. The status is `Status::Forbidden`.
pub const EMAIL_NOT_VERIFIED: &str = "email_not_verified";
/// No card can be bought now: the operator does not sell them, or nothing can be paid or mailed here. The status is
/// `Status::Conflict`.
pub const NOT_SOLD: &str = "gift_cards_not_sold";
/// The offer has no such amount or currency; read `Sales::selling` again. The status is `Status::Conflict`.
pub const AMOUNT_NOT_SOLD: &str = "amount_not_sold";
/// The recipient's email cannot be used. The status is `Status::Invalid`.
pub const RECIPIENT_REFUSED: &str = "recipient_refused";
/// The recipient's name is empty, too long or more than a name. The status is `Status::Invalid`.
pub const RECIPIENT_NAME_REFUSED: &str = "recipient_name_refused";
/// The message is too long, or has a link, a web or email address or characters nobody can see. The status is
/// `Status::Invalid`.
pub const MESSAGE_REFUSED: &str = "message_refused";
/// The day is no day from today to `MAX_DAYS_AHEAD` days ahead. The status is `Status::Invalid`.
pub const DAY_REFUSED: &str = "day_refused";
/// The caller started `MAX_PURCHASES_PER_HOUR` in the last hour. The status is `Status::Conflict`.
pub const TOO_MANY_PURCHASES: &str = "too_many_purchases";
/// The key names another purchase of the caller. The status is `Status::Conflict`.
pub const OTHER_PURCHASE: &str = "other_purchase";

// The stable markers a refusal of `Sales::send_again` starts with, beside `RECIPIENT_REFUSED` and `SWITCHED_OFF`. The status is
// `Status::Conflict`.

/// The first mail is not out yet, or the purchase was never paid.
pub const NOT_SENT_YET: &str = "not_sent_yet";
/// Somebody added the card to an account.
pub const CARD_ADDED: &str = "card_added";
/// The card is blocked or was taken back.
pub const CARD_STOPPED: &str = "card_stopped";
/// It was sent again `MAX_SENDS_AGAIN` times.
pub const NO_SENDS_LEFT: &str = "no_sends_left";
/// It was sent again since the caller read `Purchase::sends_left`; read the purchase again.
pub const SENT_MEANWHILE: &str = "sent_meanwhile";

/// What is sold now. Amounts are in minor units of `currency`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub currency: String,
    /// The amounts to choose from; empty when only a free one is sold.
    pub amounts: Vec<i64>,
    /// With `largest` what a free amount is between, both included. Both are there or none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smallest: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub largest: Option<i64>,
    /// Today in the shop's time zone, as `2027-01-31`: the first day a card can be sent on.
    pub first_day: String,
    pub last_day: String,
}

/// The answer of `Sales::selling`; without an `offer` no card is sold now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selling {
    pub offer: Option<Offer>,
}

/// A card to buy.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewPurchase {
    /// In minor units of `currency`, one the offer has.
    pub amount: i64,
    pub currency: String,
    /// Who gets the code.
    pub recipient_email: String,
    /// What the mail calls them by: letters of any language, spaces, hyphens, apostrophes and the full stops of initials,
    /// at most `MAX_RECIPIENT_NAME_CHARS`.
    pub recipient_name: String,
    /// From the buyer, and marked as theirs in the mail; can be empty. Spaces and empty lines are kept once in a row.
    #[serde(default)]
    pub message: String,
    /// The day of the mail, as `2027-01-31`. It goes out at 9:00 in Warsaw, or once the card is paid when that is later.
    pub day: String,
    /// The language of the mail and of the provider's page: `pl` or `en`.
    pub language: String,
    /// Where the buyer comes back to from the provider's page, paid or not, at an origin the operator of `payments` listed.
    pub return_url: String,
}

/// Without what tells who the recipient is, so that a request can be logged.
impl fmt::Debug for NewPurchase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewPurchase")
            .field("amount", &self.amount)
            .field("currency", &self.currency)
            .field("day", &self.day)
            .field("language", &self.language)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurchaseState {
    /// Not paid yet.
    Unpaid,
    /// Its page ended without a payment. A payment that comes after all still makes it `Waiting`.
    NotPaid,
    /// Paid; the mail waits for its day.
    Waiting,
    /// The mail with the code is out.
    Sent,
    /// Somebody added the card to an account.
    Added,
    /// The shop took the card back; the money goes back the way it was paid.
    TakenBack,
    /// A state this process does not know.
    #[serde(other)]
    Other,
}

/// A purchase as the buyer sees it, never with the code or what is left on the card.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Purchase {
    pub id: String,
    pub state: PurchaseState,
    pub amount: i64,
    pub currency: String,
    pub recipient_email: String,
    pub recipient_name: String,
    pub message: String,
    pub day: String,
    /// RFC 3339 in UTC, as `sent_at`.
    pub created_at: String,
    /// When the last mail with the code went out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<String>,
    /// How many times `Sales::send_again` can still send it, 0 after the last. There only while the card is `Sent` and not blocked, and not in
    /// the answer of `Sales::buy_card`; an older process leaves it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sends_left: Option<i32>,
    /// Where to pay, to be opened as it is: absolute, or a path on the origin of this answer. Only `Sales::buy_card` and
    /// `Sales::purchase` give it, while the purchase is `Unpaid` and its page can be paid on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl fmt::Debug for Purchase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Purchase")
            .field("id", &self.id)
            .field("state", &self.state)
            .field("amount", &self.amount)
            .field("currency", &self.currency)
            .field("day", &self.day)
            .finish_non_exhaustive()
    }
}

/// The answer of `Sales::purchase`: `null` when the caller has no such purchase.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundPurchase {
    pub purchase: Option<Purchase>,
}

/// One page of purchases. `next_cursor` is opaque and empty on the last page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchasesPage {
    pub items: Vec<Purchase>,
    pub next_cursor: String,
}

/// Buying gift cards. As in [`crate::Cards`], an error is no answer and no call answers `Status::NotFound`.
#[rpc(prefix = "giftcards")]
#[async_trait]
pub trait Sales: Send + Sync {
    /// What is sold now. Whether a payment provider is armed is for `payments` to say.
    #[http(verb = "GET", path = "/giftcards/selling", auth = "none", success = 200)]
    #[retry_safe]
    async fn selling(&self) -> Result<Selling, Error>;

    /// Starts a purchase and opens the page to pay it on. The card is made once it is paid.
    ///
    /// `idempotency_key` is a uuid. The same key of a person with the same purchase answers that purchase as it stands
    /// now, so a call without an answer is repeated with the key. The refusals are the constants above and keep nothing under the
    /// key, unless another call with it may have opened a page; `Status::Invalid` without one is a `return_url` that cannot be used, or a value of another shape.
    /// `Status::Unavailable` can be tried again with the same key.
    #[http(verb = "POST", path = "/giftcards/purchases", auth = "user", success = 200)]
    #[retry_safe]
    async fn buy_card(
        &self,
        identity: Identity,
        idempotency_key: String,
        purchase: NewPurchase,
    ) -> Result<Purchase, Error>;

    /// One purchase of the caller, by what the provider says while it is unpaid; coming back from the page proves nothing.
    #[http(
        verb = "GET",
        path = "/giftcards/purchases/{id}",
        auth = "user",
        success = 200,
        path_args(purchase_id = "id")
    )]
    #[retry_safe]
    async fn purchase(&self, identity: Identity, purchase_id: String) -> Result<FoundPurchase, Error>;

    /// Mails a new code of a card that is `Sent`, to `recipient_email`, which replaces the one before; the old code opens nothing any
    /// more. `sends_left` is what the caller read in the purchase: by it a repeat of this call is known, which answers the purchase as
    /// it stands and sends nothing. `null` when the caller has no such purchase. The refusals are the constants above, and
    /// `Status::Unavailable` can be tried again.
    #[http(
        verb = "POST",
        path = "/giftcards/purchases/{id}/send",
        auth = "user",
        success = 200,
        path_args(purchase_id = "id")
    )]
    #[retry_safe]
    async fn send_again(
        &self,
        identity: Identity,
        purchase_id: String,
        recipient_email: String,
        sends_left: i32,
    ) -> Result<FoundPurchase, Error>;

    /// The purchases of the caller without those that are `NotPaid`, one page, newest first, also while no card is sold.
    /// `cursor` and `limit` are those of `Cards::card_history`.
    #[http(verb = "POST", path = "/giftcards/purchases/list", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_purchases(&self, identity: Identity, cursor: String, limit: i64) -> Result<PurchasesPage, Error>;
}
