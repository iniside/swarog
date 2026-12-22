//! Library half of `review-svc`'s composition root: the real module list, extracted so
//! `tools/checkmodules` can build the SAME set the process boots without hand-mirroring
//! it. `main.rs` resolves the authz, lorehub and accounts peer edge addresses from env into a
//! [`ProcessWiring`] and calls `modules(&wiring)`; the checker harness builds an empty
//! `ProcessWiring` and gets the same default back from [`ProcessWiring::peer_or`]. This crate
//! never touches I/O.

use lifecycle::{Module, ProcessWiring};

/// review-svc hosts review and fills its `authz`, `lorehub` and `accounts` dependencies with
/// `remote::Stub`s that dial authz-svc, lorehub-svc and accounts-svc over the QUIC edge:
/// `Review::requires` declares all three and its `init` resolves the authz query, lorehub's
/// revisions and accounts' user directory, agents (`parents_of`, which labels the actors of
/// `review.activity`) and report tokens (the check behind `review.reportStatus`) under the keys those stubs `provide`.
pub fn modules(wiring: &ProcessWiring) -> Vec<Box<dyn Module>> {
    vec![
        Box::new(metrics::Metrics::new()), // core-infra: mounts GET /metrics + contributes the record layer
        Box::new(review::Review::new()),
        // `remote` is generic: this composition root injects each provider's swap closures
        // explicitly, so `remote` never names them and this crate never imports their IMPL.
        Box::new(remote::Stub::new(
            "authz",
            wiring.peer_or("authz", "127.0.0.1:9018"),
            authzrpc::remote_factories(),
        )),
        Box::new(remote::Stub::new(
            "lorehub",
            wiring.peer_or("lorehub", "127.0.0.1:9019"),
            lorehubrpc::remote_factories(),
        )),
        Box::new(remote::Stub::new(
            "accounts",
            wiring.peer_or("accounts", "127.0.0.1:9003"),
            accountsrpc::remote_factories(),
        )),
    ]
}
