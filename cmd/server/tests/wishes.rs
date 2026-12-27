//! The real monolith against an empty database of its own: it migrates and gets ready with the wishes
//! module in it, and a guest keeps their list and their alerts with the storefront key through the front door.
#![cfg(feature = "wishes")]

mod support;

use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread")]
async fn the_monolith_boots_and_a_guest_keeps_their_list_with_the_storefront_key() {
    let Some(monolith) = support::Monolith::boot("wishes").await else {
        return;
    };
    let guest = monolith.guest().await;
    let (server, http, origin, pool) = (&monolith.server, &monolith.http, &monolith.origin, &monolith.pool);
    let token = guest["token"].as_str().unwrap();
    let products: Vec<String> = sqlx::query_scalar(
        "WITH p AS ( \
           INSERT INTO store.products (source, external_ref, kind, title, description) \
           SELECT 'own', ref, 'physical', ref, '' FROM unnest(ARRAY['lamp', 'oak']) AS ref RETURNING id) \
         INSERT INTO store.offers (product_id, price, price_source, currency, active) \
         SELECT id, 100, 'fiat', 'PLN', true FROM p RETURNING product_id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let (lamp, oak) = (products[0].as_str(), products[1].as_str());
    sqlx::query("INSERT INTO wishes.items (user_id, product_id) VALUES ('someone-else', $1)")
        .bind(oak)
        .execute(pool)
        .await
        .unwrap();
    let change = async |method: reqwest::Method, path: &str, body: Option<Value>| {
        let request = http
            .request(method, format!("{origin}/wishes/mine/{path}"))
            .header("X-Api-Key", "dev-key-storefront")
            .bearer_auth(token);
        let request = match body {
            Some(body) => request.json(&body),
            None => request,
        };
        let resp = request.send().await.unwrap();
        let status = resp.status().as_u16();
        (status, resp.json::<Value>().await.unwrap_or_default())
    };
    let unknown = "00000000-0000-4000-8000-000000000000";
    let (status, wish) = change(reqwest::Method::PUT, lamp, None).await;
    assert_eq!(
        (status, &wish["product_id"]),
        (200, &json!(lamp)),
        "{wish}; log:\n{}",
        server.log_text()
    );
    assert_eq!(change(reqwest::Method::PUT, unknown, None).await.0, 404);
    let body = json!({"product_ids": [oak, unknown]});
    let (status, answer) = change(reqwest::Method::POST, "import", Some(body)).await;
    assert_eq!(
        (status, answer),
        (200, json!({"did_not_fit": [], "unknown": [unknown]}))
    );
    assert_eq!(change(reqwest::Method::DELETE, oak, None).await.0, 204);
    let mine = |bearer: Option<&str>| {
        let request = http
            .get(format!("{origin}/wishes/mine"))
            .header("X-Api-Key", "dev-key-storefront");
        match bearer {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
        .send()
    };
    let resp = mine(Some(token)).await.unwrap();
    assert_eq!(resp.status().as_u16(), 200, "log:\n{}", server.log_text());
    let list: Value = resp.json().await.unwrap();
    assert_eq!(list["items"].as_array().map(Vec::len), Some(1), "{list}");
    assert_eq!(list["items"][0]["product_id"], lamp);
    assert_eq!(mine(None).await.unwrap().status().as_u16(), 401);

    // Nobody has stock of the lamp, so its alert can be asked for.
    let alerts = async |method: reqwest::Method, path: &str, bearer: Option<&str>, body: Option<Value>| {
        let mut request = http
            .request(method, format!("{origin}/wishes/alerts{path}"))
            .header("X-Api-Key", "dev-key-storefront");
        if let Some(bearer) = bearer {
            request = request.bearer_auth(bearer);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let resp = request.send().await.unwrap();
        let status = resp.status().as_u16();
        (status, resp.json::<Value>().await.unwrap_or_default())
    };
    let (get, post) = (reqwest::Method::GET, reqwest::Method::POST);
    let (status, stock) = alerts(
        post.clone(),
        "",
        Some(token),
        Some(json!({"product_id": lamp, "kind": "stock"})),
    )
    .await;
    assert_eq!((status, &stock["kind"]), (200, &json!("stock")), "{stock}");
    let cheaper = json!({"product_id": lamp, "kind": "price", "target": 90, "price": 1});
    let (status, price) = alerts(post.clone(), "", Some(token), Some(cheaper)).await;
    assert_eq!(
        (status, &price["price"]),
        (200, &json!(100)),
        "the store's price: {price}"
    );
    assert_eq!(alerts(get.clone(), "", None, None).await.0, 401);

    let user = guest["user_id"].as_str().expect("the guest's id");
    let stop_token = "k".repeat(43);
    sqlx::query("SELECT wishes.add_stop_token($1, sha256(convert_to($2, 'UTF8')))")
        .bind(user)
        .bind(&stop_token)
        .execute(pool)
        .await
        .unwrap();
    let opened = alerts(get.clone(), "/stop", None, None).await.0;
    assert!((400..500).contains(&opened), "{opened}");
    let wrong = json!({"token": "w".repeat(43)});
    assert_eq!(alerts(post.clone(), "/stop", None, Some(wrong)).await.0, 404);
    let (_, open) = alerts(get.clone(), "", Some(token), None).await;
    assert_eq!(open, json!({"items": [price, stock], "can_ask": true}));
    let link = json!({"token": stop_token});
    assert_eq!(alerts(post, "/stop", None, Some(link)).await.0, 204);
    let (_, open) = alerts(get, "", Some(token), None).await;
    assert_eq!(open["items"], json!([]));
    assert!(!server.log_text().contains(&stop_token));

    monolith.down().await;
}
