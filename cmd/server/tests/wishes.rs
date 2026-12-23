//! The real monolith against an empty database of its own: it migrates and gets ready with the wishes
//! module in it, and a guest keeps their list and their alerts with the storefront key through the front door.
#![cfg(feature = "wishes")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const BOOT_HANG_GUARD: Duration = Duration::from_secs(120);

struct ServerProcess {
    child: Child,
    log: PathBuf,
}

impl ServerProcess {
    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_else(|e| format!("<unreadable log: {e}>"))
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_tcp_port() -> u16 {
    let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("probe tcp port");
    probe.local_addr().expect("tcp local addr").port()
}

fn free_udp_port() -> u16 {
    let probe = std::net::UdpSocket::bind("127.0.0.1:0").expect("probe udp port");
    probe.local_addr().expect("udp local addr").port()
}

fn spawn_server(dir: &Path, port: u16, dsn: &str) -> ServerProcess {
    let log = dir.join("server.log");
    let out = std::fs::File::create(&log).expect("create server log");
    let err = out.try_clone().expect("clone server log handle");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_server"));
    for (key, _) in std::env::vars_os() {
        let key = key.to_string_lossy().into_owned();
        let ambient = [
            "TLS_",
            "CLIENT_",
            "RATE_LIMIT_",
            "EDGE_CA_",
            "ACME_",
            "MAIL_",
            "LORE_",
            "LOREHUB_",
            "STORE_",
            "SHIPPING_",
            "ERP_",
            "SHOP_",
            "WISHES_",
        ];
        if ambient.iter().any(|prefix| key.starts_with(prefix)) {
            cmd.env_remove(&key);
        }
    }
    let child = cmd
        .env("TLS_MODE", "off")
        .env("PORT", format!("127.0.0.1:{port}"))
        .env("CLIENT_EDGE_ADDR", format!("127.0.0.1:{}", free_udp_port()))
        .env("DATABASE_URL", dsn)
        .env("DATABASE_POOL_MAX_CONNECTIONS", "8")
        .env("ACCOUNTS_SIGNING_KEK", testdb::DEV_ACCOUNTS_SIGNING_KEK)
        .env("WEBHOOKS_SECRETS_KEK", testdb::DEV_WEBHOOKS_SECRETS_KEK)
        .env("ACCOUNTS_DEV_SEED", "1")
        .env("APIKEYS_DEV_SEED", "1")
        // lorehub's migrate requires it; the value is processctl::PROOF_LORE_LOGIN_AUDIENCE.
        .env("LORE_LOGIN_AUDIENCE", "lore-cli")
        .env("MAIL_PROVIDER", "log")
        .env("MAIL_FROM", "dev@localhost")
        .env("ERP_PROVIDER", "fake")
        .env("WISHES_SHOP_BASE_URL", "https://shop.example/kovan/")
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("spawn server binary");
    ServerProcess { child, log }
}

/// Waits for `/readyz` 200: the gateway then holds a token-state snapshot, so a bearer is checked.
async fn wait_ready(server: &mut ServerProcess, http: &reqwest::Client, origin: &str) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    loop {
        if let Some(exit) = server.child.try_wait().expect("poll server child") {
            panic!(
                "server exited before it was ready ({exit}); log:\n{}",
                server.log_text()
            );
        }
        let last = match http.get(format!("{origin}/readyz")).send().await {
            Ok(resp) if resp.status().is_success() => return,
            Ok(resp) => format!("{} {}", resp.status(), resp.text().await.unwrap_or_default()),
            Err(e) => e.to_string(),
        };
        assert!(
            Instant::now() < deadline,
            "not ready within {BOOT_HANG_GUARD:?} (last: {last}); log:\n{}",
            server.log_text()
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_monolith_boots_and_a_guest_keeps_their_list_with_the_storefront_key() {
    let Some(shared) = testdb::test_pool().await else {
        return;
    };
    let database: String = sqlx::query_scalar("SELECT 'server_wishes_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&shared)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(&shared)
        .await
        .unwrap();
    let shared_dsn = testdb::dsn();
    let (server_part, _) = shared_dsn.rsplit_once('/').expect("a DSN names a database");
    let dsn = format!("{server_part}/{database}?sslmode=disable");

    let dir = std::env::temp_dir().join(format!("server-wishes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mk temp dir");
    let port = free_tcp_port();
    let origin = format!("http://127.0.0.1:{port}");
    let mut server = spawn_server(&dir, port, &dsn);
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .expect("http client");
    wait_ready(&mut server, &http, &origin).await;

    let resp = http
        .post(format!("{origin}/accounts/guest"))
        .header("X-Api-Key", "dev-key-server")
        .json(&json!({"clientId": "dev-game"}))
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let guest: Value = resp.json().await.expect("guest session");
    assert_eq!(status, 201, "{guest}; log:\n{}", server.log_text());
    let token = guest["token"].as_str().unwrap();

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&dsn)
        .await
        .unwrap();
    let products: Vec<String> = sqlx::query_scalar(
        "WITH p AS ( \
           INSERT INTO store.products (source, external_ref, kind, title, description) \
           SELECT 'own', ref, 'physical', ref, '' FROM unnest(ARRAY['lamp', 'oak']) AS ref RETURNING id) \
         INSERT INTO store.offers (product_id, price, price_source, currency, active) \
         SELECT id, 100, 'fiat', 'PLN', true FROM p RETURNING product_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let (lamp, oak) = (products[0].as_str(), products[1].as_str());
    sqlx::query("INSERT INTO wishes.items (user_id, product_id) VALUES ('someone-else', $1)")
        .bind(oak)
        .execute(&pool)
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
        .execute(&pool)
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

    drop(server);
    pool.close().await;
    drop_database(&shared, &database).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The sessions of the killed process end a moment after it.
async fn drop_database(shared: &sqlx::PgPool, database: &str) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    while let Err(e) = sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(shared)
        .await
    {
        assert!(Instant::now() < deadline, "{database} was not dropped: {e}");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
