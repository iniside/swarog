//! The store's media route through the real gateway-svc binary: the binary's own prefixes, limiter
//! and timeouts, in front of the store module's own routes.

use std::io::{Read as _, Write as _};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::middleware::{from_fn, Next};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use lifecycle::{Context, Module as _};
use reqwest::header::{HeaderMap, CONNECTION, DATE};
use reqwest::{Client, Method, StatusCode};
use storeapi::{CatalogFeed, MAX_MODEL_BYTES};

mod support;

use support::{free_tcp_port, free_udp_port, fresh_dir, spawn_gateway};

const BOOT_HANG_GUARD: Duration = Duration::from_secs(60);

/// A GLB of the largest size the store takes, whose bytes do not repeat in step with any buffer.
fn largest_model() -> Vec<u8> {
    const JSON: &[u8] = br#"{"asset":{"version":"2.0"}} "#;
    let word = |n: usize| (n as u32).to_le_bytes();
    let bin = MAX_MODEL_BYTES - 12 - 8 - JSON.len() - 8;
    let mut glb = b"glTF".to_vec();
    for part in [&word(2)[..], &word(MAX_MODEL_BYTES), &word(JSON.len()), b"JSON", JSON] {
        glb.extend(part);
    }
    glb.extend(word(bin));
    glb.extend(b"BIN\0");
    glb.extend((0..bin).map(|i| (i % 251) as u8));
    glb
}

/// The store module's routes on a port of their own, recording the paths that reach them.
async fn serve_store(ctx: &Context) -> (String, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = ctx.take_router().layer(from_fn(move |req: Request, next: Next| {
        log.lock().unwrap().push(req.uri().to_string());
        next.run(req)
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, seen)
}

/// One request whose path no client library has normalized; the answer's status line.
fn raw_status(addr: &str, path: &str) -> String {
    let mut conn = std::net::TcpStream::connect(addr).unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(conn, "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").unwrap();
    let mut answer = Vec::new();
    conn.read_to_end(&mut answer).unwrap();
    String::from_utf8_lossy(&answer).lines().next().unwrap_or("").to_owned()
}

async fn ask(
    client: &Client,
    method: &Method,
    url: String,
    if_none_match: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = client.request(method.clone(), url);
    if let Some(tag) = if_none_match {
        req = req.header("if-none-match", tag);
    }
    let resp = req.send().await.unwrap();
    let mut headers = resp.headers().clone();
    headers.remove(DATE);
    headers.remove(CONNECTION);
    (resp.status(), headers, resp.bytes().await.unwrap().to_vec())
}

#[tokio::test(flavor = "multi_thread")]
async fn gateway_svc_passes_the_largest_media_file_and_its_headers_unchanged() {
    let Some(pool) = testdb::test_pool().await else { return };
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool, transport.handle());
    let module = store::StoreModule::new();
    module.register(&ctx).unwrap();
    module.migrate(&ctx).await.unwrap();
    // The media route asks no other module, so nobody listens here.
    let caller = remote::test_only_reconnecting_edge_caller("127.0.0.1:1");
    let factories = companiesrpc::remote_factories().into_iter();
    let factories = factories.chain(paymentsrpc::remote_factories());
    for factory in factories.chain(giftcardsrpc::remote_factories()) {
        factory(&ctx, caller.clone());
    }
    module.init(&ctx).unwrap();
    let feed = ctx
        .registry()
        .require::<dyn CatalogFeed>(storeapi::catalog_feed_rpc::REGISTRY_KEY);
    let model = largest_model();
    let sha256 = feed.upload_media(STANDARD.encode(&model)).await.unwrap().sha256;
    let (origin, seen) = serve_store(&ctx).await;

    let front = format!("127.0.0.1:{}", free_tcp_port());
    let dir = fresh_dir("store-media");
    let env = [("PORT", front.as_str()), ("STORE_HTTP_ADDR", origin.as_str())];
    let mut gateway = spawn_gateway(&dir, "off", &env, free_udp_port());
    let client = Client::new();
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    while client.get(format!("http://{front}/healthz")).send().await.is_err() {
        assert!(
            gateway.exited().is_none() && Instant::now() < deadline,
            "gateway-svc serves no HTTP; log:\n{}",
            gateway.log_text()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let etag = format!("\"{sha256}\"");
    let unknown = "0".repeat(64);
    for (method, hash, tag, status, len) in [
        (Method::GET, &sha256, None, StatusCode::OK, model.len()),
        (Method::HEAD, &sha256, None, StatusCode::OK, 0),
        (Method::GET, &sha256, Some(etag.as_str()), StatusCode::NOT_MODIFIED, 0),
        (Method::GET, &unknown, None, StatusCode::NOT_FOUND, "not found".len()),
    ] {
        let path = format!("/store/media/{hash}");
        let direct = ask(&client, &method, format!("http://{origin}{path}"), tag).await;
        let through = ask(&client, &method, format!("http://{front}{path}"), tag).await;
        assert_eq!((through.0, through.2.len()), (status, len), "{method} {hash}");
        assert_eq!(through.1, direct.1, "{method} {hash}: headers");
        assert!(through.2 == direct.2, "{method} {hash}: body");
        assert_eq!(through.1["x-content-type-options"], "nosniff");
        if status == StatusCode::OK {
            assert_eq!(through.1["content-type"], "model/gltf-binary");
            assert_eq!(through.1["content-length"], model.len().to_string());
        }
        if method == Method::GET && status == StatusCode::OK {
            assert!(through.2 == model, "the uploaded bytes");
        }
    }

    seen.lock().unwrap().clear();
    let addr = front.clone();
    let statuses = tokio::task::spawn_blocking(move || {
        [
            format!("/store/mediax/{sha256}"),
            format!("/store/media%2f{sha256}"),
            format!("/store/media/../media/{sha256}"),
            "/store/media/%2e%2e/pay/fake/x".to_owned(),
        ]
        .map(|path| raw_status(&addr, &path))
    })
    .await
    .unwrap();
    for status in statuses {
        assert!(status.starts_with("HTTP/1.1 404"), "{status}");
    }
    assert_eq!(*seen.lock().unwrap(), Vec::<String>::new(), "none reached the store");
}
