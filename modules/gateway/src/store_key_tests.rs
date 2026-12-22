//! The key check over a real public store operation: its generated route, its wire name, no bearer.

use std::sync::Arc;

use axum::http::Request as HttpRequest;
use opsapi::LocalOp;
use tower::ServiceExt;

use super::tests::{body_string, front_door_with_keys, FakeKeyVerifier};
use super::*;

const METHOD: &str = "store.listDeliveryMethods";

#[tokio::test]
async fn a_role_without_the_delivery_methods_is_refused_and_one_with_them_needs_no_user() {
    let slots = Arc::new(Slots::new());
    let route = storeapi::storefront_rpc::route_bindings()
        .into_iter()
        .find(|r| r.operation.method == METHOD)
        .expect("a routed operation");
    slots.contribute(opsapi::SLOT, route.operation);
    slots.contribute(opsapi::BINDING_SLOT, route.binding);
    let local = LocalOp {
        method: METHOD.into(),
        invoke: Arc::new(|_, _| Box::pin(async { Ok(br#"{"status":"Ok","value":[]}"#.to_vec()) })),
    };
    slots.contribute(opsapi::LOCAL_SLOT, local);
    let keys = [
        ("without", "store.listProducts,store.getProduct,store.startCheckout"),
        ("with", "store.listProducts,store.listDeliveryMethods"),
    ];
    let keys = keys.map(|(key, policy)| (key.to_string(), policy.to_string()));
    let router = front_door_with_keys(slots, Arc::new(FakeKeyVerifier { keys: keys.into() })).router();

    let forbidden = "api key policy forbids this operation";
    for (key, status, body) in [
        ("without", StatusCode::FORBIDDEN, forbidden),
        ("with", StatusCode::OK, "[]"),
    ] {
        let request = HttpRequest::get("/store/delivery-methods")
            .header("X-Api-Key", key)
            .body(Body::empty())
            .unwrap();
        let answer = body_string(router.clone().oneshot(request).await.unwrap()).await;
        assert_eq!(answer, (status, body.to_string()), "{key}");
    }
}
