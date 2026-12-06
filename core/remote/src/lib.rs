//! `remote` — the registry SWAP that makes the split topology-blind (port of Go's
//! `modules/remote`). When a process hosts a consumer whose provider lives in ANOTHER
//! process, `main` adds a [`Stub`] for that provider. In phase-1 `register` the stub
//! `provide`s a generated edge CLIENT under the SAME capability key(s) the local impl
//! would, so the consumer's `require::<dyn Trait>(key)` resolves to a real QUIC caller
//! across the process boundary — the consumer code is unchanged, unaware which it got.
//!
//! As of Step 4 `remote` is **generic** process infrastructure in `core/`: it imports
//! only the foundations + `edge`, and NEVER any `api/` crate. The provider-swap
//! actions arrive as a `Vec<`[`RemoteFactory`]`>` — boxed closures produced by each
//! domain's `<name>rpc::remote_factories()` and passed into [`Stub::new`] by the
//! composition root (`cmd/*`). Each closure `provide`s a generated edge `Client` under
//! the SAME capability key the local impl would, and/or contributes front-door route
//! bindings. The generated `Client` implements the capability trait over an
//! [`opsapi::Caller`], and the wire shape + method names are OWNED by that generated
//! glue, so wire drift between the two sides is impossible — and `remote` never needs
//! to name the provider (it used to `match` on the provider string; that is gone).
//!
//! ## Front-door route bindings (the unified front-door end-state)
//! Beyond the capability swap, each provider arm ALSO contributes that provider's
//! `route_bindings()` — its `#[http]` [`opsapi::Operation`]+[`opsapi::OpBinding`]
//! pairs — into [`opsapi::SLOT`]/[`opsapi::BINDING_SLOT`] but NEVER [`opsapi::LOCAL_SLOT`]
//! (no local invoker exists here), so the gateway route table `select_kind`s the op
//! as `Remote` and dispatches it over the edge. The side effect is deliberate: ANY
//! process holding a `Stub` becomes front-capable for that provider. inventory-svc
//! already holds a `characters` stub, so after this it also routes `/characters` ops
//! remotely from its own front — the unified front-door end-state (a dedicated
//! `gateway-svc` is just a process whose ONLY modules are stubs).
//!
//! **Invariant — a `Stub` and its provider module are mutually exclusive in one
//! process.** A process holding BOTH `Stub("X")` and the real `X` module would
//! contribute X's routes twice (the module's own `operations()` + the stub's
//! `route_bindings()`). Stubs stand in ONLY for absent providers, so no binary does
//! this today; keep it that way (gateway-svc stays stub-only).
//!
//! ## The reconnecting caller
//! [`Reconnecting`] is a self-healing [`opsapi::Caller`]: it dials the peer LAZILY on
//! first use, holds the connection for reuse (persistent conn, stream-per-call), and
//! on a proven connection-fatal error drops the connection, but replays only methods
//! explicitly marked retry-safe; mutations return the first error and the next
//! request redials. Stream-local failures and peer answers preserve the shared
//! connection and are never replayed.
//! A dial failure — the peer is down — propagates to
//! the consumer, which maps it to a 503. The retry logic is generic over a private
//! [`Dialer`]/[`Conn`] seam so it is unit-testable with a fake transport (no QUIC).

// The crate's cfg(test) modules reach these through `use super::*` / `crate::X`; a
// non-test build has no reader.
#[cfg(test)]
use std::sync::{Arc, Mutex as StdMutex};
#[cfg(test)]
use std::time::Duration;

#[cfg(test)]
use async_trait::async_trait;
#[cfg(test)]
use lifecycle::{Context, Module};
#[cfg(test)]
use opsapi::{Caller, Error, RetryMode};

// ---------------------------------------------------------------------------
// The orchestrator agent's `resolve` client. It lives here (rather than in a
// `cmd/*` root) because it is `Stub`'s re-resolve source: `cmd/gateway-svc`'s main
// binds it into a [`PeerResolver`] (A5, single) or [`PeerListResolver`] (C2, the
// instance list) and threads it through [`PeerSource`], so a `Stub`'s
// [`Reconnecting`] conn or [`Pool`] re-resolves live without a consumer restart.
// ---------------------------------------------------------------------------
pub mod resolve;

/// The push backplane sender: a bounded queue, its drain task and the `Module` that owns
/// both. Separate file — it is a sender built ON the pool, not part of the swap.
mod push_backplane;
pub use push_backplane::PushSender;
pub use resolve::{resolve_peer, AddrKind, ErrorCode, ResolveError};

mod dialer;
#[doc(hidden)]
pub use dialer::test_only_reconnecting_edge_caller;
pub(crate) use dialer::{EdgeDialer, Reconnecting};
// `Conn`/`Dialer` are named only by public docs and the cfg(test) test modules.
#[allow(unused_imports)]
pub(crate) use dialer::{Conn, Dialer};
#[cfg(test)]
pub(crate) use dialer::{map_edge_call_failure, CallFailure, FailureProvenance};

mod peer;
pub use peer::{PeerResolver, PeerSource};
pub(crate) use peer::constant_resolver;

mod describe;
pub use describe::describe;

mod boot;
pub use boot::{RemoteBoot, BOOT_SLOT};
pub(crate) use boot::BOOT_TIMEOUT;

mod instance;
pub(crate) use instance::{
    coarse_now_secs, edge_instance_factory, Instance, InstanceFactory, probe_loop,
    PROBE_INTERVAL_READY, PROBE_INTERVAL_UNREADY, PROBE_STOP_GRACE, readiness_verdict,
};
// `InstanceCloser`, `InstanceHealth`, `PROBE_STALL_MAX` and `probe_peer` are named only by the
// cfg(test) test modules and by doc links.
#[allow(unused_imports)]
pub(crate) use instance::{InstanceCloser, InstanceHealth, probe_peer, PROBE_STALL_MAX};

mod pool;
pub use pool::{PeerListResolver, Pool};
pub(crate) use pool::{FanoutState, POOL_REFRESH_INTERVAL};
// `FANOUT_CALL_TIMEOUT` and `FANOUT_UNHEALTHY_TIMEOUT` are named only by doc links, in
// `push_backplane.rs` and in the cfg(test) modules.
#[allow(unused_imports)]
pub(crate) use pool::{FANOUT_CALL_TIMEOUT, FANOUT_UNHEALTHY_TIMEOUT};

mod stub;
pub use stub::{RemoteFactory, Stub};
pub(crate) use stub::pool_refresh_loop;
// `Backing` is named only by the cfg(test) test modules.
#[cfg(test)]
pub(crate) use stub::Backing;

// ===========================================================================
// Tests. The reconnecting caller's redial-once logic is exercised with a fake
// dial/conn seam (no QUIC); the injected-factory swap is proven with LOCAL fake
// factories (no `api/` crate — the core-leaf rule), asserting `register` runs every
// factory and that a zero-factory stub fails loudly. The REAL glue factories
// (`<name>rpc::remote_factories()`) are covered by their own crates + split-proof.
// ===========================================================================
#[cfg(test)]
mod tests;

// Step 1 (B1 repro): a real-edge redial test that boots an `edge::Server`, primes the
// crate-private `Reconnecting<EdgeDialer>` cache with a live call, tears the peer down,
// and re-boots it on the SAME port — then loops until the reconnecting caller recovers
// (or a bounded hang-guard fires with the full observed error sequence). Separate file
// per the tests-in-separate-files rule; same crate so it reaches the private seam.
#[cfg(test)]
#[path = "redial_tests.rs"]
mod redial_tests;
