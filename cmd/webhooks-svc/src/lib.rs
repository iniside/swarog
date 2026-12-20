//! Library half of `webhooks-svc`'s composition root: the real module list, extracted so
//! `tools/checkmodules` can build the SAME set the process boots without hand-mirroring
//! it. `main.rs` resolves the authz peer edge address from env into a [`ProcessWiring`] and
//! calls `modules(&wiring)`; the checker harness builds an empty `ProcessWiring` and gets the
//! same default back from [`ProcessWiring::peer_or`]. This crate never touches I/O.

use lifecycle::{Module, ProcessWiring};

/// webhooks-svc hosts webhooks and fills its `authz` dependency with a `remote::Stub` that
/// dials authz-svc over the QUIC edge: `WebhooksModule::requires` declares it and its `init`
/// resolves the authz query under the key that stub `provide`s.
pub fn modules(wiring: &ProcessWiring) -> Vec<Box<dyn Module>> {
    vec![
        Box::new(metrics::Metrics::new()), // core-infra: mounts GET /metrics + contributes the record layer
        Box::new(webhooks::WebhooksModule::new()),
        // `remote` is generic: this composition root injects authz's swap closures
        // explicitly, so `remote` never names `authz` and this crate never imports its IMPL.
        Box::new(remote::Stub::new(
            "authz",
            wiring.peer_or("authz", "127.0.0.1:9018"),
            authzrpc::remote_factories(),
        )),
    ]
}
