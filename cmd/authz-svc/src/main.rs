//! `authz-svc` — the authz fortress process. It hosts `authz` and stands up one shared QUIC
//! edge server; `authz` contributes its `authz.*` faces to `edge::EDGE_SLOT`
//! (topology-blind), and `app::run` installs them so a consumer module elsewhere in the
//! split declares its kinds and writes its grants over the mutually-authenticated edge.
//!
//! authz owns schema `authz`, so this process needs a DB pool and thus hosts the
//! durable-events plane (app-owned, DB ⇒ plane). It dials accounts-svc for authz's
//! `dyn Directory` capability: a grant refuses a player id that names no player.
//!
//! It hosts NO gateway (FrontDoor): every authz op is wire-only. HTTP here is just the infra
//! surface (`/healthz`, `/readyz`, `/metrics`).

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

    // One shared QUIC edge server; `authz` contributes its faces during `init`, `app::run`
    // applies + `listen`s it.
    let edge_server = Arc::new(Mutex::new(edge::Server::new()));

    let wiring = ProcessWiring::new().with_peer("accounts", env_addr("ACCOUNTS_EDGE_ADDR", "127.0.0.1:9003"));
    let mods = authz_svc::modules(&wiring);

    // No player front: authz answers trusted peers over the internal edge only.
    app::run(app::Config::from_env(), mods, Some(edge_server), None).await
}
