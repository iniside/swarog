//! The boot hook — a start-time async action a factory registers, run by the owning
//! stub in `start`: the [`RemoteBoot`] action, the [`BOOT_SLOT`] it is contributed to,
//! and the [`BOOT_TIMEOUT`] bound.

use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;

// ---------------------------------------------------------------------------
// The boot hook (Step 5) — a start-time async action a factory registers, run by
// the owning `Stub` in `start`.
// ---------------------------------------------------------------------------

/// The contrib slot [`RemoteBoot`] boot hooks are contributed to (by a factory in
/// [`Stub::register`](lifecycle::Module::register)) and each [`crate::Stub`] drains in `start`.
pub const BOOT_SLOT: contrib::Slot<RemoteBoot> = contrib::Slot::new("remote.boot");

/// Upper bound on one [`RemoteBoot`] hook (Step 11). Deliberately generous compared
/// to `edge::client::DIAL_DEADLINE` (5s, `core/edge`): a dial fails fast against a
/// dead/unreachable peer, but a boot hook's peer already answered the QUIC
/// handshake — it is presumed alive and doing real work (e.g. `configrpc`'s
/// `CachedConfig` boot-fill `snapshot()` call), so a slow-but-eventually-successful
/// boot should be given real headroom rather than racing the dial timeout. It still
/// MUST be finite: without a bound, a peer that accepts the connection but never
/// answers pins this hook forever — and because `App::start` awaits module starts
/// sequentially and unbounded, every module started after this stub never gets a
/// chance to run either. This is a core-leaf constant (never reads env — Hard
/// Constraint 1/5 in the workspace root doc); if a deployment ever needs a
/// different value, thread it through [`crate::Stub::new`] the way the `peer` source already is,
/// NOT env.
pub(crate) const BOOT_TIMEOUT: Duration = Duration::from_secs(10);

/// A start-time async action bound to a provider, produced by a factory that needs a
/// boot step the pure `register` swap cannot do (a `register` is synchronous + does no
/// I/O). The canonical case is `configrpc`'s `CachedConfig`: the swap `provide`s the
/// cache in `register`, but the cache must be BOOT-FILLED by one async `snapshot()`
/// call, and that must FAIL LOUD if the peer is down. `RemoteBoot` carries that async
/// fill; the [`crate::Stub`] runs it in `start`.
///
/// `provider` scopes the hook: a process can hold several `Stub`s (each drains
/// [`BOOT_SLOT`]), so each `Stub` runs ONLY the hooks tagged with its OWN provider —
/// so a hook runs exactly once, in its own provider's stub lifecycle.
#[derive(Clone)]
pub struct RemoteBoot {
    /// The provider this boot belongs to (matches the owning [`crate::Stub::provider`]).
    pub(crate) provider: String,
    /// The async boot action, run once by the `Stub` in `start`.
    pub(crate) boot: Arc<dyn Fn() -> BoxFuture<'static, anyhow::Result<()>> + Send + Sync>,
}

impl RemoteBoot {
    /// Binds a boot closure to `provider`. The closure is run once, in that provider's
    /// [`crate::Stub`] `start`; an `Err` fails the process startup loudly.
    pub fn new<F>(provider: &str, boot: F) -> RemoteBoot
    where
        F: Fn() -> BoxFuture<'static, anyhow::Result<()>> + Send + Sync + 'static,
    {
        RemoteBoot {
            provider: provider.to_string(),
            boot: Arc::new(boot),
        }
    }
}
