use std::sync::{Arc, Mutex};

use lifecycle::ProcessWiring;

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
        .with_peer("store", env_addr("STORE_EDGE_ADDR", "127.0.0.1:9022"))
        .with_peer("payments", env_addr("PAYMENTS_EDGE_ADDR", "127.0.0.1:9029"))
        .with_peer("shipping", env_addr("SHIPPING_EDGE_ADDR", "127.0.0.1:9023"))
        .with_peer("accounts", env_addr("ACCOUNTS_EDGE_ADDR", "127.0.0.1:9003"));
    let mods = subscriptions_svc::modules(&wiring);
    app::run(app::Config::from_env(), mods, Some(edge_server), None).await
}
