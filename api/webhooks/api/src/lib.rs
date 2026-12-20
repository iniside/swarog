//! `webhooksapi` — the webhooks module's pure, transport-free contract under the `webhooks` prefix:
//! the client-facing [`User`] capability, with which a manager of a resource subscribes URLs to the
//! event types its sources declare (`webhooksevents`), and reads and replays the deliveries.
//! `#[rpc]` generates its transport-free surface into the child `user_rpc` module; the
//! edge-dependent glue lives in the sibling `webhooksrpc`.
//!
//! A subscription is on one resource of one authz kind. Managing it needs one of the declared
//! manage actions on that resource of every source of the kind; receiving an event type needs its
//! creator to hold the type's read action there, checked at create and again before every send.
//! Errors are `opsapi::Error`: a resource the caller cannot read, and a subscription or delivery on
//! one, is NotFound; read without a manage action is Forbidden.
//!
//! Every answer type evolves additively: a new field is `Option` or `#[serde(default)]`, so a
//! newer caller still decodes an older webhooks-svc's answer during a rolling deploy.
//!
//! Each send is a Standard Webhooks v1 POST of an [`Envelope`] signed with the subscription's
//! secret, retried with backoff for about 24 h and then parked.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// The prefix of every secret; 32 random bytes follow, base64. Shown once, at create and rotate.
pub const SECRET_PREFIX: &str = "whsec_";

/// The envelope type of a [`User::ping`], whose `data` is an empty object.
pub const PING_EVENT_TYPE: &str = "webhooks.ping";

/// [`Subscription::state`] of a subscription that is sent to.
pub const STATE_ACTIVE: &str = "active";
/// [`Subscription::state`] of a subscription that is not sent to; [`Subscription::disabled_reason`]
/// says why.
pub const STATE_DISABLED: &str = "disabled";

/// A manager set `active` false.
pub const DISABLED_BY_MANAGER: &str = "manager";
/// Four consecutive deliveries parked, a success between them resetting the count.
pub const DISABLED_FAILING: &str = "failing";
/// The endpoint answered 410 Gone.
pub const DISABLED_GONE: &str = "gone";
/// The creator no longer holds the read action of an event type before a send.
pub const DISABLED_CREATOR_LOST_ACCESS: &str = "creator_lost_access";
/// The creator's account was deleted.
pub const DISABLED_CREATOR_DELETED: &str = "creator_deleted";

/// [`DeliverySummary::state`] of a delivery with an attempt still to come.
pub const DELIVERY_PENDING: &str = "pending";
/// [`DeliverySummary::state`] of a delivery an endpoint answered 2xx.
pub const DELIVERY_DELIVERED: &str = "delivered";
/// [`DeliverySummary::state`] of a delivery that exhausted its retries or whose subscription was
/// disabled.
pub const DELIVERY_PARKED: &str = "parked";

/// Bytes of a subscription URL; a longer one is Invalid.
pub const MAX_URL_BYTES: usize = 2048;

/// Bytes of a subscription description; a longer one is Invalid.
pub const MAX_DESCRIPTION_BYTES: usize = 1024;

/// Bytes of a [`User::deliveries`] cursor; a longer one is Invalid.
pub const MAX_CURSOR_BYTES: usize = 512;

/// The largest [`User::deliveries`] page; a larger `limit` is clamped to it.
pub const MAX_PAGE_LIMIT: u32 = 100;

/// Bytes of an endpoint's response body an attempt keeps.
pub const MAX_RESPONSE_BODY_BYTES: usize = 4 * 1024;

/// The body of every webhook POST.
///
/// Evolve additively: a new field must be `Option` or `#[serde(default)]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// The declared event type name, or [`PING_EVENT_TYPE`].
    #[serde(rename = "type")]
    pub event_type: String,
    pub version: u32,
    /// RFC 3339 UTC time of the fact.
    pub timestamp: String,
    pub resource: EnvelopeResource,
    /// The producer's payload, unchanged.
    pub data: serde_json::Value,
}

/// The resource an [`Envelope`] is about.
///
/// Evolve additively: a new field must be `Option` or `#[serde(default)]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvelopeResource {
    pub kind: String,
    pub id: String,
}

/// An event type a subscription on the kind may hold.
///
/// Evolve additively: a new field must be `Option` or `#[serde(default)]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferedEventType {
    pub name: String,
    pub version: u32,
    pub description: String,
    /// The declaring source.
    pub source: String,
    /// The action on the resource a subscription's creator must hold to receive this type; a
    /// caller without it cannot pick it at create.
    pub read_action: String,
}

/// A subscription, never with its secret.
///
/// Evolve additively: a new field must be `Option` or `#[serde(default)]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    pub id: String,
    pub kind: String,
    pub resource: String,
    pub url: String,
    /// May hold a type its source no longer declares; such a type is never sent.
    pub event_types: Vec<String>,
    pub description: String,
    /// [`STATE_ACTIVE`] or [`STATE_DISABLED`].
    pub state: String,
    /// One of the `DISABLED_*` constants when disabled.
    pub disabled_reason: Option<String>,
    /// Parked deliveries since the last delivered one.
    pub consecutive_failures: u32,
    /// The user whose rights the sends are checked against; `None` once that user is deleted.
    pub creator_id: Option<String>,
    /// Bumped by every manager change and every state change (disable, re-enable), never by a
    /// delivery's outcome or the failure count alone; [`User::update`] must name the current one.
    pub revision: i64,
    /// RFC 3339 UTC.
    pub created_at: String,
    /// The newest delivery's latest outcome; `None` before the first delivery.
    pub last_delivery: Option<LastDelivery>,
}

/// The outcome of a subscription's newest delivery, for a list page.
///
/// Evolve additively: a new field must be `Option` or `#[serde(default)]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastDelivery {
    pub delivery_id: String,
    /// One of the `DELIVERY_*` constants.
    pub state: String,
    /// RFC 3339 UTC of its latest attempt; `None` before the first attempt.
    pub attempted_at: Option<String>,
    /// The HTTP status of its latest attempt; `None` when no response came.
    pub status: Option<u32>,
}

/// [`User::create`]'s answer: the only time the secret is shown besides [`User::rotate_secret`].
///
/// Evolve additively: a new field must be `Option` or `#[serde(default)]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    pub subscription: Subscription,
    pub secret: String,
}

/// [`User::rotate_secret`]'s answer. The old secret stops signing at once.
///
/// Evolve additively: a new field must be `Option` or `#[serde(default)]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotatedSecret {
    pub secret: String,
    pub revision: i64,
}

/// One send of a delivery, or a ping.
///
/// Evolve additively: a new field must be `Option` or `#[serde(default)]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    /// From 1.
    pub number: u32,
    /// RFC 3339 UTC.
    pub attempted_at: String,
    /// The HTTP status; `None` when no response came.
    pub status: Option<u32>,
    /// The transport error or refusal (a blocked address, a timeout); `None` with a response.
    pub error: Option<String>,
    pub duration_ms: u64,
    /// At most [`MAX_RESPONSE_BODY_BYTES`].
    pub response_body: String,
    pub response_truncated: bool,
}

/// A delivery as a list shows it.
///
/// Evolve additively: a new field must be `Option` or `#[serde(default)]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliverySummary {
    /// Also the `webhook-id` header, the same for every attempt and redelivery.
    pub id: String,
    pub event_type: String,
    pub event_version: u32,
    /// One of the `DELIVERY_*` constants.
    pub state: String,
    pub attempts: u32,
    /// RFC 3339 UTC.
    pub created_at: String,
    pub last_status: Option<u32>,
    /// RFC 3339 UTC; `None` unless pending.
    pub next_attempt_at: Option<String>,
}

/// One page of [`User::deliveries`], newest first.
///
/// Evolve additively: a new field must be `Option` or `#[serde(default)]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryPage {
    pub deliveries: Vec<DeliverySummary>,
    /// Empty on the last page.
    pub next_cursor: String,
}

/// A delivery with its request and attempts, oldest attempt first.
///
/// Evolve additively: a new field must be `Option` or `#[serde(default)]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub summary: DeliverySummary,
    pub subscription_id: String,
    /// The [`Envelope`] as sent, cut at `webhooksevents::MAX_LOGGED_BODY_BYTES`.
    pub request_body: String,
    pub request_truncated: bool,
    pub attempts: Vec<Attempt>,
}

/// The client-facing webhooks capability. Every op is `POST` with its arguments in the body and
/// needs a user identity. Reads are `#[retry_safe]`; no write is. Deliveries and their attempts are
/// kept for 14 days.
#[rpc(prefix = "webhooks")]
#[async_trait]
#[allow(clippy::too_many_arguments)]
pub trait User: Send + Sync {
    /// The event types the sources of `kind` declare, by name. An unknown kind answers none.
    #[http(verb = "POST", path = "/webhooks/sources/list", auth = "user", success = 200)]
    #[retry_safe]
    async fn sources(&self, identity: Identity, kind: String) -> Result<Vec<OfferedEventType>, Error>;

    /// The subscriptions on `resource` of `kind`, oldest first.
    #[http(verb = "POST", path = "/webhooks/subscriptions/list", auth = "user", success = 200)]
    #[retry_safe]
    async fn list(&self, identity: Identity, kind: String, resource: String) -> Result<Vec<Subscription>, Error>;

    /// Subscribes `url` to `event_types` on `resource`, active, with the caller as creator, and
    /// answers the new secret. `url` must be HTTPS and resolve to a public address (a private one
    /// only through the operator allowlist, a metadata address never), else Invalid. An empty
    /// `event_types`, or one not offered for `kind`, is Invalid; one whose read action the caller
    /// does not hold is Forbidden.
    #[http(verb = "POST", path = "/webhooks/subscriptions", auth = "user", success = 201)]
    async fn create(
        &self,
        identity: Identity,
        kind: String,
        resource: String,
        url: String,
        event_types: Vec<String>,
        description: String,
    ) -> Result<Created, Error>;

    /// Changes the fields given, under the rules of [`User::create`]; `revision` other than the
    /// current one is Conflict. `active` false disables it ([`DISABLED_BY_MANAGER`]); `active`
    /// true on a disabled one re-enables it, resets its failure count and makes the caller its
    /// creator.
    #[http(
        verb = "POST",
        path = "/webhooks/subscriptions/{id}/update",
        auth = "user",
        success = 200,
        path_args(subscription_id = "id")
    )]
    async fn update(
        &self,
        identity: Identity,
        subscription_id: String,
        revision: i64,
        url: Option<String>,
        event_types: Option<Vec<String>>,
        description: Option<String>,
        active: Option<bool>,
    ) -> Result<Subscription, Error>;

    /// Deletes the subscription with its deliveries.
    #[http(
        verb = "POST",
        path = "/webhooks/subscriptions/{id}/delete",
        auth = "user",
        success = 204,
        path_args(subscription_id = "id")
    )]
    async fn delete(&self, identity: Identity, subscription_id: String) -> Result<(), Error>;

    /// Replaces the secret and answers the new one.
    #[http(
        verb = "POST",
        path = "/webhooks/subscriptions/{id}/rotate-secret",
        auth = "user",
        success = 200,
        path_args(subscription_id = "id")
    )]
    async fn rotate_secret(&self, identity: Identity, subscription_id: String) -> Result<RotatedSecret, Error>;

    /// Sends one [`PING_EVENT_TYPE`] envelope now, once, and answers the attempt. It is not logged
    /// as a delivery and never changes the failure count or the state, whatever the answer.
    #[http(
        verb = "POST",
        path = "/webhooks/subscriptions/{id}/ping",
        auth = "user",
        success = 200,
        path_args(subscription_id = "id")
    )]
    async fn ping(&self, identity: Identity, subscription_id: String) -> Result<Attempt, Error>;

    /// One page of the subscription's deliveries from `cursor` (empty for the first); `limit` 0 is
    /// Invalid, a larger one than [`MAX_PAGE_LIMIT`] is clamped.
    #[http(
        verb = "POST",
        path = "/webhooks/subscriptions/{id}/deliveries/list",
        auth = "user",
        success = 200,
        path_args(subscription_id = "id")
    )]
    #[retry_safe]
    async fn deliveries(
        &self,
        identity: Identity,
        subscription_id: String,
        cursor: String,
        limit: u32,
    ) -> Result<DeliveryPage, Error>;

    /// One delivery with its request body and attempts.
    #[http(
        verb = "POST",
        path = "/webhooks/deliveries/{id}/get",
        auth = "user",
        success = 200,
        path_args(delivery_id = "id")
    )]
    #[retry_safe]
    async fn delivery(&self, identity: Identity, delivery_id: String) -> Result<Delivery, Error>;

    /// Queues a parked or delivered delivery again under the same id, with a fresh retry schedule;
    /// a pending one, or one whose subscription is disabled, is Conflict.
    #[http(
        verb = "POST",
        path = "/webhooks/deliveries/{id}/redeliver",
        auth = "user",
        success = 204,
        path_args(delivery_id = "id")
    )]
    async fn redeliver(&self, identity: Identity, delivery_id: String) -> Result<(), Error>;
}

#[cfg(test)]
mod tests;
