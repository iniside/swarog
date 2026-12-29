use std::sync::{Arc, Mutex};

use lifecycle::ProcessWiring;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();
    let edge_server = Arc::new(Mutex::new(edge::Server::new()));
    let mods = subscriptions_svc::modules(&ProcessWiring::new());
    app::run(app::Config::from_env(), mods, Some(edge_server), None).await
}
