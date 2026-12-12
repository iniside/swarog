//! Library half of `tracker-svc`'s composition root: the real module list, extracted so
//! `tools/checkmodules` can build the SAME set the process boots without hand-mirroring
//! it. `main.rs` resolves the authz and accounts peer edge addresses from env into a
//! [`ProcessWiring`] and calls `modules(&wiring)`; the checker harness builds an empty
//! `ProcessWiring` and gets the same default back from [`ProcessWiring::peer_or`]. This crate
//! never touches I/O.

use lifecycle::{Module, ProcessWiring};

/// tracker-svc hosts tracker and fills its `authz` and `accounts` dependencies with
/// `remote::Stub`s that dial authz-svc and accounts-svc over the QUIC edge: `Tracker::requires`
/// declares both and its `init` resolves the authz catalog, write and query capabilities and
/// accounts' user directory and agent lookup under the keys those stubs `provide`.
pub fn modules(wiring: &ProcessWiring) -> Vec<Box<dyn Module>> {
    vec![
        Box::new(metrics::Metrics::new()), // core-infra: mounts GET /metrics + contributes the record layer
        Box::new(tracker::Tracker::new()),
        // `remote` is generic: this composition root injects each provider's swap closures
        // explicitly, so `remote` never names them and this crate never imports their IMPL.
        Box::new(remote::Stub::new(
            "authz",
            wiring.peer_or("authz", "127.0.0.1:9018"),
            authzrpc::remote_factories(),
        )),
        Box::new(remote::Stub::new(
            "accounts",
            wiring.peer_or("accounts", "127.0.0.1:9003"),
            accountsrpc::remote_factories(),
        )),
    ]
}
