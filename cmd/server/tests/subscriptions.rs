//! The real monolith against an empty database of its own: it gets ready with the subscriptions module in it, answers
//! through its front door that nothing can be subscribed to, and its job asks the real `payments` about a start and tells it
//! what a person changes later, and a period `payments` tells is opened.
#![cfg(feature = "subscriptions")]

mod support;

use std::time::{Duration, Instant};

use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread")]
async fn the_monolith_starts_nothing_from_outside_and_brings_changes_to_the_real_schedules() {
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

    // With a card it goes on; every change of the person reaches the schedules, and an ended one is never used again.
    sqlx::query(
        "INSERT INTO payments.methods (id, user_id, customer_id, saving_id, provider, account, mode, customer_ref, \
         method_ref, state) VALUES ('card', $1, 'c', 's', 'fake', 'a', 'test', 'c', 'm', 'active')",
    )
    .bind(guest["user_id"].as_str().unwrap())
    .execute(&monolith.pool)
    .await
    .unwrap();
    // Its next delivery is far away, so that no period comes due meanwhile.
    sqlx::query("UPDATE subscriptions.subscriptions SET state_reason = 'customer', next_delivery = current_date + 40")
        .execute(&monolith.pool)
        .await
        .unwrap();
    let id: String = sqlx::query_scalar("SELECT id FROM subscriptions.subscriptions")
        .fetch_one(&monolith.pool)
        .await
        .unwrap();
    for (call, schedules) in [
        ("resume", "active 3"),
        ("pause", "paused 3"),
        ("resume", "active 3"),
        ("end", "ended"),
        ("resume", "ended, active 3"),
    ] {
        let answer = ask(&format!("/mine/{id}/{call}"), json!({})).await;
        assert_eq!(answer.0, 200, "{call}: {}", answer.1);
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let stand: Option<String> = sqlx::query_scalar(
                "SELECT string_agg(concat_ws(' ', p.state, CASE WHEN p.state <> 'ended' \
                 THEN s.next_delivery - p.next_day END), ', ' ORDER BY p.created_at) \
                 FROM payments.schedules p, subscriptions.subscriptions s",
            )
            .fetch_one(&monolith.pool)
            .await
            .unwrap();
            if stand.as_deref() == Some(schedules) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{call}: {stand:?}; log:\n{}",
                monolith.server.log_text()
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    // Its delivery comes near: the real clock strikes and the period is opened, with the clock set to the one after it. The
    // store does not sell the product, so it waits and nothing is ordered.
    sqlx::query(
        "UPDATE subscriptions.subscriptions SET next_delivery = (now() AT TIME ZONE 'Europe/Warsaw')::date + 3, \
         version = version + 1, schedule_ask_at = now()",
    )
    .execute(&monolith.pool)
    .await
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let stand: String = sqlx::query_scalar(
            "SELECT concat_ws(' ', (SELECT string_agg(concat_ws(' ', number, state, obstacle), ', ' ORDER BY number) \
             FROM subscriptions.periods), (SELECT s.next_delivery - p.next_day FROM payments.schedules p \
             JOIN subscriptions.subscriptions s ON s.schedule_ref = p.reference \
             WHERE s.next_delivery > (now() AT TIME ZONE 'Europe/Warsaw')::date + 3))",
        )
        .fetch_one(&monolith.pool)
        .await
        .unwrap();
        if stand == "1 ended, 2 open not_offered 3" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{stand}; log:\n{}",
            monolith.server.log_text()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    monolith.down().await;
}
