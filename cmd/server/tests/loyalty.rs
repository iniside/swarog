//! The real monolith against an empty database of its own: it gets ready with the loyalty module in it and answers a guest
//! through its front door: first that points are switched off, then what the guest has, also after they got a login.
#![cfg(feature = "loyalty")]

mod support;

use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_is_told_of_their_points_and_keeps_them_with_a_login() {
    let Some(monolith) = support::Monolith::boot("loyalty").await else {
        return;
    };
    let guest = monolith.guest().await;
    let token = guest["token"].as_str().unwrap();
    let ask = async |request: reqwest::RequestBuilder| {
        let resp = request.header("X-Api-Key", "dev-key-server").send().await.unwrap();
        let status = resp.status().as_u16();
        (status, resp.json::<Value>().await.unwrap_or_default())
    };
    let at = |path: &str| format!("{}/loyalty/{path}", monolith.origin);
    let http = &monolith.http;

    let mine = ask(http.get(at("mine")).bearer_auth(token)).await;
    assert_eq!(
        mine,
        (200, json!({"standing": null})),
        "log:\n{}",
        monolith.server.log_text()
    );
    let order = "orders/00000000-0000-4000-8000-000000000001";
    let order = ask(http.get(at(order)).bearer_auth(token)).await;
    assert_eq!(order, (200, json!({"points": null})));
    let page = json!({"cursor": "", "limit": 0});
    let history = ask(http.post(at("mine/history")).bearer_auth(token).json(&page)).await;
    assert_eq!(history, (200, json!({"items": [], "next_cursor": ""})));
    let nobody = ask(http.get(at("mine"))).await;
    assert_eq!(nobody.0, 401);

    let user = guest["user_id"].as_str().unwrap();
    let level = json!({"name": {"pl": "Czeladnik", "en": "Apprentice"}, "from_points": 0, "points_per_100_zl": 100});
    let settings = json!({"enabled": true, "days_after_delivery": 30, "levels": [level]});
    for (sql, value) in [
        (
            "INSERT INTO loyalty.settings (name, value, updated_by) VALUES ('points', $1::jsonb, 'test')",
            settings.to_string(),
        ),
        (
            "INSERT INTO loyalty.movements (key, user_id, kind, points) VALUES ('a gift', $1, 'correction', 7)",
            user.to_owned(),
        ),
    ] {
        sqlx::query(sql).bind(value).execute(&monolith.pool).await.unwrap();
    }
    let has = json!({"standing": {
        "balance": 7, "waiting": [], "days_after_delivery": 30, "levels": [level], "level": 0, "year_points": 0,
    }});
    assert_eq!(ask(http.get(at("mine")).bearer_auth(token)).await, (200, has.clone()));

    // What linking a login writes, without a provider to prove it to.
    sqlx::query("INSERT INTO accounts.identities (provider, subject, user_id) VALUES ('epic', 'a subject', $1::uuid)")
        .bind(user)
        .execute(&monolith.pool)
        .await
        .unwrap();
    let me = format!("{}/accounts/me", monolith.origin);
    let (_, me) = ask(http.get(me).bearer_auth(token)).await;
    assert!(me.to_string().contains("epic") && me.to_string().contains(user), "{me}");
    assert_eq!(ask(http.get(at("mine")).bearer_auth(token)).await, (200, has));
    monolith.down().await;
}
