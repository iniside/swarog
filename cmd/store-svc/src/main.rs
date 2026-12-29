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
        .with_peer("companies", env_addr("COMPANIES_EDGE_ADDR", "127.0.0.1:9028"))
        .with_peer("payments", env_addr("PAYMENTS_EDGE_ADDR", "127.0.0.1:9029"))
        .with_peer("giftcards", env_addr("GIFTCARDS_EDGE_ADDR", "127.0.0.1:9032"));
    let mods = store_svc::modules(&wiring);
    app::run(app::Config::from_env(), mods, Some(edge_server), None).await
}
