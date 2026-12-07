//! `GET /push` — the WebSocket transport half of the push hub: the upgrade, the
//! credential handshake, the per-connection registry and the per-connection task.
//!
//! It owns SOCKETS and their addressing, not the hub model (`core/push` owns
//! `ConnId`/`Target`/`Message`). What lives here is everything that would otherwise be
//! spread across an accept path: the aggregate bounds, the one place a connection is
//! inserted and removed, the task that reads/writes one socket, and — through
//! [`LocalSink`] — the resolution of a `push::Target` against the connections this
//! process owns.
//!
//! **Auth happens AFTER the upgrade, deliberately.** A browser cannot set headers on a
//! WebSocket dial, so a bearer must also be accepted as the first frame; and a credential
//! refusal must be a typed close the client can act on (`retryable`) rather than an HTTP
//! status it never sees. Credentials are read from `Authorization`/`X-Api-Key` when present and
//! from that first frame otherwise — NEVER from the query string, which lands in access
//! logs, proxy history and browser history.
//!
//! **The aggregate caps are taken BEFORE the upgrade** ([`PushHub::accept`]) so an
//! unauthenticated socket cannot sit in the handshake for free: a connection occupies its
//! slot from the accept to the moment its [`Slot`](crate::push_ws::hub::Slot) guard drops,
//! whether it ever authenticated or not. A cap refusal is therefore an HTTP 503 before the
//! upgrade, not a typed close.

// Read only by the cfg(test) module below: `push_ws_tests.rs` names it through
// `use super::*`.
#[cfg(test)]
use std::collections::VecDeque;
// Read only by the cfg(test) module below, through `use super::*`: the pump that built
// headers moved to `conn.rs`.
#[cfg(test)]
use axum::http::HeaderMap;
// Read only by the cfg(test) module below: `push_ws_tests.rs` decodes frames through
// `use super::*`.
#[cfg(test)]
use base64::Engine;
// Read only by the cfg(test) module below, through `use super::*`: the pump that answered
// an invoke moved to `conn.rs`.
#[cfg(test)]
use opsapi::Status;
// Read only by the cfg(test) module below, through `use super::*`: the ack built here is
// now `conn.rs`'s.
#[cfg(test)]
use push::ConnId;
// Read only by the cfg(test) module below: `push_ws_tests.rs` names them through
// `use super::*`, and the code that named them moved to `backplane.rs` with the sink.
#[cfg(test)]
use push::{Message, Target};
// Read only by the cfg(test) module below, through `use super::*`: the pump that named
// them moved to `conn.rs`.
#[cfg(test)]
use tokio::sync::{mpsc, oneshot, Semaphore};
// Read only by the cfg(test) module below: `push_ws_tests.rs` names it in a helper's
// return type through `use super::*`, and the `Outbound`/`Reply` variants that carry it
// moved to `queue.rs`.
#[cfg(test)]
use tokio::sync::OwnedSemaphorePermit;

// `AdmissionDenial`, `KeyCheck` and `KeyDenial` are read only by the cfg(test) module
// below: `push_ws_tests.rs` reaches them through `use super::*`, and the code that named
// them moved to `frame.rs` and `conn.rs`.
#[cfg(test)]
use crate::AdmissionDenial;
#[cfg(test)]
use crate::keys::KeyCheck;
#[cfg(test)]
use crate::keys::KeyDenial;
// Read only by the cfg(test) module below, through `use super::*`: the pump that held it
// moved to `conn.rs`.
#[cfg(test)]
use crate::FrontDoor;

mod backplane;
mod conn;
mod frame;
mod hub;
mod limits;
mod queue;

// The frame protocol, re-bound only for the cfg(test) module below: `push_ws_tests.rs`
// reaches these through `use super::*`, and the pump that named them moved to `conn.rs`,
// which imports `super::frame` directly. `ClientFrame`, `Kind`, `ServerFrame`,
// `parse_hello`, `parse_invoke` and `is_frame_too_large` are deliberately NOT bound:
// nothing outside `conn.rs` names them in either build, so a binding would be an
// `unused_imports` warning; they stay reachable as `frame::…` from inside this module's
// subtree.
#[cfg(test)]
use frame::{CloseCode, close_for, result_frame};

// The fan-out registry, re-bound for this module and, through `use super::*`, for
// `push_ws_tests.rs`. `PushHub` is `pub(crate) use`, not a private `use`, because
// `limits.rs` and `queue.rs` carry intra-doc links to `crate::push_ws::PushHub::shutdown`,
// `::announce` and `::deliver` in files this step may not edit. `Bound`, `Origin` and
// `HubState` are deliberately NOT bound: nothing names them (the tests read `bind`'s fields
// through an inferred type and reach `HubState`'s through `hub.state`), so a binding would be
// an `unused_imports` warning in every build; they stay reachable as `hub::Bound`,
// `hub::Origin` and `hub::HubState` from inside this module's subtree. `Conn` and `hub_of`
// are private to `hub.rs` and have no reader outside it.
pub(crate) use hub::PushHub;
// Read only by the cfg(test) module below: `push_ws_tests.rs` reaches them through
// `use super::*`, and the code that named them moved to `conn.rs` with the pump.
#[cfg(test)]
use hub::{AcceptError, Slot};

// Read only by the cfg(test) module below: `push_ws_tests.rs` reaches it through
// `use super::*` and advances tokio time past it.
#[cfg(test)]
use hub::ORIGIN_IDLE_EVICT;

pub use limits::PushLimits;
pub use limits::{MAX_GROUP_NAME_BYTES, MAX_INVOKE_METHOD_BYTES};
// Read only by the cfg(test) module below: `push_ws_tests.rs` reads it through
// `use super::*`, and the code that spent the budget moved to `conn.rs`.
#[cfg(test)]
use limits::MAX_VERBS_PER_INTERVAL;
// Read only by the cfg(test) module below: `push_ws_tests.rs` reaches these through
// `use super::*`, and the code that names them moved to `limits.rs` with them (and, for
// `MAX_HUBS_PER_CONN`, to `queue.rs`).
#[cfg(test)]
use limits::{
    HANDSHAKE_MS, INBOUND_BURST, INBOUND_RPS, INVOKE_IP_BURST, INVOKE_IP_RPS,
    INVOKE_MAX_IN_FLIGHT, INVOKE_TIMEOUT_MS, LIVENESS_MS, MAX_CONNECTIONS, MAX_FRAME_BYTES,
    MAX_GROUPS_PER_CONN, MAX_HUBS_PER_CONN, MAX_PAYLOAD_BYTES, MAX_PER_IP, MAX_PER_PLAYER,
    MAX_STALE_MS, PRESENCE, PRESENCE_TOPIC, PUSH_STOP_GRACE, QUEUE_DEPTH, REVERIFY_MS,
    TRUSTED_PROXIES, WRITE_MS,
};

// The per-connection queue, re-bound only for the cfg(test) module below:
// `push_ws_tests.rs` reaches these through `use super::*`, and the pump that pushed to the
// lanes moved to `conn.rs`, which imports `super::queue` directly. `InboundBucket` and
// `QueueState` are deliberately NOT bound: nothing outside `queue.rs` names them any more,
// so a binding would be an `unused_imports` warning in every build; they stay reachable as
// `queue::InboundBucket` and `queue::QueueState` from inside this module's subtree.
#[cfg(test)]
use queue::{ConnQueue, Outbound, Reply};
// Read only by the cfg(test) module below: `push_ws_tests.rs` names it through
// `use super::*`, and its only production reader moved to `backplane.rs` with it.
#[cfg(test)]
use queue::STALE;

// The sink and the inbound backplane face, re-bound for this module and, through
// `use super::*`, for `push_ws_tests.rs`. `LocalSink` and `deliver_registration` are
// `pub(crate) use`, not a private `use`, because `lib.rs` names both as
// `push_ws::LocalSink` and `push_ws::deliver_registration` and a private binding is
// invisible from the crate root.
pub(crate) use backplane::{LocalSink, deliver_registration};

// Read only by the cfg(test) module and by rustdoc: `push_ws_tests.rs` calls it through
// `use super::*`, and `hub.rs` carries an intra-doc link to
// `crate::push_ws::deliver_batch` in a file this step may not edit. No production path in
// this file calls it any more — its one caller, `deliver_registration`, moved with it — so
// an ungated binding would be an `unused_imports` warning in every non-test build.
#[cfg(any(test, doc))]
pub(crate) use backplane::deliver_batch;

// Read only by the cfg(test) module below: `push_ws_tests.rs` names it through
// `use super::*`, and the code that names it moved to `backplane.rs` with the const.
#[cfg(test)]
use backplane::DELIVER_METHOD;

// The connection pump, re-bound for this module and, through `use super::*`, for
// `push_ws_tests.rs`. `upgrade` is `pub(crate) use`, not a private `use`, because
// `front.rs` calls `push_ws::upgrade` and a private binding is invisible outside this
// module. `Credentials` is bound ungated and privately, because `frame.rs` imports it as
// `super::Credentials` (`parse_hello` returns it) and a `#[cfg(test)]` binding would leave
// that file uncompilable. `client_ip` and `enqueue_ack` are read only by the cfg(test)
// module below. `run`, `serve`, `write`, `on_client_frame` and `write_close` are
// deliberately NOT bound: nothing outside `conn.rs` names them, so a binding would be an
// `unused_imports` warning in every build; they stay reachable from inside this module's
// subtree.
pub(crate) use conn::upgrade;

// Read only by the cfg(test) module and by rustdoc: `push_ws_tests.rs` names it through
// `use super::*`, and `queue.rs` carries an intra-doc link to
// `crate::push_ws::Inbound::frame` in a file this step may not edit.
#[cfg(any(test, doc))]
pub(crate) use conn::Inbound;

// Read only by rustdoc: `hub.rs` carries an intra-doc link to `crate::push_ws::handshake`
// in a file this step may not edit, and nothing in this crate names it in either build.
#[cfg(doc)]
pub(crate) use conn::handshake;

use conn::Credentials;
#[cfg(test)]
use conn::{client_ip, enqueue_ack};

#[cfg(test)]
#[path = "push_ws_tests.rs"]
mod tests;
