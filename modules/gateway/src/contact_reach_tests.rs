//! A user's contact address stays behind the front door: `accounts.contactOf` has an invoker in the
//! process and every route its contract gives a gateway, and no request reaches it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::http::Request as HttpRequest;
use opsapi::LocalOp;
use tower::ServiceExt;

use super::tests::{body_string, front_door_with_keys, FakeKeyVerifier};
use super::*;

const METHOD: &str = "accounts.contactOf";

#[tokio::test]
async fn no_client_reaches_the_contact_of_a_user() {
    let wire: Vec<&str> = accountsapi::contacts_rpc::wire_ops()
        .iter()
        .map(|op| op.method)
        .collect();
    assert_eq!(wire, [METHOD]);

    let slots = Arc::new(Slots::new());
    let routes = accountsapi::customer_profile_rpc::route_bindings()
        .into_iter()
        .chain(accountsapi::contacts_rpc::route_bindings());
    for route in routes {
        slots.contribute(opsapi::SLOT, route.operation);
        slots.contribute(opsapi::BINDING_SLOT, route.binding);
    }
    let calls = Arc::new(AtomicUsize::new(0));
    for method in [METHOD, "accounts.customerProfile"] {
        let calls = calls.clone();
        let invoke = Arc::new(move |_, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(br#"{"status":"Ok","value":{}}"#.to_vec()) }) as _
        });
        let method = method.into();
        slots.contribute(opsapi::LOCAL_SLOT, LocalOp { method, invoke });
    }
    let keys = [("key".to_string(), "full".to_string())].into();
    let front = front_door_with_keys(slots, Arc::new(FakeKeyVerifier { keys }));

    let ask = |method: &str| {
        let token = Some("dev-alice".to_string());
        front.client_plane_handler()(
            method.into(),
            token,
            Some("key".into()),
            br#"{"user_id":"u1"}"#.to_vec(),
        )
    };
    let refused = String::from_utf8(ask(METHOD).await.unwrap()).unwrap();
    assert_eq!(refused, r#"{"status":"NotFound","err":"unknown operation"}"#);
    for path in [
        "/accounts/contacts",
        "/accounts/contact-of",
        "/accounts/contactOf",
        "/accounts.contactOf",
    ] {
        for verb in ["GET", "POST"] {
            let request = HttpRequest::builder()
                .method(verb)
                .uri(path)
                .header("Authorization", "Bearer dev-alice")
                .header("X-Api-Key", "key")
                .body(Body::from(r#"{"user_id":"u1"}"#))
                .unwrap();
            let (status, _) = body_string(front.router().oneshot(request).await.unwrap()).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{verb} {path}");
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    ask("accounts.customerProfile").await.unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the same front does run an operation it routes"
    );
}
