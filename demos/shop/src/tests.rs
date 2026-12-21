//! Route-shape tests for the `shop` module: `GET /shop` serves the embedded page, and
//! anything else 404s. The page's gateway calls are pinned against the op routes.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

use crate::{test_router, INDEX_HTML};

#[tokio::test]
async fn shop_serves_the_storefront_page() {
    let resp = test_router()
        .oneshot(Request::builder().uri("/shop").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let content_type = resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(content_type.starts_with("text/html"));
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert_eq!(bytes, INDEX_HTML.as_bytes());
}

#[tokio::test]
async fn other_paths_are_not_found() {
    for uri in ["/", "/shop/cart", "/nonexistent"] {
        let resp = test_router()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{uri}");
    }
}

/// The page still mentions the buyer-op routes and wire keys it is written against. The
/// strings are copied by hand (a demo imports no api crate), so this catches an edit of the
/// page that drops one, not a rename in the contract crates.
#[test]
fn page_uses_the_buyer_op_routes() {
    for needle in [
        "/store/products/list",
        "/store/products/",
        "/store/checkout",
        "/shipping/orders/",
        "/address",
        "/pay",
        "/store/orders/list",
        "/shipping/shipments/list",
        "idempotency_key",
        "product_id",
        "postal_code",
        "stock.available",
        "redirect_url",
        "return_url",
        "/shop#/orders",
    ] {
        assert!(INDEX_HTML.contains(needle), "the page no longer mentions {needle}");
    }
}

/// The buyer sees only `StockView.available`: no level, held or reserved count.
#[test]
fn page_shows_only_available_stock() {
    for banned in ["held", "reserved_count", "stock.level", "stock.held"] {
        assert!(!INDEX_HTML.contains(banned), "the page must not show {banned}");
    }
}
