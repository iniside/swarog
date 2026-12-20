//! `webhooksevents` — the two command topics of the "webhooks" domain. A module that wants its
//! events sent as webhooks imports this crate and nothing of webhooks: it declares its sources on
//! [`SOURCE_DECLARED`] and requests each send on [`DISPATCH_REQUESTED`]. Only the webhooks module
//! subscribes to them, the mail precedent of a command topic its consumer defines, so adding a
//! producer is a change in that producer only, and a producer boots without webhooks in its
//! process or profile.
//!
//! Both topics ride the **durable** plane. A producer emits [`SourceDeclared`] from `start` in its
//! own transaction, retried in the background with a backoff capped at 30 s, never blocking
//! `start`, and again every 24 h, so a webhooks deployment added later sees every live source within
//! a day. It emits [`DispatchRequested`] in the same transaction as the fact it reports.
//!
//! Webhooks keys a declaration by `(source, kind)` and keeps the stored one unless the incoming
//! [`SourceDeclared::declared_version`] is higher, so an old and a new replica in a rolling deploy do
//! not flip the list. An event type name is unique per kind: a second source declaring a taken name
//! has that type ignored. When several sources declare one kind, managing a subscription on a
//! resource of it needs one of the manage actions of every one of them. A dispatch whose `source` is
//! not the declared owner of `(kind, event_type)`, whose `event_version` is not the declared one or
//! whose `data` is over [`MAX_DATA_BYTES`] is dropped.

use std::sync::LazyLock;

use bus::{define, EventType, HistoryPolicy};
use serde::{Deserialize, Serialize};

/// Bytes of a [`DispatchRequested::data`] serialized as JSON. A producer cuts its own long fields
/// (revision lists, descriptions, comment bodies) to stay within it and marks each cut one with a
/// `<field>_truncated` flag; webhooks drops a larger dispatch.
pub const MAX_DATA_BYTES: usize = 64 * 1024;

/// Bytes of a request or response body the delivery log keeps; the rest is cut.
pub const MAX_LOGGED_BODY_BYTES: usize = 20 * 1024;

/// One event type a source offers.
///
/// Evolve additively (constraint #6): a new field needs `#[serde(default)]` or must be `Option`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredEventType {
    /// Unique per kind, for example `branch.pushed`; the envelope's `type`.
    pub name: String,
    /// The version of `data` the source sends under this name; the envelope's `version`.
    pub version: u32,
    /// Shown to a manager choosing event types.
    pub description: String,
    /// The action on the resource that a subscription's creator must hold to receive this type,
    /// checked at create and before every send.
    pub read_action: String,
}

/// A producer announces the event types it emits for the resources of one authz kind.
///
/// Evolve additively (constraint #6): a new field needs `#[serde(default)]` or must be `Option`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceDeclared {
    /// The producing module's name.
    pub source: String,
    /// The authz kind of the resources the source emits for.
    pub kind: String,
    /// Any one of these actions on a resource lets a caller manage its subscriptions.
    pub manage_actions: Vec<String>,
    pub event_types: Vec<DeclaredEventType>,
    /// A constant the producer bumps whenever it changes this declaration. A type a newer
    /// declaration drops stays on the subscriptions holding it but is no longer offered or sent.
    pub declared_version: u32,
}

/// A producer asks webhooks to send one event to the subscriptions on `resource`.
///
/// Evolve additively (constraint #6): a new field needs `#[serde(default)]` or must be `Option`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchRequested {
    /// Must be the source that declared `(kind, event_type)`.
    pub source: String,
    pub kind: String,
    /// The authz resource id within `kind`.
    pub resource: String,
    pub event_type: String,
    /// Must be the declared version of `event_type`.
    pub event_version: u32,
    /// RFC 3339 UTC time of the fact; the envelope's `timestamp`.
    pub occurred_at: String,
    /// A JSON object, the producer's public payload, owned and versioned by the producer; at most
    /// [`MAX_DATA_BYTES`].
    pub data: serde_json::Value,
}

/// `MinRetention { days: 30 }`: a declaration is re-sent every 24 h, so the log is the delivery
/// path, not the authority. The history policy is IMMUTABLE after the first emit.
pub static SOURCE_DECLARED: LazyLock<EventType<SourceDeclared>> =
    LazyLock::new(|| define("webhooks.source_declared", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`SOURCE_DECLARED`].
pub static DISPATCH_REQUESTED: LazyLock<EventType<DispatchRequested>> = LazyLock::new(|| {
    define(
        "webhooks.dispatch_requested",
        1,
        HistoryPolicy::MinRetention { days: 30 },
    )
});

/// Fully-POPULATED wire sample per defined `(topic, version)`: every field set, so serde's actual
/// JSON keys land in the golden and a silent `#[serde(rename)]` or a reshaped field fails the
/// blocking stage instead of poisoning retained durable JSON.
#[doc(hidden)]
pub fn golden_samples() -> Vec<(&'static str, u32, serde_json::Value)> {
    vec![
        (
            "webhooks.source_declared",
            1,
            serde_json::to_value(sample_source_declared()).expect("SourceDeclared serializes"),
        ),
        (
            "webhooks.dispatch_requested",
            1,
            serde_json::to_value(sample_dispatch_requested()).expect("DispatchRequested serializes"),
        ),
    ]
}

fn sample_source_declared() -> SourceDeclared {
    SourceDeclared {
        source: "lorehub".to_string(),
        kind: "lorehub".to_string(),
        manage_actions: vec!["admin".to_string(), "owner".to_string()],
        event_types: vec![DeclaredEventType {
            name: "branch.pushed".to_string(),
            version: 1,
            description: "A branch's head moved.".to_string(),
            read_action: "read".to_string(),
        }],
        declared_version: 1,
    }
}

fn sample_dispatch_requested() -> DispatchRequested {
    DispatchRequested {
        source: "lorehub".to_string(),
        kind: "lorehub".to_string(),
        resource: "0123456789abcdef0123456789abcdef".to_string(),
        event_type: "branch.pushed".to_string(),
        event_version: 1,
        occurred_at: "2026-12-20T09:50:00Z".to_string(),
        data: serde_json::json!({"branch": "main", "head": "abc123"}),
    }
}

#[cfg(test)]
mod tests;
