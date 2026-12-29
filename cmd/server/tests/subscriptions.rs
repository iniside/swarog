//! The real monolith against an empty database of its own. Without the shop's address it answers through its front door that
//! nothing can be subscribed to, and its job asks the real `payments` about a start and tells it what a person changes later,
//! and a period `payments` tells is opened. With the address a person subscribes with cards of the pretended provider, and the
//! real `store`, `shipping` and `payments` bring the first delivery to a paid order, or a declined card to its next try.
#![cfg(feature = "subscriptions")]

mod support;

use std::time::{Duration, Instant};

use serde_json::{json, Value};

const CARD: &str = "00000000-0000-4000-8000-00000000000d";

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
        "method_id": CARD, "shown_total": 3300, "currency": "PLN", "consent_version": "any", "language": "pl",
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
         method_ref, state) VALUES ($2, $1, 'c', 's', 'fake', 'a', 'test', 'c', 'm', 'active')",
    )
    .bind(guest["user_id"].as_str().unwrap())
    .bind(CARD)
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

/// 32 bytes of 7.
const PAYMENTS_KEK: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";

/// Somebody with a login, at the front door.
struct Person<'a> {
    monolith: &'a support::Monolith,
    token: String,
}

impl Person<'_> {
    async fn ask(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Value {
        let mut request = self
            .monolith
            .http
            .request(method, format!("{}{path}", self.monolith.origin))
            .header("X-Api-Key", "dev-key-server")
            .bearer_auth(&self.token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let resp = request.send().await.unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        assert!(
            status.is_success(),
            "{path}: {status} {text}; log:\n{}",
            self.monolith.server.log_text()
        );
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    }

    async fn get(&self, path: &str) -> Value {
        self.ask(reqwest::Method::GET, path, None).await
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        self.ask(reqwest::Method::POST, path, Some(body)).await
    }

    /// Saves a card on the page of the pretended provider; the answer is the id of the method.
    async fn save_card(&self, card: &str) -> String {
        let consent = self.get("/payments/consents/pl").await;
        let asked = json!({"consent_version": consent["version"], "language": "pl", "return_url": "https://shop.example/kovan/"});
        let saving = self.post("/payments/savings", asked).await;
        let page = saving["url"].as_str().unwrap();
        let page = if page.starts_with('/') {
            format!("{}{page}", self.monolith.origin)
        } else {
            page.to_owned()
        };
        let away = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let chosen = away.post(page).form(&[("choice", card)]).send().await.unwrap();
        assert!(chosen.status().is_redirection(), "{card}: {}", chosen.status());
        let path = format!("/payments/savings/{}", saving["saving_id"].as_str().unwrap());
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let saved = self.get(&path).await;
            if let Some(id) = saved["method"]["id"].as_str() {
                return id.to_owned();
            }
            assert!(Instant::now() < deadline, "{card} is not saved: {saved}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Waits until the expression reads so.
    async fn wait(&self, expression: &str, expected: &str) {
        let sql = format!("SELECT concat({expression})");
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let stands: String = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()))
                .fetch_one(&self.monolith.pool)
                .await
                .unwrap();
            if stands == expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{stands} instead of {expected}; log:\n{}",
                self.monolith.server.log_text()
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

/// Arms the pretended provider and puts one product on sale and on offer; the answer is its id.
async fn open_the_shop(pool: &sqlx::PgPool) -> String {
    let kek = sealing::Kek::parse("PAYMENTS_SECRETS_KEK", PAYMENTS_KEK).unwrap();
    let set =
        json!({"account": {"id": "pretended", "mode": "test"}, "secrets": {"webhook_secret": "a-secret-of-this-test"}});
    let (nonce, sealed) = sealing::seal(&kek, b"payments.secrets/fake", set.to_string().as_bytes()).unwrap();
    sqlx::query("INSERT INTO payments.secrets (provider, nonce, sealed, updated_by) VALUES ('fake', $1, $2, 'test')")
        .bind(nonce)
        .bind(sealed)
        .execute(pool)
        .await
        .unwrap();
    for sql in [
        "INSERT INTO payments.settings (name, value, updated_by) \
         VALUES ('current_provider', '\"fake\"', 'test'), ('return_origins', '[\"https://shop.example\"]', 'test')",
        "INSERT INTO store.delivery_methods (key, name_pl, name_en, price, currency, estimated_days, active, updated_by) \
         VALUES ('courier', 'Kurier', 'Courier', 1500, 'PLN', 1, true, 'test')",
        "WITH p AS (INSERT INTO store.products (source, external_ref, kind, title, description) \
                    VALUES ('own', 'oil', 'physical', 'Oil', '') RETURNING id), \
              s AS (INSERT INTO store.stock_levels (product_id, level, source_rev) SELECT id, 10, 1 FROM p) \
         INSERT INTO store.offers (product_id, price, price_source, currency, active) \
         SELECT id, 5000, 'fiat', 'PLN', true FROM p",
        "INSERT INTO subscriptions.offers (product_id, active, discount_percent, rhythms, updated_by) \
         SELECT id, true, 10, '{1}', 'test' FROM store.products",
    ] {
        sqlx::query(sql).execute(pool).await.unwrap();
    }
    sqlx::query_scalar("SELECT id FROM store.products")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_is_ordered_and_charged_by_the_real_store_and_payments() {
    let env = [
        ("ACCOUNTS_OPEN_REGISTRATION", "1"),
        ("PAYMENTS_SECRETS_KEK", PAYMENTS_KEK),
        ("SUBSCRIPTIONS_SHOP_BASE_URL", "https://shop.example/kovan/"),
    ];
    let Some(monolith) = support::Monolith::boot_with("subscriptions_paid", &env).await else {
        return;
    };
    let product = open_the_shop(&monolith.pool).await;
    let login = json!({"email": "ann@example.test", "password": "A long password 1", "displayName": "Ann Smith", "clientId": "dev-game"});
    let mut ann = Person {
        monolith: &monolith,
        token: String::new(),
    };
    let registered = ann.post("/accounts/register", login).await;
    ann.token = registered["token"].as_str().unwrap().to_owned();
    sqlx::query(
        "INSERT INTO accounts.customer_profiles (user_id, contact_email, email_verified_at) \
         VALUES ($1::uuid, 'ann@example.test', now()) \
         ON CONFLICT (user_id) DO UPDATE SET contact_email = EXCLUDED.contact_email, email_verified_at = now()",
    )
    .bind(registered["user_id"].as_str().unwrap())
    .execute(&monolith.pool)
    .await
    .unwrap();
    let address = json!({"recipient": "Ann Smith", "line1": "Długa 1", "line2": "", "postal_code": "00-001", "city": "Warszawa",
        "country": "PL", "phone": "+48500100200"});
    let entry = json!({"entry": {"label": "", "address": address, "is_default": true}});
    let address = ann.post("/shipping/addresses", entry).await["id"].clone();
    let good = ann.save_card("good").await;
    let declined = ann.save_card("declined").await;

    let offers = ann
        .post("/subscriptions/offers/list", json!({"product_ids": [product, "nul\0"]}))
        .await;
    let offer = json!([{"product_id": product, "discount_percent": 10, "rhythms": [1]}]);
    assert_eq!(offers, offer);
    let consent = ann.get("/subscriptions/consents/pl").await;
    let price = json!({"product_id": product, "quantity": 1, "delivery_method": "courier"});
    let price = ann.post("/subscriptions/price", price).await;
    assert_eq!(price["total"], 6000, "{price}");
    let start = async |card: &str| {
        let wish = json!({
            "product_id": product, "quantity": 1, "rhythm_months": 1, "delivery_method": "courier", "address_id": address,
            "method_id": card, "shown_total": 6000, "currency": "PLN", "consent_version": consent["version"], "language": "pl",
        });
        let started = json!({"idempotency_key": card, "subscription": wish});
        ann.post("/subscriptions", started).await["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // The period, the order of each of its attempts at the store with its shipment, and the mails.
    let stands = |id: &str| {
        format!(
            "(SELECT concat_ws(' ', p.state, p.attempt, p.obstacle) FROM subscriptions.periods p WHERE p.subscription_id = '{id}'), \
             (SELECT string_agg(concat(', ', s.state, ' ', s.total, ' ', o.outcome), '' ORDER BY o.attempt) \
                FROM subscriptions.orders o JOIN store.orders s ON s.id = o.order_id WHERE o.subscription_id = '{id}'), '; ', \
             (SELECT string_agg(kind, ', ' ORDER BY created_at, kind) FROM subscriptions.mails \
               WHERE subscription_id = '{id}' AND sent_at IS NOT NULL)"
        )
    };

    let paid = start(&good).await;
    ann.wait(&stands(&paid), "paid 1, paid 6000 paid; started").await;
    let unpaid = start(&declined).await;
    ann.wait(
        &stands(&unpaid),
        "open 2 charge_declined, cancelled 6000 declined_no_funds; started, charge_failed",
    )
    .await;
    let next = format!("(SELECT round(extract(epoch FROM next_at - now()) / 86400) FROM subscriptions.periods WHERE subscription_id = '{unpaid}')");
    ann.wait(&next, "3").await;

    // Another card is charged at once.
    let mine = ann.get("/subscriptions/mine").await;
    let seen = mine
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["subscription"]["id"] == unpaid.as_str());
    let change = json!({"seen_version": seen.unwrap()["version"], "change": {"method_id": good}});
    ann.post(&format!("/subscriptions/mine/{unpaid}/change"), change).await;
    ann.wait(
        &stands(&unpaid),
        "paid 2, cancelled 6000 declined_no_funds, paid 6000 paid; started, charge_failed",
    )
    .await;

    // The card both have is removed, and nothing else is told.
    ann.ask(reqwest::Method::DELETE, &format!("/payments/methods/{good}"), None)
        .await;
    let told = "(SELECT string_agg(concat_ws(' ', s.obstacle, (SELECT count(*) FROM subscriptions.mails m \
                WHERE m.subscription_id = s.id AND m.kind = 'card_unusable' AND m.sent_at IS NOT NULL)), ', ') \
                FROM subscriptions.subscriptions s)";
    ann.wait(told, "method_unusable 1, method_unusable 1").await;
    monolith.down().await;
}
