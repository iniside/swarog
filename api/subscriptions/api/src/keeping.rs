//! What a person sees of their subscriptions and changes about them.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

use crate::{DeliveryPrice, Subscription};

/// For how many days an ended subscription can be taken up again.
pub const TAKE_UP_DAYS: i64 = 30;
/// How many days from today the next delivery can be moved to at most.
pub const MAX_DAYS_TO_NEXT: i64 = 184;

// The words a refusal of [`Keeping`] starts with, before a colon, besides `NOT_OFFERED`, `NO_DELIVERY`, `TOTAL_TOO_SMALL`,
// `NO_ADDRESS`, `METHOD_UNUSABLE` and `TOO_MANY_SUBSCRIPTIONS` of a start.

/// The caller has no such subscription. The status is `Status::NotFound`; one without this word is a process that does not
/// know the call yet.
pub const NO_SUCH_SUBSCRIPTION: &str = "no_such_subscription";
// The status of all the words below is `Status::Conflict`.
/// It is not active yet. That passes by itself, and nothing is charged before.
pub const STILL_STARTING: &str = "still_starting";
/// It has ended, and what was asked needs one that has not, or can no longer be taken up again.
pub const HAS_ENDED: &str = "ended";
/// It is paused, and a delivery of a paused one can be neither skipped nor taken back.
pub const IS_PAUSED: &str = "paused";
/// The charge of a delivery is on its way, and nothing about the subscription changes until it ends.
pub const CHARGE_ON_ITS_WAY: &str = "charge_on_its_way";
/// The subscription was changed since the caller read it: show it again.
pub const CHANGED_MEANWHILE: &str = "changed_meanwhile";
/// The next delivery cannot be on that day.
pub const DAY_NOT_POSSIBLE: &str = "day_not_possible";
/// The delivery was closed or its day has come, or there is none of that number yet.
pub const DELIVERY_PASSED: &str = "delivery_passed";

/// A delivery that was begun and is neither done nor given up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenDelivery {
    pub number: i64,
    /// Its day, as `2027-01-31`.
    pub day: String,
    /// The person does not want it. Until its day that can be taken back.
    pub skipped: bool,
    /// Its order or its charge is on its way.
    pub charging: bool,
    /// The person was told its day and total as they are now. Nothing is charged before.
    pub told: bool,
    /// After a failed try, the obstacle `charge_declined`: when the next one is, as `2027-01-31T10:00:00Z`. Another payment
    /// method is tried at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_try: Option<String>,
    /// With the obstacle `customer_needed`: the order in `store` the person has to pay as any other, until its
    /// `payable_until`. Unpaid it counts as a failed try.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_to_pay: Option<String>,
}

/// The day the next delivery would have in another rhythm.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RhythmDay {
    pub rhythm_months: i64,
    pub next_delivery: String,
}

/// A subscription as its owner manages it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptSubscription {
    /// For a paused one `next_delivery` is the day it would go on with today, for an ended one it is absent.
    pub subscription: Subscription,
    /// Grows with every change; `Keeping::change_subscription` names the one the caller saw.
    pub version: i64,
    /// When it was started and when its state began, as `2027-01-31T10:00:00Z`.
    pub created_at: String,
    pub state_since: String,
    /// Why it has its state: `customer` when the person chose it, `charge_failed` when it was paused after three failed tries
    /// to charge a delivery, `not_delivered` after two deliveries in a row that could not be made. A reader shows a word it does not know as no reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_reason: Option<String>,
    /// Until when an ended one can be taken up again; absent when it cannot be.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take_up_until: Option<String>,
    /// The days of `take_up_until` and of the `next_try` of `open` in the zone of the deliveries, as the mails name them.
    /// An older process does not say them, and a reader then shows no day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take_up_until_day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_try_day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<OpenDelivery>,
    /// The number of the delivery of `next_delivery`, and whether it is to be skipped.
    pub next_number: i64,
    pub next_skipped: bool,
    /// Why nothing can be delivered now: `method_unusable` when it needs another payment method, or the same one, chosen
    /// again, once that can be charged; `no_address`, `no_delivery`, `email_not_verified`, `not_offered`, `total_too_small`,
    /// `out_of_stock` or `not_chargeable`. It is looked at each day, and after a week the delivery is passed over.
    /// `charge_declined` and `customer_needed` are of a failed charge. An open word, as `state_reason`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obstacle: Option<String>,
    /// How many deliveries were passed over, in all, by the person or because they could not be made.
    pub skipped: i64,
    /// The next delivery in each of `RHYTHM_MONTHS`; empty for an ended one.
    pub rhythm_days: Vec<RhythmDay>,
    /// Whether `Subscription::told_total` is of the quantity and the delivery method as they are now. A reader shows the
    /// total only then; an older process does not say.
    #[serde(default)]
    pub told_total_holds: bool,
    /// The soonest day the next delivery can be moved to, of an ended one once it is taken up again; absent from an older
    /// process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nearest_day: Option<String>,
}

/// What is to be different. A field left out stays; at least one is named.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rhythm_months: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method_id: Option<String>,
    /// The day of the next delivery, as `2027-01-31`: at least three days from today, at most [`MAX_DAYS_TO_NEXT`], and after
    /// the open one. The later ones are counted from it. With `rhythm_months` it is the day of [`RhythmDay`] the person
    /// was shown, and holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_day: Option<String>,
}

/// How the caller manages their subscriptions. Every call but the list and the price answers the subscription as it stands then,
/// and can be repeated: what already holds is no change and no refusal.
#[rpc(prefix = "subscriptions")]
#[async_trait]
pub trait Keeping: Send + Sync {
    /// The caller's subscriptions, those that have not ended first, then the newest first; at most 100.
    #[http(verb = "GET", path = "/subscriptions/mine", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_subscriptions(&self, identity: Identity) -> Result<Vec<KeptSubscription>, Error>;

    /// Changes an active or a paused one. A new quantity, address or delivery method holds for the open delivery too, which is
    /// told anew then. [`CHANGED_MEANWHILE`] when it is no longer at `seen_version`.
    #[http(
        verb = "POST",
        path = "/subscriptions/mine/{id}/change",
        auth = "user",
        success = 200,
        path_args(subscription_id = "id")
    )]
    #[retry_safe]
    async fn change_subscription(
        &self,
        identity: Identity,
        subscription_id: String,
        seen_version: i64,
        change: SubscriptionChange,
    ) -> Result<KeptSubscription, Error>;

    /// What a delivery of `quantity` pieces by `delivery_method` would cost now, at the discount agreed to at the start: what a
    /// person is shown before they change one of the two. Nothing is held and nothing changes. The refusals are
    /// [`NO_SUCH_SUBSCRIPTION`], `NOT_OFFERED`, `NO_DELIVERY` and `TOTAL_TOO_SMALL`.
    #[http(
        verb = "POST",
        path = "/subscriptions/mine/{id}/price",
        auth = "user",
        success = 200,
        path_args(subscription_id = "id")
    )]
    #[retry_safe]
    async fn kept_price(
        &self,
        identity: Identity,
        subscription_id: String,
        quantity: i64,
        delivery_method: String,
    ) -> Result<DeliveryPrice, Error>;

    /// Skips a delivery, the open one or the next, or takes that back until its day.
    #[http(
        verb = "POST",
        path = "/subscriptions/mine/{id}/skip",
        auth = "user",
        success = 200,
        path_args(subscription_id = "id")
    )]
    #[retry_safe]
    async fn skip_delivery(
        &self,
        identity: Identity,
        subscription_id: String,
        number: i64,
        skip: bool,
    ) -> Result<KeptSubscription, Error>;

    /// Stops the deliveries until it is resumed. A charge on its way is not stopped by this nor by an end.
    #[http(
        verb = "POST",
        path = "/subscriptions/mine/{id}/pause",
        auth = "user",
        success = 200,
        path_args(subscription_id = "id")
    )]
    #[retry_safe]
    async fn pause_subscription(&self, identity: Identity, subscription_id: String) -> Result<KeptSubscription, Error>;

    /// Has a paused one go on, or takes one the person ended up again within [`TAKE_UP_DAYS`]. The days that passed are
    /// left out.
    #[http(
        verb = "POST",
        path = "/subscriptions/mine/{id}/resume",
        auth = "user",
        success = 200,
        path_args(subscription_id = "id")
    )]
    #[retry_safe]
    async fn resume_subscription(&self, identity: Identity, subscription_id: String)
        -> Result<KeptSubscription, Error>;

    #[http(
        verb = "POST",
        path = "/subscriptions/mine/{id}/end",
        auth = "user",
        success = 200,
        path_args(subscription_id = "id")
    )]
    #[retry_safe]
    async fn end_subscription(&self, identity: Identity, subscription_id: String) -> Result<KeptSubscription, Error>;
}
