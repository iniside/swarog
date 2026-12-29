//! The real monolith against an empty database of its own: it gets ready with the subscriptions module in it, answers
//! through its front door that nothing can be subscribed to, and its job asks the real `payments` about a start.
#![cfg(feature = "subscriptions")]

mod support;

use std::time::{Duration, Instant};

use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread")]
async fn the_monolith_offers_no_subscription_and_ends_a_start_without_a_card() {
    let Some(monolith) = support::Monolith::boot("subscriptions").await else {
        return;
    };
    let guest = monolith.guest().await;
    let ask = async |path: &str, body: Value| {
        let resp = monolith
            .http
            .post(format!("{}/subscriptions{path}", monolith.origin))
            .header("X-Api-Key", "dev-key-server")
            .bearer_auth(guest["token"].as_str().unwrap())
            .json(&body)
            .send()
            .await
            .unwrap();
        (resp.status().as_u16(), resp.text().await.unwrap())
    };
    let product = "00000000-0000-4000-8000-000000000001";
    let offers = ask("/offers/list", json!({"product_ids": [product]})).await;
    assert_eq!(offers, (200, "[]".to_owned()), "log:\n{}", monolith.server.log_text());
    let wish = json!({
        "product_id": product, "quantity": 1, "rhythm_months": 1, "delivery_method": "courier", "address_id": "home",
        "method_id": "card", "shown_total": 3300, "currency": "PLN", "consent_version": "any", "language": "pl",
    });
    let start = ask("", json!({"idempotency_key": "key", "subscription": wish})).await;
    assert!(start.0 == 503 && start.1.contains("not_open: "), "{start:?}");

    sqlx::query(
        "SELECT subscriptions.begin_subscription($1, 'key', $2::jsonb, 10, 3300, 'PLN', 'pl', 'version', 'text', \
         'Europe/Warsaw', 3, 20, interval '0')",
    )
    .bind(guest["user_id"].as_str().unwrap())
    .bind(wish.to_string())
    .execute(&monolith.pool)
    .await
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let state: String =
            sqlx::query_scalar("SELECT concat_ws(' ', state, state_reason) FROM subscriptions.subscriptions")
                .fetch_one(&monolith.pool)
                .await
                .unwrap();
        if state == "ended start_method_unusable" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{state}; log:\n{}",
            monolith.server.log_text()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    monolith.down().await;
}
