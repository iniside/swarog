//! The webhook route of payments through the real gateway-svc binary, in front of the module's own routes.

use std::time::{Duration, Instant};

use lifecycle::{Context, Module as _};
use reqwest::Client;

mod support;

use support::{free_tcp_port, free_udp_port, fresh_dir, spawn_gateway};

const BOOT_HANG_GUARD: Duration = Duration::from_secs(60);

#[tokio::test(flavor = "multi_thread")]
async fn gateway_svc_passes_a_providers_webhook_to_payments_without_a_key_or_a_user() {
    let Some(pool) = testdb::test_pool().await else { return };
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool, transport.handle());
    let module = payments::PaymentsModule::new();
    module.register(&ctx).unwrap();
    module.migrate(&ctx).await.unwrap();
    module.init(&ctx).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = listener.local_addr().unwrap().to_string();
    let app = ctx.take_router();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let front = format!("127.0.0.1:{}", free_tcp_port());
    let dir = fresh_dir("payments-webhooks");
    let env = [("PORT", front.as_str()), ("PAYMENTS_HTTP_ADDR", origin.as_str())];
    let mut gateway = spawn_gateway(&dir, "off", &env, free_udp_port());
    let client = Client::new();
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    while client.get(format!("http://{front}/healthz")).send().await.is_err() {
        assert!(
            gateway.exited().is_none() && Instant::now() < deadline,
            "gateway-svc serves no HTTP; log:\n{}",
            gateway.log_text()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let ask = async |path: &str| {
        let url = format!("http://{front}{path}");
        let answer = client.post(url).body("{}").send().await.unwrap();
        (answer.status().as_u16(), answer.text().await.unwrap())
    };
    // The answer is the module's own: the front door knows no provider.
    let unknown = ask("/payments/webhooks/nobody").await;
    assert_eq!(unknown, (404, "no payment provider \"nobody\"".to_owned()));
    let beside = ask("/payments/webhooksx/nobody").await;
    assert!(beside.0 == 404 && !beside.1.contains("payment provider"), "{beside:?}");
}
