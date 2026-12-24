//! Route-shape tests for the `shop` module: what it serves of the built app, and what it refuses.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use lifecycle::{Context, Module};
use tower::ServiceExt;

use crate::Shop;

/// The router the module mounts for this config, or `init`'s startup error.
fn mounted(shop: Shop) -> anyhow::Result<Router> {
    let ctx = Context::new();
    shop.init(&ctx)?;
    Ok(ctx.take_router())
}

async fn fetch(router: &Router, uri: &str) -> (StatusCode, String, String) {
    let resp = router
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let value = |name| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    let meta = if status.is_redirection() {
        value(header::LOCATION)
    } else {
        value(header::CONTENT_TYPE)
    };
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, meta, String::from_utf8_lossy(&body).into_owned())
}

/// A built app in `<tmp>/app`, with a file beside it that must never be served.
fn built_app() -> (tempfile::TempDir, Router) {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join("app");
    std::fs::create_dir_all(app.join("assets")).unwrap();
    for (name, body) in [
        ("index.html", "<title>kovan</title>"),
        ("assets/app.js", "js"),
        ("assets/app.css", "css"),
        ("assets/font.woff2", "font"),
        ("assets/model.gltf", "{}"),
    ] {
        std::fs::write(app.join(name), body).unwrap();
    }
    std::fs::write(tmp.path().join("secret.txt"), "outside-secret").unwrap();
    let router = mounted(Shop::new(Some(app), Some("browser-key".into()))).unwrap();
    (tmp, router)
}

#[tokio::test]
async fn app_files_are_served_with_their_content_types() {
    let (_tmp, router) = built_app();
    for (uri, content_type, body) in [
        ("/kovan/", "text/html", "<title>kovan</title>"),
        ("/kovan/index.html", "text/html", "<title>kovan</title>"),
        ("/kovan/assets/app.js", "text/javascript", "js"),
        ("/kovan/assets/app.css", "text/css", "css"),
        ("/kovan/assets/font.woff2", "font/woff2", "font"),
        ("/kovan/assets/model.gltf", "model/gltf+json", "{}"),
    ] {
        let got = fetch(&router, uri).await;
        assert_eq!(
            got,
            (StatusCode::OK, content_type.to_string(), body.to_string()),
            "{uri}"
        );
    }
    let (status, _, body) = fetch(&router, "/kovan/config.json").await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, r#"{"api_key":"browser-key"}"#)
    );
}

#[tokio::test]
async fn app_paths_redirect_under_the_prefix() {
    let (_tmp, router) = built_app();
    for (uri, location) in [("/kovan", "/kovan/"), ("/kovan/assets", "/kovan/assets/")] {
        let (status, got, _) = fetch(&router, uri).await;
        assert!(status.is_redirection(), "{uri}: {status}");
        assert_eq!(got, location, "{uri}");
    }
}

#[tokio::test]
async fn paths_outside_the_prefix_are_not_found() {
    let (_tmp, router) = built_app();
    for uri in ["/", "/index.html", "/shop", "/nonexistent"] {
        assert_eq!(fetch(&router, uri).await.0, StatusCode::NOT_FOUND, "{uri}");
    }
}

#[tokio::test]
async fn unknown_and_climbing_paths_serve_nothing() {
    let (_tmp, router) = built_app();
    for uri in [
        "/kovan/missing.js",
        "/kovan/../secret.txt",
        "/kovan/%2e%2e/secret.txt",
        "/kovan/..%2fsecret.txt",
        "/kovan/..%5csecret.txt",
        "/kovan/assets/%2e%2e/%2e%2e/secret.txt",
    ] {
        let (status, _, body) = fetch(&router, uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        assert!(!body.contains("outside-secret"), "{uri} served a file outside the app");
    }
}

#[tokio::test]
async fn without_an_app_dir_there_is_no_kovan_route() {
    let router = mounted(Shop::new(None, Some("browser-key".into()))).unwrap();
    for uri in ["/kovan", "/kovan/", "/kovan/config.json"] {
        assert_eq!(fetch(&router, uri).await.0, StatusCode::NOT_FOUND, "{uri}");
    }
}

#[test]
fn a_missing_directory_or_key_fails_startup() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    for (app_dir, key, names) in [
        (dir.join("absent"), Some("k"), "SHOP_APP_DIR"),
        (std::path::PathBuf::new(), Some("k"), "SHOP_APP_DIR"),
        (dir.clone(), None, "SHOP_APP_API_KEY"),
        (dir, Some(""), "SHOP_APP_API_KEY"),
    ] {
        let err = mounted(Shop::new(Some(app_dir), key.map(String::from)))
            .unwrap_err()
            .to_string();
        assert!(err.contains(names), "{err}");
    }
}

#[tokio::test]
async fn every_answer_of_the_shop_refuses_framing_sniffing_and_referrers() {
    let (_tmp, router) = built_app();
    for uri in [
        "/kovan",
        "/kovan/",
        "/kovan/config.json",
        "/kovan/assets/app.js",
        "/kovan/missing.js",
    ] {
        let resp = router
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        for (name, value) in [
            ("x-frame-options", "DENY"),
            ("content-security-policy", "frame-ancestors 'none'"),
            ("x-content-type-options", "nosniff"),
            ("referrer-policy", "no-referrer"),
        ] {
            assert_eq!(
                resp.headers().get(name).and_then(|v| v.to_str().ok()),
                Some(value),
                "{uri} {name}"
            );
        }
    }
}

#[tokio::test]
async fn only_the_hashed_files_are_kept_without_asking() {
    let (_tmp, router) = built_app();
    let kept = "public, max-age=31536000, immutable";
    for (uri, cache) in [
        ("/kovan/", "no-cache"),
        ("/kovan/index.html", "no-cache"),
        ("/kovan/config.json", "no-cache"),
        ("/kovan/assets/app.js", kept),
        ("/kovan/assets/missing.js", "no-cache"),
    ] {
        let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
        let resp = router.clone().oneshot(request).await.unwrap();
        assert_eq!(resp.headers()[header::CACHE_CONTROL], cache, "{uri}");
    }
}
