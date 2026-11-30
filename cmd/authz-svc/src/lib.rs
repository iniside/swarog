//! Library half of `authz-svc`'s composition root: the real module list, extracted so
//! `tools/checkmodules` can build the SAME set the process boots without hand-mirroring
//! it. `main.rs` resolves the accounts peer edge address from env into a [`ProcessWiring`]
//! and calls `modules(&wiring)`; the checker harness builds an empty `ProcessWiring` and
//! gets the same default back from [`ProcessWiring::peer_or`]. This crate never touches I/O.

use lifecycle::{Module, ProcessWiring};

/// authz-svc hosts authz and fills its `accounts` dependency with a `remote::Stub` that
/// dials accounts-svc over the QUIC edge: `Authz::requires` declares `accounts` and its
/// `init` resolves `require::<dyn Directory>(accountsapi::directory_rpc::REGISTRY_KEY)` and
/// `require::<dyn ClientDirectory>(accountsapi::client_directory_rpc::REGISTRY_KEY)` (a grant
/// checks its player or client exists), so the stub `provide`s an edge-backed client of each
/// under the same key.
pub fn modules(wiring: &ProcessWiring) -> Vec<Box<dyn Module>> {
    vec![
        Box::new(metrics::Metrics::new()), // core-infra: mounts GET /metrics + contributes the record layer
        Box::new(authz::Authz::new()),
        // `remote` is generic: this composition root injects accounts' swap closures
        // explicitly, so `remote` never names `accounts` and this crate never imports its IMPL.
        Box::new(remote::Stub::new(
            "accounts",
            wiring.peer_or("accounts", "127.0.0.1:9003"),
            accountsrpc::remote_factories(),
        )),
    ]
}
