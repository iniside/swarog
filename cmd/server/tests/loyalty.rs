//! The real monolith against an empty database of its own: it gets ready with the loyalty module in it and answers a guest
//! through its front door that points are switched off.
#![cfg(feature = "loyalty")]

mod support;

use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread")]
async fn the_monolith_boots_with_points_switched_off() {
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
    monolith.down().await;
}
