//! The real monolith against an empty database of its own, with and without the key of the provider secrets: it gets
//! ready with the payments module in it and answers through its front door.
#![cfg(feature = "payments")]

mod support;

use serde_json::{json, Value};

const NO_KEY: &str = "PAYMENTS_SECRETS_KEK is not set";

#[tokio::test(flavor = "multi_thread")]
async fn the_monolith_boots_with_and_without_the_key_and_says_that_no_provider_is_armed() {
    let key = ("PAYMENTS_SECRETS_KEK", "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=");
    for with_key in [false, true] {
        let monolith = if with_key {
            support::Monolith::boot_with("payments_key", &[key]).await
        } else {
            support::Monolith::boot("payments").await
        };
        let Some(monolith) = monolith else { return };
        let guest = monolith.guest().await;
        let resp = monolith
            .http
            .get(format!("{}/payments/provider", monolith.origin))
            .header("X-Api-Key", "dev-key-server")
            .bearer_auth(guest["token"].as_str().unwrap())
            .send()
            .await
            .unwrap();
        let (status, log) = (resp.status().as_u16(), monolith.server.log_text());
        assert_eq!(status, 200, "log:\n{log}");
        assert_eq!(resp.json::<Value>().await.unwrap(), json!({"armed": false}));
        assert_eq!(log.contains(NO_KEY), !with_key, "log:\n{log}");
        let webhook = format!("{}/payments/webhooks/nobody", monolith.origin);
        let answer = monolith.http.post(webhook).body("{}").send().await.unwrap();
        assert_eq!(answer.status().as_u16(), 404);
        assert_eq!(answer.text().await.unwrap(), "no payment provider \"nobody\"");
        monolith.down().await;
    }
}
