//! The webhooks ops (`api/webhooks/api/src/lib.rs`, `webhooks.User`) as the signed-in user, on [`Gateway`]'s call
//! path: `sources`, `list`, `create`, `update`, `delete`, `rotateSecret`, `ping`, `deliveries`, `delivery` and
//! `redeliver`. None is retried, though the four reads are `#[retry_safe]`: the portal sends each call once. A secret
//! the create or the rotate answers is handed to the page that shows it once and never kept or logged.

use serde::Deserialize;

use super::{encode_segment, Gateway, OpError};

/// The authz kind of a lorehub repository, the one kind the portal manages webhooks on.
pub(crate) const KIND_LOREHUB: &str = "lorehub";

/// [`Subscription::state`] of a subscription that is sent to (`webhooksapi::STATE_ACTIVE`).
pub(crate) const STATE_ACTIVE: &str = "active";

/// [`DeliverySummary::state`] of a delivery with an attempt still to come (`webhooksapi::DELIVERY_PENDING`).
pub(crate) const DELIVERY_PENDING: &str = "pending";
/// [`DeliverySummary::state`] of a delivery an endpoint answered 2xx (`webhooksapi::DELIVERY_DELIVERED`).
pub(crate) const DELIVERY_DELIVERED: &str = "delivered";

/// The `webhooksapi::DISABLED_*` reasons.
pub(crate) const DISABLED_BY_MANAGER: &str = "manager";
pub(crate) const DISABLED_FAILING: &str = "failing";
pub(crate) const DISABLED_GONE: &str = "gone";
pub(crate) const DISABLED_CREATOR_LOST_ACCESS: &str = "creator_lost_access";
pub(crate) const DISABLED_CREATOR_DELETED: &str = "creator_deleted";

/// The `limit` of one `webhooks.deliveries` page (`webhooksapi::MAX_PAGE_LIMIT` is 100).
pub(crate) const DELIVERY_PAGE: u32 = 50;

/// An event type a subscription on the kind may hold (`webhooksapi::OfferedEventType`).
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct OfferedEventType {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) version: u32,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) source: String,
    #[serde(default)]
    pub(crate) read_action: String,
}

/// The outcome of a subscription's newest delivery (`webhooksapi::LastDelivery`).
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct LastDelivery {
    pub(crate) delivery_id: String,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) attempted_at: Option<String>,
    #[serde(default)]
    pub(crate) status: Option<u32>,
}

/// A subscription, never with its secret (`webhooksapi::Subscription`).
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Subscription {
    pub(crate) id: String,
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) event_types: Vec<String>,
    #[serde(default)]
    pub(crate) description: String,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) disabled_reason: Option<String>,
    #[serde(default)]
    pub(crate) creator_id: Option<String>,
    pub(crate) revision: i64,
    #[serde(default)]
    pub(crate) last_delivery: Option<LastDelivery>,
}

/// `webhooks.create`'s answer: the only time the secret is shown besides [`Webhooks::rotate_secret`].
#[derive(Deserialize)]
pub(crate) struct Created {
    pub(crate) subscription: Subscription,
    pub(crate) secret: String,
}

/// `webhooks.rotateSecret`'s answer.
#[derive(Deserialize)]
pub(crate) struct RotatedSecret {
    pub(crate) secret: String,
}

/// One send of a delivery, or a ping (`webhooksapi::Attempt`).
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Attempt {
    pub(crate) number: u32,
    pub(crate) attempted_at: String,
    #[serde(default)]
    pub(crate) status: Option<u32>,
    #[serde(default)]
    pub(crate) error: Option<String>,
    #[serde(default)]
    pub(crate) duration_ms: u64,
    #[serde(default)]
    pub(crate) response_body: String,
    #[serde(default)]
    pub(crate) response_truncated: bool,
}

/// A delivery as a list shows it (`webhooksapi::DeliverySummary`).
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct DeliverySummary {
    pub(crate) id: String,
    pub(crate) event_type: String,
    #[serde(default)]
    pub(crate) event_version: u32,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) attempts: u32,
    #[serde(default)]
    pub(crate) created_at: String,
    #[serde(default)]
    pub(crate) last_status: Option<u32>,
    #[serde(default)]
    pub(crate) next_attempt_at: Option<String>,
}

/// One page of `webhooks.deliveries`, newest first; `next_cursor` is empty on the last page.
#[derive(Debug, Deserialize)]
pub(crate) struct DeliveryPage {
    pub(crate) deliveries: Vec<DeliverySummary>,
    #[serde(default)]
    pub(crate) next_cursor: String,
}

/// A delivery with its request and attempts, oldest attempt first (`webhooksapi::Delivery`); the request body is
/// cut at 20 KiB by the op.
#[derive(Debug, Deserialize)]
pub(crate) struct Delivery {
    pub(crate) summary: DeliverySummary,
    pub(crate) subscription_id: String,
    #[serde(default)]
    pub(crate) request_body: String,
    #[serde(default)]
    pub(crate) request_truncated: bool,
    #[serde(default)]
    pub(crate) attempts: Vec<Attempt>,
}

/// The fields `webhooks.update` changes; a `None` is left as it is.
#[derive(Default)]
pub(crate) struct Change {
    pub(crate) url: Option<String>,
    pub(crate) event_types: Option<Vec<String>>,
    pub(crate) description: Option<String>,
    pub(crate) active: Option<bool>,
}

/// The webhooks ops as the user whose access token is `bearer`.
pub(crate) struct Webhooks<'a> {
    gateway: &'a Gateway,
    bearer: &'a str,
}

impl Gateway {
    /// The webhooks ops as the user whose access token is `bearer`.
    pub(crate) fn webhooks<'a>(&'a self, bearer: &'a str) -> Webhooks<'a> {
        Webhooks { gateway: self, bearer }
    }
}

impl Webhooks<'_> {
    /// The event types the sources of `kind` declare (`webhooks.sources`).
    pub(crate) async fn sources(&self, kind: &str) -> Result<Vec<OfferedEventType>, OpError> {
        let body = serde_json::json!({ "kind": kind });
        self.gateway
            .call("webhooks/sources/list", Some(self.bearer), &body)
            .await
    }

    /// The subscriptions on `resource` of `kind`, oldest first (`webhooks.list`).
    pub(crate) async fn list(&self, kind: &str, resource: &str) -> Result<Vec<Subscription>, OpError> {
        let body = serde_json::json!({ "kind": kind, "resource": resource });
        self.gateway
            .call("webhooks/subscriptions/list", Some(self.bearer), &body)
            .await
    }

    /// Subscribes `url` to `event_types` on `resource` and answers the new secret (`webhooks.create`).
    pub(crate) async fn create(
        &self,
        kind: &str,
        resource: &str,
        url: &str,
        event_types: &[String],
        description: &str,
    ) -> Result<Created, OpError> {
        let body = serde_json::json!({
            "kind": kind,
            "resource": resource,
            "url": url,
            "event_types": event_types,
            "description": description,
        });
        self.gateway
            .call("webhooks/subscriptions", Some(self.bearer), &body)
            .await
    }

    /// Changes the fields `change` gives on subscription `id` at `revision` (`webhooks.update`); another revision
    /// is Conflict.
    pub(crate) async fn update(&self, id: &str, revision: i64, change: &Change) -> Result<Subscription, OpError> {
        let path = format!("webhooks/subscriptions/{}/update", encode_segment(id)?);
        let body = serde_json::json!({
            "revision": revision,
            "url": change.url,
            "event_types": change.event_types,
            "description": change.description,
            "active": change.active,
        });
        self.gateway.call(&path, Some(self.bearer), &body).await
    }

    /// Deletes subscription `id` with its deliveries (`webhooks.delete`).
    pub(crate) async fn delete(&self, id: &str) -> Result<(), OpError> {
        let path = format!("webhooks/subscriptions/{}/delete", encode_segment(id)?);
        self.gateway
            .send(&path, Some(self.bearer), &serde_json::json!({}))
            .await
            .map(drop)
    }

    /// Replaces subscription `id`'s secret and answers the new one (`webhooks.rotateSecret`).
    pub(crate) async fn rotate_secret(&self, id: &str) -> Result<RotatedSecret, OpError> {
        let path = format!("webhooks/subscriptions/{}/rotate-secret", encode_segment(id)?);
        self.gateway
            .call(&path, Some(self.bearer), &serde_json::json!({}))
            .await
    }

    /// Sends one ping to subscription `id` now and answers the attempt (`webhooks.ping`).
    pub(crate) async fn ping(&self, id: &str) -> Result<Attempt, OpError> {
        let path = format!("webhooks/subscriptions/{}/ping", encode_segment(id)?);
        self.gateway
            .call(&path, Some(self.bearer), &serde_json::json!({}))
            .await
    }

    /// The page from `cursor` (empty: the first) of subscription `id`'s deliveries (`webhooks.deliveries`).
    pub(crate) async fn deliveries(&self, id: &str, cursor: &str, limit: u32) -> Result<DeliveryPage, OpError> {
        let path = format!("webhooks/subscriptions/{}/deliveries/list", encode_segment(id)?);
        let body = serde_json::json!({ "cursor": cursor, "limit": limit });
        self.gateway.call(&path, Some(self.bearer), &body).await
    }

    /// Delivery `id` with its request body and attempts (`webhooks.delivery`).
    pub(crate) async fn delivery(&self, id: &str) -> Result<Delivery, OpError> {
        let path = format!("webhooks/deliveries/{}/get", encode_segment(id)?);
        self.gateway
            .call(&path, Some(self.bearer), &serde_json::json!({}))
            .await
    }

    /// Queues delivery `id` again under the same id (`webhooks.redeliver`); a pending one, or one whose subscription
    /// is disabled, is Conflict.
    pub(crate) async fn redeliver(&self, id: &str) -> Result<(), OpError> {
        let path = format!("webhooks/deliveries/{}/redeliver", encode_segment(id)?);
        self.gateway
            .send(&path, Some(self.bearer), &serde_json::json!({}))
            .await
            .map(drop)
    }
}
