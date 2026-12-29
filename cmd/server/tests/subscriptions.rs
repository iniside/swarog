//! The real monolith against an empty database of its own: it gets ready with the subscriptions module in it and answers
//! through its front door that nothing can be subscribed to.
#![cfg(feature = "subscriptions")]

mod support;

use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread")]
async fn the_monolith_boots_and_offers_no_subscription() {
    let Some(monolith) = support::Monolith::boot("subscriptions").await else {
        return;
    };
    let guest = monolith.guest().await;
    let resp = monolith
        .http
        .post(format!("{}/subscriptions/offers/list", monolith.origin))
        .header("X-Api-Key", "dev-key-server")
        .bearer_auth(guest["token"].as_str().unwrap())
        .json(&json!({"product_ids": ["00000000-0000-4000-8000-000000000001"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200, "log:\n{}", monolith.server.log_text());
    assert_eq!(resp.json::<Value>().await.unwrap(), json!([]));
    monolith.down().await;
}
