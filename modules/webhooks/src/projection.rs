use std::sync::OnceLock;

use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use prometheus::{IntCounterVec, Opts};
use sqlx::PgConnection;
use webhooksapi::{Envelope, EnvelopeResource};
use webhooksevents::{DispatchRequested, SourceDeclared, MAX_DATA_BYTES};

use crate::store::{self, Declared};

/// Every live source re-declares every 24 h, so history older than this subscription only
/// repeats what a live producer sends again.
pub(crate) const SOURCE_DECLARED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "webhooks.source-declared.v1",
    start: bus::StartPosition::Genesis,
};

/// A dispatch from before the module was deployed has no subscription to deliver to.
pub(crate) const DISPATCH_REQUESTED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "webhooks.dispatch-requested.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// A user deleted before the module was deployed created no subscription.
pub(crate) const USER_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "webhooks.user-deleted.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// Bytes of a source, kind or action name.
pub(crate) const MAX_NAME_BYTES: usize = 64;
/// Bytes of an event type name.
pub(crate) const MAX_TYPE_NAME_BYTES: usize = 128;
/// Bytes of an event type description.
pub(crate) const MAX_TYPE_DESCRIPTION_BYTES: usize = 1024;
/// Event types one declaration may carry.
pub(crate) const MAX_EVENT_TYPES: usize = 100;
/// Bytes of a dispatch's resource id.
pub(crate) const MAX_RESOURCE_BYTES: usize = 256;
/// Bytes of a dispatch's `occurred_at`.
pub(crate) const MAX_OCCURRED_AT_BYTES: usize = 64;

/// Declarations and dispatches refused by topic and reason. Every refusal answers `Ok(())` and
/// advances the checkpoint, so this counter is where a misbehaving producer shows.
pub(crate) fn ingress_dropped() -> &'static IntCounterVec {
    static C: OnceLock<IntCounterVec> = OnceLock::new();
    C.get_or_init(|| {
        let c = IntCounterVec::new(
            Opts::new(
                "webhooks_ingress_dropped_total",
                "Durable webhooks declarations and dispatches refused, by topic and reason.",
            ),
            &["topic", "reason"],
        )
        .expect("valid webhooks ingress_dropped counter");
        let _ = metrics::register(Box::new(c.clone()));
        c
    })
}

fn drop_declaration(d: &SourceDeclared, reason: &'static str) {
    ingress_dropped().with_label_values(&["source_declared", reason]).inc();
    tracing::warn!(source = %d.source, kind = %d.kind, reason, "webhooks: source declaration refused");
}

fn drop_dispatch(d: &DispatchRequested, reason: &'static str) {
    ingress_dropped()
        .with_label_values(&["dispatch_requested", reason])
        .inc();
    tracing::warn!(
        source = %d.source,
        kind = %d.kind,
        event_type = %d.event_type,
        reason,
        "webhooks: dispatch refused"
    );
}

fn name_ok(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max
}

/// Why `d` cannot be stored.
fn validate_declaration(d: &SourceDeclared) -> Result<(), &'static str> {
    if !name_ok(&d.source, MAX_NAME_BYTES) || !name_ok(&d.kind, MAX_NAME_BYTES) {
        return Err("invalid_source");
    }
    if d.manage_actions.is_empty() || !d.manage_actions.iter().all(|a| name_ok(a, MAX_NAME_BYTES)) {
        return Err("invalid_manage_actions");
    }
    if d.event_types.len() > MAX_EVENT_TYPES {
        return Err("too_many_types");
    }
    let valid = d.event_types.iter().all(|t| {
        name_ok(&t.name, MAX_TYPE_NAME_BYTES)
            && t.description.len() <= MAX_TYPE_DESCRIPTION_BYTES
            && name_ok(&t.read_action, MAX_NAME_BYTES)
    });
    if !valid {
        return Err("invalid_event_type");
    }
    Ok(())
}

/// Stores a declaration in the delivery transaction. A refused or stale one is `Ok`: an `Err`
/// would back the subscription off over one producer's bad declaration.
/// A type name declared twice keeps its first entry.
pub(crate) async fn declare(conn: &mut PgConnection, mut d: SourceDeclared) -> Result<(), BusError> {
    if let Err(reason) = validate_declaration(&d) {
        drop_declaration(&d, reason);
        return Ok(());
    }
    let mut seen = std::collections::HashSet::new();
    d.event_types.retain(|t| seen.insert(t.name.clone()));
    match store::apply_declaration(conn, &d).await.map_err(BusError::transport)? {
        Declared::Applied { taken } => {
            for name in taken {
                tracing::warn!(
                    source = %d.source,
                    kind = %d.kind,
                    event_type = %name,
                    "webhooks: event type already declared by another source of the kind; ignored"
                );
            }
        }
        Declared::Stale => {
            tracing::debug!(source = %d.source, kind = %d.kind, "webhooks: declaration not newer than the stored one");
        }
    }
    Ok(())
}

/// Fans a dispatch out in the delivery transaction; answers the deliveries inserted. A refused
/// dispatch is `Ok(0)`.
pub(crate) async fn dispatch(conn: &mut PgConnection, event_id: &str, d: &DispatchRequested) -> Result<u64, BusError> {
    if !d.data.is_object() {
        drop_dispatch(d, "data_not_object");
        return Ok(0);
    }
    let data_len = serde_json::to_vec(&d.data).map_err(BusError::transport)?.len();
    if data_len > MAX_DATA_BYTES {
        drop_dispatch(d, "oversized");
        return Ok(0);
    }
    if !name_ok(&d.resource, MAX_RESOURCE_BYTES) || d.occurred_at.len() > MAX_OCCURRED_AT_BYTES {
        drop_dispatch(d, "invalid_resource");
        return Ok(0);
    }
    match store::declared_type(conn, &d.kind, &d.event_type)
        .await
        .map_err(BusError::transport)?
    {
        None => {
            drop_dispatch(d, "undeclared_type");
            return Ok(0);
        }
        Some((source, _)) if source != d.source => {
            drop_dispatch(d, "not_the_owner");
            return Ok(0);
        }
        Some((_, version)) if version != i64::from(d.event_version) => {
            drop_dispatch(d, "wrong_version");
            return Ok(0);
        }
        Some(_) => {}
    }
    let envelope = Envelope {
        event_type: d.event_type.clone(),
        version: d.event_version,
        timestamp: d.occurred_at.clone(),
        resource: EnvelopeResource {
            kind: d.kind.clone(),
            id: d.resource.clone(),
        },
        data: d.data.clone(),
    };
    let body = serde_json::to_string(&envelope).map_err(BusError::transport)?;
    store::fan_out(conn, event_id, d, &body)
        .await
        .map_err(BusError::transport)
}

pub(crate) fn on_source_declared<'a>(
    mut delivery: Delivery<'a>,
    e: SourceDeclared,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        declare(conn, e).await
    })
}

pub(crate) fn on_dispatch_requested<'a>(
    mut delivery: Delivery<'a>,
    e: DispatchRequested,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let event_id = delivery.event_id;
        let conn = delivery.tx.downcast::<PgConnection>()?;
        dispatch(conn, event_id, &e).await.map(|_| ())
    })
}

pub(crate) fn on_user_deleted<'a>(
    mut delivery: Delivery<'a>,
    e: accountsevents::UserDeleted,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        let n = store::forget_creator(conn, &e.user_id)
            .await
            .map_err(BusError::transport)?;
        if n > 0 {
            tracing::info!(subscriptions = n, "webhooks: deleted creator's subscriptions disabled");
        }
        Ok(())
    })
}
