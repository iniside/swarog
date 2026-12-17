//! Library half of `lorehub-svc`'s composition root: the real module list, extracted so
//! `tools/checkmodules` can build the SAME set the process boots without hand-mirroring
//! it. `main.rs` resolves the authz and accounts peer edge addresses from env into a [`ProcessWiring`]
//! and calls `modules(&wiring)`; the checker harness builds an empty `ProcessWiring` and
//! gets the same default back from [`ProcessWiring::peer_or`]. This crate never touches I/O.

use lifecycle::{Module, ProcessWiring};

/// lorehub-svc hosts lorehub and fills its `authz` and `accounts` dependencies with `remote::Stub`s
/// that dial authz-svc and accounts-svc over the QUIC edge: `Lorehub::requires` declares both and
/// its `init` resolves the catalog, write and query capabilities under the `authz` keys, and the
/// token verifier, the user and client directories, the agents and, with the event bridge configured, the
/// service-token mint under the `accounts` keys, that the stubs `provide`.
pub fn modules(wiring: &ProcessWiring) -> Vec<Box<dyn Module>> {
    vec![
        Box::new(metrics::Metrics::new()), // core-infra: mounts GET /metrics + contributes the record layer
        Box::new(lorehub::Lorehub::new()),
        // `remote` is generic: this composition root injects authz's swap closures
        // explicitly, so `remote` never names `authz` and this crate never imports its IMPL.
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
