//! Starting a subscription: the price and the text a person agrees to, and the start itself.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// The most pieces of the product in one delivery.
pub const MAX_QUANTITY: i64 = 10;
/// How many subscriptions that have not ended a person may have.
pub const MAX_SUBSCRIPTIONS_PER_PERSON: i64 = 20;
/// Byte cap on the `idempotency_key` of a start.
pub const MAX_START_KEY_BYTES: usize = 128;

// The words a refusal of [`Subscribing`] starts with, before a colon.

/// Nobody can subscribe here: the operator has not set the address of the shop, where the links of the mails lead. The
/// status is `Status::Unavailable`.
pub const NOT_OPEN: &str = "not_open";
/// No payment provider is armed. The status is `Status::Unavailable`.
pub const NO_PROVIDER: &str = "no_payment_provider";
/// The caller is a guest. The status is `Status::Forbidden`.
pub const GUEST_ACCOUNT: &str = "guest_account";
/// The caller has no contact email, or has not verified it. The status is `Status::Forbidden`.
pub const EMAIL_NOT_VERIFIED: &str = "email_not_verified";
// The status of all the words below is `Status::Conflict`.
/// The text was changed since the caller read it: show it again.
pub const CONSENT_CHANGED: &str = "consent_changed";
/// The product cannot be subscribed to now, or not in this rhythm.
pub const NOT_OFFERED: &str = "not_offered";
/// The delivery method is unknown, off, or not to an address.
pub const NO_DELIVERY: &str = "no_delivery";
/// A delivery costs less than the shop can charge.
pub const TOTAL_TOO_SMALL: &str = "total_too_small";
/// A delivery costs more than the caller was shown, or is in another currency: show the price again.
pub const PRICE_CHANGED: &str = "price_changed";
/// The address book of the caller has no such address.
pub const NO_ADDRESS: &str = "no_address";
/// The payment method was removed, has run out or is not the caller's.
pub const METHOD_UNUSABLE: &str = "method_unusable";
/// The caller has [`MAX_SUBSCRIPTIONS_PER_PERSON`].
pub const TOO_MANY_SUBSCRIPTIONS: &str = "too_many_subscriptions";
/// The key belongs to a start of something else.
pub const KEY_USED: &str = "key_used";
/// The start was taken and then ended without a delivery or a charge. A new one needs a new key.
pub const START_FAILED: &str = "start_failed";

/// What a person agrees to when a subscription starts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartConsent {
    /// Names this text; it changes with every change of the text.
    pub version: String,
    /// `pl` or `en`.
    pub language: String,
    pub text: String,
}

/// What each delivery would cost now, in minor units of `currency`. `unit_price` is `list_price` less the discount.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryPrice {
    pub currency: String,
    pub discount_percent: i64,
    pub list_price: i64,
    pub unit_price: i64,
    pub products_total: i64,
    pub delivery: i64,
    pub total: i64,
}

/// What a person subscribes to. A field left out is refused, never read as empty.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSubscription {
    pub product_id: String,
    /// From 1 to [`MAX_QUANTITY`].
    pub quantity: i64,
    /// One of the `rhythms` of the offer.
    pub rhythm_months: i64,
    /// The key of a delivery method to an address.
    pub delivery_method: String,
    /// An address of the caller's book.
    pub address_id: String,
    /// A saved payment method of the caller.
    pub method_id: String,
    /// The `total` and the `currency` of the [`DeliveryPrice`] the caller was shown.
    pub shown_total: i64,
    pub currency: String,
    /// The [`StartConsent`] the caller agreed to; mails about the subscription are in its language.
    pub consent_version: String,
    pub language: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionState {
    /// It was taken and becomes active by itself, or ends when its payment method turns out unusable. Nothing is
    /// charged before.
    Starting,
    Active,
    Paused,
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    pub id: String,
    pub state: SubscriptionState,
    pub product_id: String,
    pub quantity: i64,
    pub rhythm_months: i64,
    /// The discount agreed to at the start; a later change of the offer does not change it.
    pub discount_percent: i64,
    pub delivery_method: String,
    /// With `method_id` absent after the end of the account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method_id: Option<String>,
    /// The total of a delivery the person was told last, in minor units of `currency`.
    pub told_total: i64,
    pub currency: String,
    /// The day of the delivery after the ones that were begun, as `2027-01-31`. The first delivery is begun by the start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_delivery: Option<String>,
}

/// How the caller subscribes.
#[rpc(prefix = "subscriptions")]
#[async_trait]
pub trait Subscribing: Send + Sync {
    /// The text a person agrees to now, in `language`, `pl` or `en`; another one is `Status::Invalid`.
    #[http(
        verb = "GET",
        path = "/subscriptions/consents/{language}",
        auth = "none",
        success = 200,
        path_args(language = "language")
    )]
    #[retry_safe]
    async fn start_consent(&self, language: String) -> Result<StartConsent, Error>;

    /// What a delivery of `quantity` pieces by `delivery_method` would cost now. Nothing is held. The refusals are
    /// [`NOT_OPEN`], [`NOT_OFFERED`], [`NO_DELIVERY`] and [`TOTAL_TOO_SMALL`].
    #[http(verb = "POST", path = "/subscriptions/price", auth = "user", success = 200)]
    #[retry_safe]
    async fn delivery_price(
        &self,
        identity: Identity,
        product_id: String,
        quantity: i64,
        delivery_method: String,
    ) -> Result<DeliveryPrice, Error>;

    /// Subscribes the caller. The first delivery is due at once, for at most `shown_total`.
    ///
    /// A refusal starts with one of the words of this contract and keeps nothing under the key, but [`START_FAILED`]
    /// and a [`METHOD_UNUSABLE`] found after the start was taken: those are answered to the key again.
    /// `Status::Unavailable` without a word can be tried again with the same key.
    ///
    /// Retry-safe because the key is required: the same key of a person with the same product, quantity, rhythm, delivery
    /// method, address and payment method answers the one subscription as it stands now, whatever the rest says.
    #[http(verb = "POST", path = "/subscriptions", auth = "user", success = 201)]
    #[retry_safe]
    async fn start_subscription(
        &self,
        identity: Identity,
        idempotency_key: String,
        subscription: NewSubscription,
    ) -> Result<Subscription, Error>;
}
