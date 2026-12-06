//! The peer resolver seam — late-binding of a stub's address: the [`PeerResolver`] the
//! dialer and probe call, the [`PeerSource`] a stub is built from, and the constant
//! resolver that backs a fixed address.

use std::sync::Arc;

use futures::future::BoxFuture;

use crate::PeerListResolver;

// ---------------------------------------------------------------------------
// The peer resolver seam — late-binding of a stub's address.
// ---------------------------------------------------------------------------

/// Resolves a peer's edge address `host:port` AT DIAL TIME (not frozen at boot), so an
/// address change is picked up without restarting the consumer. Invoked inside
/// [`EdgeDialer::dial`](crate::dialer::Dialer::dial) where the frozen string used to be parsed, and by the stub's
/// background probe loop; because [`crate::Reconnecting::get`] re-dials after a proven
/// connection-fatal reset, a resolver that returns a NEW address on the next call makes
/// re-resolve-on-reconnect fall out for free.
///
/// Returns an unparsed `host:port` string (parsed lazily by the dialer, preserving the
/// Unavailable-not-panic taxonomy) or a human error the dialer maps to
/// [`opsapi::Status::Unavailable`] (503) — an unresolvable peer is exactly as
/// unavailable as an unreachable one. In the single-address phase the resolver returns
/// one address; the LIST/load-balancing is a later phase.
pub type PeerResolver =
    Arc<dyn Fn() -> BoxFuture<'static, Result<String, String>> + Send + Sync>;

/// Where a [`crate::Stub`]'s address(es) come from — and, with it, whether the stub's capability
/// caller is a single self-healing [`crate::Reconnecting`] conn or a round-robin [`crate::Pool`] across
/// N instances. Each variant carries a boot SNAPSHOT (fed to the gateway route table via
/// [`opsapi::PEER_SLOT`], contributed in `init` before any I/O — so it cannot itself
/// re-resolve):
///
/// * [`PeerSource::fixed`] — one constant address, [`crate::Reconnecting`] over a
///   [`constant_resolver`]. The STANDALONE wiring: byte-identical boot, no re-resolve, no
///   pool. (Also the monolith / checker path via the `impl Into<PeerSource>` string
///   conversions, which keep every existing `Stub::new(provider, "host:port", …)` call
///   site unchanged.)
/// * [`PeerSource::resolving`] — one boot address plus a live single-address
///   [`PeerResolver`] (A5). Still a single [`crate::Reconnecting`] conn; kept for the
///   single-instance managed re-resolve case and its regression tests.
/// * [`PeerSource::pooled`] — the boot instance SET plus a live [`PeerListResolver`] (C2).
///   The stub's capability caller becomes a [`crate::Pool`] that round-robins across the
///   provider's live instances and re-resolves the LIST live. The MANAGED multi-instance
///   wiring. A one-element set degenerates to a pool-of-1.
pub enum PeerSource {
    /// A single self-healing connection over one live-resolving address.
    Single {
        boot_addr: String,
        resolver: PeerResolver,
    },
    /// A round-robin pool over the provider's live instance SET.
    Pooled {
        boot_addrs: Vec<String>,
        list: PeerListResolver,
    },
}

impl PeerSource {
    /// A constant address: the boot snapshot AND every dial resolve to the same value,
    /// so nothing re-resolves. The standalone wiring (a fixed env `host:port`).
    pub fn fixed(addr: impl Into<String>) -> PeerSource {
        let addr = addr.into();
        PeerSource::Single {
            boot_addr: addr.clone(),
            resolver: constant_resolver(addr),
        }
    }

    /// A boot snapshot (for the PEER_SLOT contribution the gateway route table reads)
    /// plus a live [`PeerResolver`] invoked on every dial — the managed single-instance
    /// wiring, where an orchestrator may move the one peer and the reconnecting caller
    /// must pick it up without a consumer restart.
    pub fn resolving(boot_addr: impl Into<String>, resolver: PeerResolver) -> PeerSource {
        PeerSource::Single {
            boot_addr: boot_addr.into(),
            resolver,
        }
    }

    /// A boot instance SET (contributed to PEER_SLOT so a co-hosted gateway route table
    /// pools across the same set) plus a live [`PeerListResolver`] — the managed
    /// multi-instance wiring (C2). The stub's capability caller is a [`crate::Pool`] that
    /// round-robins across the live instances and re-resolves the list on its own
    /// cadence.
    pub fn pooled(boot_addrs: Vec<String>, list: PeerListResolver) -> PeerSource {
        PeerSource::Pooled { boot_addrs, list }
    }
}

impl From<&str> for PeerSource {
    fn from(addr: &str) -> Self {
        PeerSource::fixed(addr)
    }
}
impl From<&String> for PeerSource {
    fn from(addr: &String) -> Self {
        PeerSource::fixed(addr.clone())
    }
}
impl From<String> for PeerSource {
    fn from(addr: String) -> Self {
        PeerSource::fixed(addr)
    }
}

/// A [`PeerResolver`] that always yields `addr` — no re-resolution. Backs
/// [`PeerSource::fixed`] and the test-only edge caller.
pub(crate) fn constant_resolver(addr: String) -> PeerResolver {
    Arc::new(move || {
        let addr = addr.clone();
        Box::pin(async move { Ok(addr) })
    })
}
