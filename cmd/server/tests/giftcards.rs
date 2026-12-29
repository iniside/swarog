//! The real monolith against an empty database of its own: it gets ready with the giftcards module in it, answers a guest
//! through its front door that gift cards are switched off, and once they are on gives a card to an account with a login
//! and none to the guest.
#![cfg(feature = "giftcards")]

mod support;

use giftcards::making::{make_card, Making, NewCard, Origin};
use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread")]
async fn the_monolith_boots_with_gift_cards_off_and_adds_one_once_they_are_on() {
    let Some(monolith) = support::Monolith::boot_with("giftcards", &[("ACCOUNTS_OPEN_REGISTRATION", "1")]).await else {
        return;
    };
    let guest = monolith.guest().await;
    let token = guest["token"].as_str().unwrap();
    let ask = async |request: reqwest::RequestBuilder| {
        let resp = request.header("X-Api-Key", "dev-key-server").send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    };
    let at = |path: &str| format!("{}/giftcards/{path}", monolith.origin);
    let http = &monolith.http;

    let mine = ask(http.get(at("mine")).bearer_auth(token)).await;
    assert_eq!(
        mine,
        (200, json!({"cards": null})),
        "log:\n{}",
        monolith.server.log_text()
    );
    let page = json!({"cursor": "", "limit": 0});
    let history = "00000000-0000-4000-8000-000000000001/history";
    let history = ask(http.post(at(history)).bearer_auth(token).json(&page)).await;
    assert_eq!(history, (200, json!({"items": [], "next_cursor": ""})));
    let nobody = ask(http.get(at("mine"))).await;
    assert_eq!(nobody.0, 401);

    let code = card_with_a_code(&monolith.pool).await;
    let body = json!({"code": code.to_lowercase()});
    let refused = ask(http.post(at("mine")).bearer_auth(token).json(&body)).await;
    let why = refused.1.as_str().unwrap_or_default();
    assert_eq!((refused.0, why.starts_with("guest_account: ")), (403, true), "{why}");

    let person = json!({"email": "ann@example.test", "password": "A long password 1", "displayName": "Ann Smith", "clientId": "dev-game"});
    let register = http
        .post(format!("{}/accounts/register", monolith.origin))
        .json(&person);
    let registered = ask(register).await;
    assert_eq!(registered.0, 201, "{}", registered.1);
    let ann = registered.1["token"].as_str().unwrap();
    let added = ask(http.post(at("mine")).bearer_auth(ann).json(&body)).await;
    assert_eq!(
        (added.0, &added.1["added"], &added.1["card"]["balance"]),
        (200, &json!(true), &json!(5_000)),
        "log:\n{}",
        monolith.server.log_text()
    );
    let mine = ask(http.get(at("mine")).bearer_auth(ann)).await;
    assert_eq!(mine, (200, json!({"cards": [added.1["card"]]})));
    let log = monolith.server.log_text().to_uppercase();
    assert!(
        !log.contains(&code) && !log.contains(&code.replace('-', "")),
        "the code is logged"
    );
    monolith.down().await;
}

/// Switches gift cards on and makes a card for whoever has the code.
async fn card_with_a_code(pool: &sqlx::PgPool) -> String {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO giftcards.settings (name, value, updated_by) VALUES ('cards', '{\"enabled\": true}', 'test')",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let card = NewCard {
        key: "test/1",
        user_id: None,
        origin: Origin::Issued,
        currency: "PLN",
        value: 5_000,
        reason: None,
        made_by: None,
    };
    let Making::Made { code: Some(code), .. } = make_card(&mut tx, &card).await.unwrap() else {
        panic!("the card is new");
    };
    tx.commit().await.unwrap();
    code.text()
}
