//! `accounts-svc` — the accounts fortress process (Step 6). It hosts accounts and
//! stands up one shared QUIC edge server (`EDGE_ADDR`, `:9003` in the run scripts);
//! `accounts` contributes its TokenState + Auth faces to `edge::EDGE_SLOT`
//! (topology-blind), and `app::run` installs them on this server so every front process's
//! gateway pulls the keys and revocations it verifies bearer JWTs against
//! (`accounts.token_state`) and fronts the auth ops over the mutually-authenticated edge.
//!
//! It hosts NO gateway (FrontDoor) module: the single public front door lives only in
//! gateway-svc + the monolith. The typed auth ops (register, login, federated login,
//! guest, link, refresh, me) are
//! fronted by gateway-svc, which dispatches them Remote to this process's edge. What this
//! process DOES serve on its own HTTP port are the Epic web-OAuth browser routes
//! (`POST /accounts/epic/start`, `GET /accounts/epic/callback`) — the accounts module
//! mounts those via `ctx.mount`, independent of any gateway — plus the infra surface
//! (`/healthz`, `/readyz`, `/metrics`). `player.registered` is appended to the shared
//! durable log (app-owned plane, DB ⇒ plane); consumers (audit-svc) pull it with their
//! own workers — no per-process events env, no relay, no `POST /events` sink.
//!
//! It dials authz-svc (`AUTHZ_EDGE_ADDR`) through an optional stub: the token exchange asks
//! authz about the requested resource, and with authz-svc down this process stays ready while
//! an exchange answers `temporarily_unavailable`.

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

    // One shared QUIC edge server for this process. `accounts` contributes its
    // TokenState/Auth faces to `edge::EDGE_SLOT` during `init`; `app::run` applies the
    // contributions onto this server after Build, then `listen`s it.
    let edge_server = Arc::new(Mutex::new(edge::Server::new()));

    let wiring = ProcessWiring::new().with_peer("authz", env_addr("AUTHZ_EDGE_ADDR", "127.0.0.1:9018"));
    let mods = accounts_svc::modules(&wiring);

    // Serves accounts.* on its own mTLS edge (EDGE_ADDR); no player front — accounts
    // is fronted by front processes' gateways (HTTP/QUIC), plus its own Epic OAuth routes.
    app::run(app::Config::from_env(), mods, Some(edge_server), None).await
}
