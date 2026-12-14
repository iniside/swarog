//! `lorehub-svc` — the lorehub fortress process. It hosts `lorehub` and stands up one shared QUIC
//! edge server; `app::run` installs on it whatever `lorehub` contributes to `edge::EDGE_SLOT`.
//!
//! lorehub owns schema `lorehub`, so this process needs a DB pool and thus hosts the durable-events
//! plane (app-owned, DB ⇒ plane). It dials authz-svc for lorehub's authz capabilities: the
//! catalog its resource kind is declared in, grant writes and queries; and accounts-svc for the
//! token verifier, the user and client directories and, with the event bridge configured, the
//! service-token mint.
//!
//! It hosts NO gateway (FrontDoor). Its HTTP port serves the infra surface (`/healthz`,
//! `/readyz`, `/metrics`) and lorehub's `lore.user.v1` gRPC services, which gateway-svc
//! reaches through its gRPC passthrough (`LOREHUB_HTTP_ADDR`).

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

    let wiring = ProcessWiring::new()
        .with_peer("authz", env_addr("AUTHZ_EDGE_ADDR", "127.0.0.1:9018"))
        .with_peer("accounts", env_addr("ACCOUNTS_EDGE_ADDR", "127.0.0.1:9003"));
    let mods = lorehub_svc::modules(&wiring);

    app::run(app::Config::from_env(), mods, Some(edge_server), None).await
}
