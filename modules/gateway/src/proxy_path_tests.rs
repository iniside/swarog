//! Which paths reach an origin through the passthrough, and that they arrive as they were sent.

use std::sync::Mutex;

use axum::Router;

use super::*;

const HASH: &str = "abababababababababababababababababababababababababababababababab";

/// A table with the store's three prefixes on one origin that records the paths it is asked for.
async fn store_table() -> (ProxyTable, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = Router::new().fallback(move |uri: Uri| {
        log.lock().unwrap().push(uri.to_string());
        async { "origin" }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let routes = ["/store/webhooks", "/store/pay", "/store/media"]
        .map(|prefix| (prefix.to_owned(), origin.clone()))
        .to_vec();
    (ProxyTable::from_routes(routes), seen)
}

async fn status_of(table: &ProxyTable, path: &str) -> StatusCode {
    let (parts, body) = Request::builder().uri(path).body(Body::empty()).unwrap().into_parts();
    table.forward(parts, body, None).await.status()
}

#[tokio::test]
async fn paths_beside_a_prefix_or_leading_out_of_it_never_reach_the_origin() {
    let (table, seen) = store_table().await;
    for path in [
        "/store".to_owned(),
        "/store/".to_owned(),
        format!("/store/mediax/{HASH}"),
        format!("/store/media%2f{HASH}"),
        format!("/store/medi%61/{HASH}"),
        format!("/store//media/{HASH}"),
        format!("/Store/media/{HASH}"),
        format!("/x/store/media/{HASH}"),
        "/store/media/../../metrics".to_owned(),
        "/store/media/..".to_owned(),
        format!("/store/media/./{HASH}"),
        "/store/media/%2e%2e/%2E%2E/metrics".to_owned(),
        "/store/media/.%2e/pay/fake/x".to_owned(),
        "/store/media/%2e./pay/fake/x".to_owned(),
        r"/store/media/..\..\metrics".to_owned(),
        r"/store/media/x\%2e%2e\y".to_owned(),
    ] {
        assert_eq!(status_of(&table, &path).await, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(table.pattern_for(&path), None, "{path}");
    }
    assert_eq!(*seen.lock().unwrap(), Vec::<String>::new());
}

#[tokio::test]
async fn paths_under_a_prefix_reach_the_origin_as_they_were_sent() {
    let (table, seen) = store_table().await;
    let paths = [
        format!("/store/media/{HASH}"),
        format!("/store/media/{HASH}?v=1"),
        format!("/store/media/{HASH}/more"),
        "/store/media/%2e%2e%2fpay".to_owned(),
        "/store/media/%61b..c/...".to_owned(),
        "/store/media//x".to_owned(),
    ];
    for path in &paths {
        assert_eq!(status_of(&table, path).await, StatusCode::OK, "{path}");
    }
    assert_eq!(*seen.lock().unwrap(), paths);
}
