//! `webhooks-svc` — the webhooks fortress process. It hosts `webhooks` and stands up one shared
//! QUIC edge server; `app::run` installs on it whatever `webhooks` contributes to
//! `edge::EDGE_SLOT`, so gateway-svc dispatches `webhooks.*` Remote to it.
//!
//! webhooks owns schema `webhooks`, so this process needs a DB pool and thus hosts the
//! durable-events plane (app-owned, DB => plane); its two command topics are consumed there.
//! `app::run` drives the module's `start` and `stop`, so the delivery worker runs here and
//! `/readyz` carries the `webhooks-delivery` check. It dials authz-svc for the creator's rights.
//! It needs `WEBHOOKS_SECRETS_KEK` (required) and reads `WEBHOOKS_OUTBOUND_ALLOWLIST` (optional;
//! unset means empty) and `WEBHOOKS_OUTBOUND_EXTRA_ROOTS` (optional PEM file of extra trusted
//! roots; only the proof fleet sets it).
//!
//! It hosts NO gateway (FrontDoor). Its HTTP port serves only the infra surface
//! (`/healthz`, `/readyz`, `/metrics`).

use std::sync::{Arc, Mutex};

use lifecycle::ProcessWiring;

/// Reads `env_key`, falling back to `default` when unset or blank — a NUMERIC
/// `host:port` (Rust's `SocketAddr` needs a literal IP). The run scripts set the peer
/// edge addresses.
fn env_addr(env_key: &str, default: &str) -> String {
    std::env::var(env_key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();

    let edge_server = Arc::new(Mutex::new(edge::Server::new()));

    let wiring = ProcessWiring::new().with_peer("authz", env_addr("AUTHZ_EDGE_ADDR", "127.0.0.1:9018"));
    let mods = webhooks_svc::modules(&wiring);

    app::run(app::Config::from_env(), mods, Some(edge_server), None).await
}
