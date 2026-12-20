//! The client-facing `User` ops. Each one asks authz for the caller's actions on the
//! subscription's `(kind, resource)` and checks them against the kind's catalog: no read action of
//! any declared type is NotFound, read without a manage action of every source of the kind is
//! Forbidden. Never log a subscription URL; log subscription ids.

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use authzapi::{AuthzQuery, Principal, PrincipalKind};
use opsapi::{Error, Identity, Status};
use outbound::{Refused, SchemePolicy};
use sealing::Kek;
use sqlx::PgPool;
use webhooksapi::{
    Created, Delivery, DeliveryPage, Envelope, EnvelopeResource, OfferedEventType, RotatedSecret, Subscription, User,
    MAX_CURSOR_BYTES, MAX_DESCRIPTION_BYTES, MAX_PAGE_LIMIT, MAX_URL_BYTES, PING_EVENT_TYPE,
};
use webhooksevents::MAX_LOGGED_BODY_BYTES;

use crate::outbox;
use crate::projection::{MAX_EVENT_TYPES, MAX_NAME_BYTES, MAX_RESOURCE_BYTES};
use crate::send::Outbound;
use crate::store::{self, Catalog, Changes, NewSubscription, PageAfter};

pub(crate) const NO_RESOURCE: &str = "no such resource";
pub(crate) const NO_SUBSCRIPTION: &str = "no such subscription";
pub(crate) const NO_DELIVERY: &str = "no such delivery";
pub(crate) const NOT_A_MANAGER: &str =
    "managing webhooks on this resource needs a manage action of every source of its kind";
pub(crate) const STALE_REVISION: &str = "the subscription changed since it was read";
pub(crate) const NOT_REDELIVERABLE: &str =
    "only a parked or delivered delivery of an active subscription is queued again";

pub(crate) struct WebhooksUser {
    pool: PgPool,
    /// Filled by the module's `init` (a set KEK) or `migrate` (which fails when it is unset).
    kek: Arc<OnceLock<Kek>>,
    authz: Arc<dyn AuthzQuery>,
    outbound: Arc<Outbound>,
}

impl WebhooksUser {
    pub(crate) fn new(
        pool: PgPool,
        kek: Arc<OnceLock<Kek>>,
        authz: Arc<dyn AuthzQuery>,
        outbound: Arc<Outbound>,
    ) -> WebhooksUser {
        WebhooksUser {
            pool,
            kek,
            authz,
            outbound,
        }
    }

    fn kek(&self) -> Result<&Kek, Error> {
        self.kek
            .get()
            .ok_or_else(|| Error::unavailable("webhooks: the secrets KEK is not resolved yet"))
    }

    /// The actions `caller` holds on `resource` of `kind` once it may manage webhooks there.
    pub(crate) async fn managed(
        &self,
        caller: &str,
        kind: &str,
        resource: &str,
        catalog: &Catalog,
    ) -> Result<HashSet<String>, Error> {
        if catalog.types().next().is_none() {
            return Err(Error::not_found(NO_RESOURCE));
        }
        let principal = Principal {
            kind: PrincipalKind::User,
            id: caller.to_string(),
        };
        let held = self
            .authz
            .actions(principal, kind.to_string(), Some(resource.to_string()))
            .await
            .map_err(authz_error)?;
        let held: HashSet<String> = held.global.into_iter().chain(held.resource).collect();
        if !catalog.types().any(|(_, t)| held.contains(&t.read_action)) {
            return Err(Error::not_found(NO_RESOURCE));
        }
        if !catalog
            .0
            .iter()
            .all(|s| s.manage_actions.iter().any(|a| held.contains(a)))
        {
            return Err(Error::forbidden(NOT_A_MANAGER));
        }
        Ok(held)
    }

    /// Subscription `id` once `caller` may manage it, with the caller's actions and the catalog.
    async fn managed_subscription(
        &self,
        caller: &str,
        id: &str,
    ) -> Result<(Subscription, Catalog, HashSet<String>), Error> {
        if !is_uuid(id) {
            return Err(Error::not_found(NO_SUBSCRIPTION));
        }
        let (sub, catalog) = store::subscription(&self.pool, id)
            .await
            .map_err(|e| store_error("load subscription", e))?
            .ok_or_else(|| Error::not_found(NO_SUBSCRIPTION))?;
        let held = self
            .managed(caller, &sub.kind, &sub.resource, &catalog)
            .await
            .map_err(|e| hide_resource(e, NO_SUBSCRIPTION))?;
        Ok((sub, catalog, held))
    }

    /// `url` as stored once it is HTTPS and the guard lets it through.
    async fn checked_url(&self, url: &str) -> Result<String, Error> {
        check_url_len(url)?;
        let target = self
            .outbound
            .guard()
            .validate(url, SchemePolicy::HttpsOnly)
            .await
            .map_err(|refused| Error::invalid(refusal(&refused)))?;
        let url = target.url().to_string();
        check_url_len(&url)?;
        Ok(url)
    }
}

/// The caller's message for a refused URL. The guard's own text names the addresses the host
/// resolved to and the resolver's error; handing those back would let a caller map internal
/// hostnames, so every refusal past the parse says the same thing.
pub(crate) fn refusal(refused: &Refused) -> &'static str {
    match refused {
        Refused::Scheme(_) => URL_NOT_HTTPS,
        Refused::Url(_) | Refused::NoHost => URL_NOT_VALID,
        Refused::Resolve { .. } | Refused::NoAddress { .. } | Refused::Address { .. } => URL_NOT_PUBLIC,
    }
}

/// A NotFound from authz means it does not know the kind its source declared here.
fn authz_error(e: Error) -> Error {
    if e.status == Status::NotFound {
        Error::unavailable(format!("authz: {}", e.msg))
    } else {
        e
    }
}

/// The NotFound of an unreadable resource, named after the object the caller asked for.
fn hide_resource(e: Error, what: &str) -> Error {
    if e.status == Status::NotFound {
        Error::not_found(what)
    } else {
        e
    }
}

fn store_error(op: &'static str, e: impl std::fmt::Display) -> Error {
    tracing::error!(op, error = %e, "webhooks: store call failed");
    Error::unavailable("webhooks: the store is unavailable")
}

fn caller(identity: &Identity) -> Result<String, Error> {
    identity
        .user_id()
        .map(str::to_string)
        .ok_or_else(|| Error::invalid("missing user identity"))
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn check_target(kind: &str, resource: &str) -> Result<(), Error> {
    if kind.trim().is_empty() || kind.len() > MAX_NAME_BYTES {
        return Err(Error::invalid("kind is empty or too long"));
    }
    if resource.trim().is_empty() || resource.len() > MAX_RESOURCE_BYTES {
        return Err(Error::invalid("resource is empty or too long"));
    }
    Ok(())
}

fn check_url_len(url: &str) -> Result<(), Error> {
    if url.len() > MAX_URL_BYTES {
        return Err(Error::invalid(format!("url is longer than {MAX_URL_BYTES} bytes")));
    }
    Ok(())
}

fn check_description(description: &str) -> Result<(), Error> {
    if description.len() > MAX_DESCRIPTION_BYTES {
        return Err(Error::invalid(format!(
            "description is longer than {MAX_DESCRIPTION_BYTES} bytes"
        )));
    }
    Ok(())
}

/// `types` without repeats, once each is offered for the kind (else Invalid) and its read action
/// is in `held` (else Forbidden).
fn checked_types(types: &[String], catalog: &Catalog, held: &HashSet<String>) -> Result<Vec<String>, Error> {
    let mut seen = HashSet::new();
    let types: Vec<String> = types.iter().filter(|t| seen.insert(t.as_str())).cloned().collect();
    if types.is_empty() {
        return Err(Error::invalid("event_types is empty"));
    }
    if types.len() > MAX_EVENT_TYPES {
        return Err(Error::invalid(format!("more than {MAX_EVENT_TYPES} event types")));
    }
    let mut offered = Vec::with_capacity(types.len());
    for name in &types {
        match catalog.offered(name) {
            Some(t) => offered.push(t),
            None => {
                return Err(Error::invalid(format!(
                    "event type {name:?} is not offered for this kind"
                )))
            }
        }
    }
    if let Some(t) = offered.iter().find(|t| !held.contains(&t.read_action)) {
        return Err(Error::forbidden(format!(
            "receiving {:?} needs the {:?} action on the resource",
            t.name, t.read_action
        )));
    }
    Ok(types)
}

/// `body` cut to at most `max` bytes on a character boundary, and whether it was cut.
pub(crate) fn cut(body: &str, max: usize) -> (String, bool) {
    if body.len() <= max {
        return (body.to_string(), false);
    }
    let mut end = max;
    while !body.is_char_boundary(end) {
        end -= 1;
    }
    (body[..end].to_string(), true)
}

pub(crate) const URL_NOT_HTTPS: &str = "url must be https";
pub(crate) const URL_NOT_VALID: &str = "url is not valid";
pub(crate) const URL_NOT_PUBLIC: &str = "url host does not resolve to an allowed public address";

/// The first instant Postgres' timestamptz holds (4714-11-24 00:00 UTC BC) in microseconds since
/// the Unix epoch; the page query turns a cursor's micros back into a timestamptz, so a cursor
/// before it would fail in the store instead of as a malformed cursor.
const MIN_CURSOR_MICROS: i64 = -210_866_803_200_000_000;
/// 294000-01-01 00:00 UTC, inside Postgres' range: the query multiplies the micros as float8, which
/// overflows interval close to `i64::MAX`.
const MAX_CURSOR_MICROS: i64 = 9_215_576_668_800_000_000;

fn encode_cursor(micros: i64, id: &str) -> String {
    format!("{micros}.{id}")
}

fn decode_cursor(cursor: &str) -> Result<Option<PageAfter<'_>>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    let bad = || Error::invalid("malformed cursor");
    if cursor.len() > MAX_CURSOR_BYTES {
        return Err(bad());
    }
    let (micros, id) = cursor.split_once('.').ok_or_else(bad)?;
    let micros = micros.parse::<i64>().map_err(|_| bad())?;
    if !(MIN_CURSOR_MICROS..=MAX_CURSOR_MICROS).contains(&micros) || !is_uuid(id) {
        return Err(bad());
    }
    Ok(Some(PageAfter { micros, id }))
}

#[async_trait]
impl User for WebhooksUser {
    async fn sources(&self, identity: Identity, kind: String) -> Result<Vec<OfferedEventType>, Error> {
        caller(&identity)?;
        let catalog = store::catalog(&self.pool, &kind)
            .await
            .map_err(|e| store_error("load catalog", e))?;
        let mut offered: Vec<OfferedEventType> = catalog
            .types()
            .map(|(s, t)| OfferedEventType {
                name: t.name.clone(),
                version: t.version.clamp(0, i64::from(u32::MAX)) as u32,
                description: t.description.clone(),
                source: s.source.clone(),
                read_action: t.read_action.clone(),
            })
            .collect();
        offered.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(offered)
    }

    async fn list(&self, identity: Identity, kind: String, resource: String) -> Result<Vec<Subscription>, Error> {
        let caller = caller(&identity)?;
        check_target(&kind, &resource)?;
        let catalog = store::catalog(&self.pool, &kind)
            .await
            .map_err(|e| store_error("load catalog", e))?;
        self.managed(&caller, &kind, &resource, &catalog).await?;
        store::subscriptions(&self.pool, &kind, &resource)
            .await
            .map_err(|e| store_error("list subscriptions", e))
    }

    async fn create(
        &self,
        identity: Identity,
        kind: String,
        resource: String,
        url: String,
        event_types: Vec<String>,
        description: String,
    ) -> Result<Created, Error> {
        let caller = caller(&identity)?;
        // The byte caps first, before any statement: they say nothing about the resource.
        check_target(&kind, &resource)?;
        check_url_len(&url)?;
        check_description(&description)?;
        let catalog = store::catalog(&self.pool, &kind)
            .await
            .map_err(|e| store_error("load catalog", e))?;
        let held = self.managed(&caller, &kind, &resource, &catalog).await?;
        let event_types = checked_types(&event_types, &catalog, &held)?;
        let url = self.checked_url(&url).await?;
        let secret = store::new_secret().map_err(|e| store_error("draw secret", e))?;
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(|e| store_error("acquire connection", e))?;
        let subscription = store::insert_subscription(
            &mut conn,
            self.kek()?,
            &NewSubscription {
                kind: &kind,
                resource: &resource,
                url: &url,
                description: &description,
                event_types: &event_types,
                creator_id: &caller,
                secret: &secret,
            },
        )
        .await
        .map_err(|e| store_error("insert subscription", e))?;
        tracing::info!(subscription = %subscription.id, kind = %kind, "webhooks: subscription created");
        Ok(Created { subscription, secret })
    }

    async fn update(
        &self,
        identity: Identity,
        subscription_id: String,
        revision: i64,
        url: Option<String>,
        event_types: Option<Vec<String>>,
        description: Option<String>,
        active: Option<bool>,
    ) -> Result<Subscription, Error> {
        let caller = caller(&identity)?;
        // The byte caps first, before any statement: they say nothing about the subscription.
        if let Some(url) = &url {
            check_url_len(url)?;
        }
        if let Some(description) = &description {
            check_description(description)?;
        }
        let (sub, catalog, held) = self.managed_subscription(&caller, &subscription_id).await?;
        if sub.revision != revision {
            return Err(Error::conflict(STALE_REVISION));
        }
        let re_enable = active == Some(true) && sub.state != webhooksapi::STATE_ACTIVE;
        // New event types and a re-enable make the caller the creator (store::update_subscription),
        // so the caller must read every type the subscription will hold.
        let event_types = match (&event_types, re_enable) {
            (Some(types), _) => Some(checked_types(types, &catalog, &held)?),
            (None, true) => {
                checked_types(&sub.event_types, &catalog, &held)?;
                None
            }
            (None, false) => None,
        };
        let url = match (&url, re_enable) {
            (Some(url), _) => Some(self.checked_url(url).await?),
            (None, true) => {
                self.checked_url(&sub.url).await?;
                None
            }
            (None, false) => None,
        };
        let changes = Changes {
            url: url.as_deref(),
            event_types: event_types.as_deref(),
            description: description.as_deref(),
            active,
            caller: &caller,
        };
        let updated = store::update_subscription(&self.pool, &subscription_id, revision, &changes)
            .await
            .map_err(|e| store_error("update subscription", e))?
            .ok_or_else(|| Error::conflict(STALE_REVISION))?;
        tracing::info!(subscription = %updated.id, revision = updated.revision, "webhooks: subscription updated");
        Ok(updated)
    }

    async fn delete(&self, identity: Identity, subscription_id: String) -> Result<(), Error> {
        let caller = caller(&identity)?;
        self.managed_subscription(&caller, &subscription_id).await?;
        if !store::delete_subscription(&self.pool, &subscription_id)
            .await
            .map_err(|e| store_error("delete subscription", e))?
        {
            return Err(Error::not_found(NO_SUBSCRIPTION));
        }
        tracing::info!(subscription = %subscription_id, "webhooks: subscription deleted");
        Ok(())
    }

    async fn rotate_secret(&self, identity: Identity, subscription_id: String) -> Result<RotatedSecret, Error> {
        let caller = caller(&identity)?;
        self.managed_subscription(&caller, &subscription_id).await?;
        let secret = store::new_secret().map_err(|e| store_error("draw secret", e))?;
        let revision = store::replace_secret(&self.pool, self.kek()?, &subscription_id, &secret)
            .await
            .map_err(|e| store_error("replace secret", e))?
            .ok_or_else(|| Error::not_found(NO_SUBSCRIPTION))?;
        tracing::info!(subscription = %subscription_id, "webhooks: secret rotated");
        Ok(RotatedSecret { secret, revision })
    }

    async fn ping(&self, identity: Identity, subscription_id: String) -> Result<webhooksapi::Attempt, Error> {
        let caller = caller(&identity)?;
        let (sub, _, _) = self.managed_subscription(&caller, &subscription_id).await?;
        let (secret, now) = store::secret_now(&self.pool, self.kek()?, &subscription_id)
            .await
            .map_err(|e| store_error("load secret", e))?
            .ok_or_else(|| Error::not_found(NO_SUBSCRIPTION))?;
        let Some(secret) = secret else {
            tracing::error!(subscription = %subscription_id, "webhooks: the secret does not open under the KEK");
            return Err(Error::unavailable("webhooks: the subscription secret is unavailable"));
        };
        let envelope = Envelope {
            event_type: PING_EVENT_TYPE.to_string(),
            version: 1,
            timestamp: now.clone(),
            resource: EnvelopeResource {
                kind: sub.kind,
                id: sub.resource,
            },
            data: serde_json::json!({}),
        };
        let body = serde_json::to_string(&envelope).map_err(|e| store_error("encode ping", e))?;
        let id = store::new_id().map_err(|e| store_error("draw ping id", e))?;
        let permit = self.outbound.permit().await;
        let sent = self.outbound.send(&permit, &sub.url, &secret, &id, &body).await;
        tracing::info!(subscription = %subscription_id, status = ?sent.status, error = ?sent.error, "webhooks: ping sent");
        Ok(webhooksapi::Attempt {
            number: 1,
            attempted_at: now,
            status: sent.status.map(u32::from),
            error: sent.error,
            duration_ms: sent.duration_ms,
            response_body: sent.response_body,
            response_truncated: sent.response_truncated,
        })
    }

    async fn deliveries(
        &self,
        identity: Identity,
        subscription_id: String,
        cursor: String,
        limit: u32,
    ) -> Result<DeliveryPage, Error> {
        let caller = caller(&identity)?;
        self.managed_subscription(&caller, &subscription_id).await?;
        if limit == 0 {
            return Err(Error::invalid("limit must be at least 1"));
        }
        let after = decode_cursor(&cursor)?;
        let limit = limit.min(MAX_PAGE_LIMIT) as usize;
        let mut rows = store::deliveries(&self.pool, &subscription_id, after, limit as i64 + 1)
            .await
            .map_err(|e| store_error("list deliveries", e))?;
        let next_cursor = if rows.len() > limit {
            rows.truncate(limit);
            rows.last()
                .map(|(d, micros)| encode_cursor(*micros, &d.id))
                .unwrap_or_default()
        } else {
            String::new()
        };
        Ok(DeliveryPage {
            deliveries: rows.into_iter().map(|(d, _)| d).collect(),
            next_cursor,
        })
    }

    async fn delivery(&self, identity: Identity, delivery_id: String) -> Result<Delivery, Error> {
        let caller = caller(&identity)?;
        let (stored, _) = self.managed_delivery(&caller, &delivery_id).await?;
        let (request_body, request_truncated) = cut(&stored.body, MAX_LOGGED_BODY_BYTES);
        let attempts = stored
            .attempts
            .into_iter()
            .map(|mut a| {
                let (body, cut_now) = cut(&a.response_body, MAX_LOGGED_BODY_BYTES);
                a.response_body = body;
                a.response_truncated |= cut_now;
                a
            })
            .collect();
        Ok(Delivery {
            summary: stored.summary,
            subscription_id: stored.subscription_id,
            request_body,
            request_truncated,
            attempts,
        })
    }

    async fn redeliver(&self, identity: Identity, delivery_id: String) -> Result<(), Error> {
        let caller = caller(&identity)?;
        self.managed_delivery(&caller, &delivery_id).await?;
        if !outbox::redeliver(&self.pool, &delivery_id)
            .await
            .map_err(|e| store_error("redeliver", e))?
        {
            return Err(Error::conflict(NOT_REDELIVERABLE));
        }
        tracing::info!(delivery = %delivery_id, "webhooks: delivery queued again");
        Ok(())
    }
}

impl WebhooksUser {
    /// Delivery `id` once `caller` may manage its subscription.
    async fn managed_delivery(
        &self,
        caller: &str,
        id: &str,
    ) -> Result<(store::StoredDelivery, HashSet<String>), Error> {
        if !is_uuid(id) {
            return Err(Error::not_found(NO_DELIVERY));
        }
        let (stored, catalog) = store::delivery(&self.pool, id)
            .await
            .map_err(|e| store_error("load delivery", e))?
            .ok_or_else(|| Error::not_found(NO_DELIVERY))?;
        let held = self
            .managed(caller, &stored.kind, &stored.resource, &catalog)
            .await
            .map_err(|e| hide_resource(e, NO_DELIVERY))?;
        Ok((stored, held))
    }
}
