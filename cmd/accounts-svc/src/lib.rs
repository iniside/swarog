//! Library half of `accounts-svc`'s composition root (Step 10): the real module
//! list, extracted so `tools/checkmodules` can build the SAME set the process boots
//! without hand-mirroring it. `main.rs` resolves the authz peer edge address from env
//! into a [`ProcessWiring`] and calls `modules(&wiring)`, and separately owns the
//! runtime edge server — this crate never touches I/O.

use lifecycle::{Module, ProcessWiring};

/// accounts-svc hosts accounts and dials authz-svc through an OPTIONAL `remote::Stub`:
/// accounts takes the authz query with `try_require` for the token exchange alone, so the
/// stub contributes no `stub:authz` readiness check. With authz-svc down this process stays
/// ready and an exchange answers `temporarily_unavailable`.
pub fn modules(wiring: &ProcessWiring) -> Vec<Box<dyn Module>> {
    vec![
        Box::new(metrics::Metrics::new()), // core-infra: mounts GET /metrics + contributes the record layer
        Box::new(accounts::Accounts::new()),
        // `remote` is generic: this composition root injects authz's swap closures
        // explicitly, so `remote` never names `authz` and this crate never imports its IMPL.
        Box::new(remote::Stub::optional(
            "authz",
            wiring.peer_or("authz", "127.0.0.1:9018"),
            authzrpc::remote_factories(),
        )),
    ]
}

#[cfg(test)]
mod tests;
