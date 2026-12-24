use std::time::{Duration, SystemTime, UNIX_EPOCH};

use opsapi::Status;
use outbound::testing::{HttpsReceiver, Reply};
use outbound::Allowlist;
use reqwest::Url;
use ring::hmac;
use serde_json::{json, Value};
use storeapi::OrderState;
use storeevents::RefundReason;
use testdb::test_pool;

use super::{event_fact, form, verify_signature, StripeProvider, SIGNATURE_HEADER, STRIPE};
use crate::method_change::SessionState;
use crate::order_tests::{cleanup, fed_product, line, order, user, wired};
use crate::payments::{
    provider_error, CheckoutOrder, PaymentProvider, PaymentStatus, ProviderError, ProviderFact, RefundRequest,
    StatusQuery,
};
use crate::tests::{unique, DB_LOCK};
use crate::{PaidOutcome, VerifiedPayment, WebhookOutcome};

const SECRET: &str = "whsec_test_secret";
const VECTOR_T: u64 = 1_700_000_000;
const VECTOR_BODY: &str = r#"{"id":"evt_1","type":"ping"}"#;
const VECTOR_V1: &str = "74a11abdd08483d064a2a1571e7881b084c522f9f3ccd0b800ec8c74aba47fc2";

fn key(secret: &str) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes())
}

pub(super) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

pub(super) fn signed(body: &[u8], at: u64) -> Vec<(String, String)> {
    let mut msg = at.to_string().into_bytes();
    msg.push(b'.');
    msg.extend_from_slice(body);
    let tag: String = hmac::sign(&key(SECRET), &msg)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    vec![(SIGNATURE_HEADER.to_owned(), format!("t={at},v1={tag}"))]
}

fn header() -> String {
    format!("t={VECTOR_T},v1={VECTOR_V1}")
}

#[test]
fn the_recorded_vector_verifies() {
    assert_eq!(
        verify_signature(&key(SECRET), &header(), VECTOR_BODY.as_bytes(), VECTOR_T + 10),
        Ok(())
    );
}

#[test]
fn any_matching_v1_among_several_verifies() {
    let h = format!("t={VECTOR_T},v1={},v1={VECTOR_V1},v0=00", "ab".repeat(32));
    assert_eq!(
        verify_signature(&key(SECRET), &h, VECTOR_BODY.as_bytes(), VECTOR_T),
        Ok(())
    );
}

#[test]
fn a_wrong_secret_is_refused() {
    assert!(verify_signature(&key("whsec_other"), &header(), VECTOR_BODY.as_bytes(), VECTOR_T).is_err());
}

#[test]
fn a_timestamp_past_the_tolerance_is_refused() {
    let k = key(SECRET);
    let body = VECTOR_BODY.as_bytes();
    assert_eq!(verify_signature(&k, &header(), body, VECTOR_T + 300), Ok(()));
    assert!(verify_signature(&k, &header(), body, VECTOR_T + 301).is_err());
    assert!(verify_signature(&k, &header(), body, VECTOR_T - 301).is_err());
}

#[test]
fn a_tampered_body_is_refused() {
    let body = VECTOR_BODY.replace("ping", "pong");
    assert!(verify_signature(&key(SECRET), &header(), body.as_bytes(), VECTOR_T).is_err());
}

#[test]
fn a_header_without_t_or_v1_is_refused() {
    let k = key(SECRET);
    let body = VECTOR_BODY.as_bytes();
    assert!(verify_signature(&k, &format!("v1={VECTOR_V1}"), body, VECTOR_T).is_err());
    assert!(verify_signature(&k, &format!("t={VECTOR_T}"), body, VECTOR_T).is_err());
}

fn session(kind: &str, payment_status: &str) -> Value {
    json!({
        "id": "evt_s", "type": kind,
        "data": {"object": {
            "id": "cs_1", "object": "checkout.session", "payment_status": payment_status,
            "payment_intent": "pi_1", "amount_total": 4200, "currency": "pln",
            "metadata": {"order_id": "o1"}, "client_reference_id": "o1"
        }}
    })
}

fn paid_fact() -> ProviderFact {
    ProviderFact::Paid(VerifiedPayment {
        order_id: "o1".into(),
        provider: STRIPE.into(),
        payment_ref: "pi_1".into(),
        amount: 4200,
        currency: "PLN".into(),
        method: None,
        session_id: Some("cs_1".into()),
    })
}

#[test]
fn a_paid_completed_session_is_paid() {
    assert_eq!(
        event_fact(&session("checkout.session.completed", "paid")),
        Ok(Some(paid_fact()))
    );
}

#[test]
fn an_unpaid_completed_session_is_not_acted_on() {
    assert_eq!(event_fact(&session("checkout.session.completed", "unpaid")), Ok(None));
}

#[test]
fn an_async_payment_success_is_paid() {
    assert_eq!(
        event_fact(&session("checkout.session.async_payment_succeeded", "paid")),
        Ok(Some(paid_fact()))
    );
}

#[test]
fn an_async_payment_failure_and_an_expiry_are_not_acted_on() {
    assert_eq!(
        event_fact(&session("checkout.session.async_payment_failed", "unpaid")),
        Ok(None)
    );
    assert_eq!(event_fact(&session("checkout.session.expired", "unpaid")), Ok(None));
}

fn charge(refunded: bool, metadata: Value) -> Value {
    json!({
        "id": "evt_c", "type": "charge.refunded",
        "data": {"object": {
            "id": "ch_1", "object": "charge", "refunded": refunded, "amount_refunded": 4200,
            "payment_intent": "pi_1", "currency": "pln", "metadata": metadata
        }}
    })
}

#[test]
fn a_full_refund_is_a_refund_reversal() {
    let Ok(Some(ProviderFact::Reversed(r))) = event_fact(&charge(true, json!({"order_id": "o1"}))) else {
        panic!("a reversal");
    };
    assert_eq!((r.order_id.as_str(), r.payment_ref.as_str()), ("o1", "pi_1"));
    assert_eq!((r.reversal_ref.as_str(), r.reason), ("ch_1", RefundReason::Refund));
    let Ok(Some(ProviderFact::Reversed(r))) = event_fact(&charge(true, json!({}))) else {
        panic!("a reversal");
    };
    assert_eq!(
        r.order_id, "",
        "without metadata the ingress finds the order by its payment"
    );
}

#[test]
fn a_partial_refund_is_not_acted_on() {
    assert_eq!(event_fact(&charge(false, json!({"order_id": "o1"}))), Ok(None));
}

fn dispute(payment_intent: &str) -> Value {
    json!({
        "id": unique("evt_d"), "type": "charge.dispute.created",
        "data": {"object": {
            "id": "du_1", "object": "dispute", "charge": "ch_1", "payment_intent": payment_intent,
            "amount": 4200, "currency": "pln", "metadata": {}, "status": "needs_response"
        }}
    })
}

#[test]
fn a_dispute_is_a_chargeback_reversal() {
    let Ok(Some(ProviderFact::Reversed(r))) = event_fact(&dispute("pi_1")) else {
        panic!("a reversal");
    };
    assert_eq!((r.payment_ref.as_str(), r.reversal_ref.as_str()), ("pi_1", "du_1"));
    assert_eq!((r.order_id.as_str(), r.reason), ("", RefundReason::Chargeback));
}

#[test]
fn a_session_without_a_store_order_is_not_acted_on() {
    let mut e = session("checkout.session.completed", "paid");
    e["data"]["object"]["metadata"] = json!({});
    e["data"]["object"]["client_reference_id"] = Value::Null;
    assert_eq!(event_fact(&e), Ok(None));
}

#[test]
fn other_events_are_not_acted_on() {
    assert_eq!(
        event_fact(&json!({"id": "evt_x", "type": "payment_intent.created", "data": {"object": {}}})),
        Ok(None)
    );
}

#[test]
fn verify_webhook_checks_the_signature_before_the_body() {
    let p = StripeProvider::new();
    let body = serde_json::to_vec(&session("checkout.session.completed", "paid")).unwrap();
    assert!(
        p.verify_webhook(&signed(&body, now()), &body).is_err(),
        "no webhook secret yet"
    );
    p.set_webhook_secret(SECRET.as_bytes());
    let event = p.verify_webhook(&signed(&body, now()), &body).unwrap().unwrap();
    assert_eq!((event.event_id.as_str(), event.fact), ("evt_s", paid_fact()));
    assert!(p.verify_webhook(&signed(b"not json", now()), &body).is_err());
    assert!(p.verify_webhook(&[], &body).is_err());
}

pub(super) async fn double() -> (HttpsReceiver, StripeProvider) {
    let rx = HttpsReceiver::start().await;
    let p = StripeProvider::with_endpoint(
        Url::parse(&rx.url("/")).unwrap(),
        Allowlist::parse("127.0.0.1").unwrap(),
        Some(rx.ca_certificate()),
    );
    p.set_api_key("sk_test_123");
    p.set_webhook_secret(SECRET.as_bytes());
    (rx, p)
}

pub(super) fn ok(body: Value) -> Reply {
    Reply::status(200)
        .header("content-type", "application/json")
        .body(body.to_string())
}

pub(super) fn pairs(body: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(body).split('&').map(str::to_owned).collect()
}

pub(super) fn pair(k: &str, v: &str) -> String {
    form(&[(k, v.to_owned())])
}

fn checkout_order(return_url: Option<&str>) -> CheckoutOrder {
    CheckoutOrder {
        order_id: "o1".into(),
        currency: "PLN".into(),
        total: 4200,
        return_url: return_url.map(str::to_owned),
        method: None,
    }
}

#[tokio::test]
async fn create_checkout_posts_the_session_with_the_order_and_its_expiry() {
    let (rx, p) = double().await;
    rx.reply(ok(
        json!({"id": "cs_1", "url": "https://checkout.stripe.com/c/pay/cs_1"}),
    ));
    let expires = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let back = "https://shop.test/kovan/#/orders";
    let s = p.create_checkout(&checkout_order(Some(back)), expires).await.unwrap();
    assert_eq!(
        (s.session_id.as_str(), s.redirect_url.as_str()),
        ("cs_1", "https://checkout.stripe.com/c/pay/cs_1")
    );
    let seen = rx.received();
    assert_eq!(seen.len(), 1);
    let r = &seen[0];
    assert_eq!((r.method.as_str(), r.path.as_str()), ("POST", "/v1/checkout/sessions"));
    assert_eq!(r.header("authorization"), Some("Bearer sk_test_123"));
    assert_eq!(r.header("idempotency-key"), Some("checkout-o1-1800000000"));
    assert_eq!(r.header("content-type"), Some("application/x-www-form-urlencoded"));
    let sent = pairs(&r.body);
    for want in [
        pair("mode", "payment"),
        pair("expires_at", "1800000000"),
        pair("metadata[order_id]", "o1"),
        pair("payment_intent_data[metadata][order_id]", "o1"),
        pair("client_reference_id", "o1"),
        pair("success_url", back),
        pair("cancel_url", back),
        pair("line_items[0][price_data][currency]", "pln"),
        pair("line_items[0][price_data][unit_amount]", "4200"),
        pair("line_items[0][quantity]", "1"),
    ] {
        assert!(sent.contains(&want), "{want} in {sent:?}");
    }
}

#[tokio::test]
async fn create_checkout_without_a_return_url_sends_nothing() {
    let (rx, p) = double().await;
    let e = p
        .create_checkout(&checkout_order(None), SystemTime::now())
        .await
        .unwrap_err();
    assert!(matches!(e, ProviderError::Rejected(_)), "{e:?}");
    assert!(rx.received().is_empty());
}

#[tokio::test]
async fn an_outage_is_unavailable_and_answered_as_503() {
    let (rx, p) = double().await;
    rx.reply(Reply::status(503).body(r#"{"error":{"type":"api_error","message":"down"}}"#));
    let e = p
        .create_checkout(&checkout_order(Some("https://shop.test/")), SystemTime::now())
        .await
        .unwrap_err();
    assert!(matches!(e, ProviderError::Unavailable(_)), "{e:?}");
    assert_eq!(provider_error(e).status, Status::Unavailable);
    rx.reply(Reply::status(400).body(r#"{"error":{"type":"invalid_request_error","code":"parameter_invalid"}}"#));
    let e = p
        .create_checkout(&checkout_order(Some("https://shop.test/")), SystemTime::now())
        .await
        .unwrap_err();
    let ProviderError::Rejected(m) = e else {
        panic!("a refusal")
    };
    assert!(m.contains("parameter_invalid"), "{m}");
}

#[tokio::test]
async fn without_a_secret_key_nothing_is_sent() {
    let rx = HttpsReceiver::start().await;
    let p = StripeProvider::with_endpoint(
        Url::parse(&rx.url("/")).unwrap(),
        Allowlist::parse("127.0.0.1").unwrap(),
        Some(rx.ca_certificate()),
    );
    let e = p.expire_checkout("cs_1").await.unwrap_err();
    assert!(matches!(e, ProviderError::Unavailable(_)), "{e:?}");
    assert!(rx.received().is_empty());
}

#[tokio::test]
async fn expiring_a_session_that_is_no_longer_open_succeeds() {
    let (rx, p) = double().await;
    rx.reply(Reply::status(200).body(r#"{"id":"cs_1","status":"expired"}"#));
    p.expire_checkout("cs_1").await.unwrap();
    rx.reply(Reply::status(400).body(r#"{"error":{"type":"invalid_request_error"}}"#));
    rx.reply(ok(json!({"id": "cs_1", "status": "complete"})));
    p.expire_checkout("cs_1").await.unwrap();
    rx.reply(Reply::status(400).body(r#"{"error":{"type":"invalid_request_error"}}"#));
    rx.reply(ok(json!({"id": "cs_1", "status": "open"})));
    assert!(p.expire_checkout("cs_1").await.is_err());
    let paths: Vec<String> = rx
        .received()
        .into_iter()
        .map(|r| format!("{} {}", r.method, r.path))
        .collect();
    assert_eq!(paths[0], "POST /v1/checkout/sessions/cs_1/expire");
    assert_eq!(paths[2], "GET /v1/checkout/sessions/cs_1");
}

fn listed(order_id: &str, status: &str, expires_at: u64, intent: Value) -> Value {
    json!({
        "id": unique("cs_"), "status": status, "expires_at": expires_at,
        "metadata": {"order_id": order_id}, "payment_intent": intent
    })
}

fn intent(status: &str, refunded: bool, disputed: bool) -> Value {
    json!({
        "id": "pi_1", "status": status, "amount_received": 4200, "currency": "pln",
        "metadata": {"order_id": "o1"},
        "latest_charge": {"id": "ch_1", "refunded": refunded, "disputed": disputed}
    })
}

fn by_order() -> StatusQuery {
    StatusQuery {
        order_id: "o1".into(),
        payment_ref: None,
    }
}

#[tokio::test]
async fn status_is_the_combined_answer_over_the_order_sessions() {
    let (rx, p) = double().await;
    let later = now() + 600;
    rx.reply(ok(json!({"object": "list", "has_more": false, "data": [
        listed("o2", "complete", later, json!({"id": "pi_9", "status": "succeeded", "amount_received": 1,
            "currency": "pln", "metadata": {"order_id": "o2"}, "latest_charge": {"id": "ch_9"}})),
        listed("o1", "expired", later, Value::Null),
        listed("o1", "open", later, Value::Null),
        listed("o1", "complete", later, intent("succeeded", false, false)),
    ]})));
    let PaymentStatus::Paid(paid) = p.status(&by_order()).await.unwrap() else {
        panic!("paid when any session is paid");
    };
    assert_eq!(
        (paid.payment_ref.as_str(), paid.amount, paid.currency.as_str()),
        ("pi_1", 4200, "PLN")
    );
    let r = &rx.received()[0];
    assert_eq!(r.method, "GET");
    assert!(r.path.starts_with("/v1/checkout/sessions?"), "{}", r.path);
    assert!(
        r.path.contains(&pair("expand[]", "data.payment_intent.latest_charge")),
        "{}",
        r.path
    );
    assert!(r.path.contains("created%5Bgte%5D="), "{}", r.path);

    rx.reply(ok(json!({"has_more": false, "data": [
        listed("o1", "expired", later, Value::Null),
        listed("o1", "open", later, Value::Null),
    ]})));
    assert_eq!(p.status(&by_order()).await.unwrap(), PaymentStatus::Open);

    rx.reply(ok(json!({"has_more": false, "data": [
        listed("o1", "expired", later, Value::Null),
        listed("o1", "open", now() - 5, Value::Null),
        listed("o1", "complete", later, intent("requires_payment_method", false, false)),
    ]})));
    assert_eq!(
        p.status(&by_order()).await.unwrap(),
        PaymentStatus::Open,
        "a session Stripe reports open stays open past expires_at on our clock"
    );

    rx.reply(ok(json!({"has_more": false, "data": [
        listed("o1", "expired", later, Value::Null),
        listed("o1", "complete", later, intent("requires_payment_method", false, false)),
    ]})));
    assert_eq!(p.status(&by_order()).await.unwrap(), PaymentStatus::Expired);

    rx.reply(ok(json!({"has_more": false, "data": [
        listed("o1", "complete", later, intent("processing", false, false)),
    ]})));
    assert_eq!(
        p.status(&by_order()).await.unwrap(),
        PaymentStatus::Open,
        "an async payment still running"
    );

    rx.reply(ok(json!({"has_more": false, "data": [
        listed("o1", "open", later, Value::Null),
        listed("o1", "complete", later, intent("succeeded", true, false)),
    ]})));
    let PaymentStatus::Reversed(r) = p.status(&by_order()).await.unwrap() else {
        panic!("reversed before open");
    };
    assert_eq!((r.reversal_ref.as_str(), r.reason), ("ch_1", RefundReason::Refund));
}

#[tokio::test]
async fn session_status_answers_for_the_one_session() {
    let (rx, p) = double().await;
    let later = now() + 600;
    rx.reply(ok(listed("o1", "complete", later, intent("succeeded", false, false))));
    let PaymentStatus::Paid(paid) = p.session_status("o1", "cs_1").await.unwrap() else {
        panic!("a paid session");
    };
    assert_eq!((paid.payment_ref.as_str(), paid.amount), ("pi_1", 4200));
    assert!(paid.session_id.is_some_and(|id| id.starts_with("cs_")));
    let r = &rx.received()[0];
    let want = format!(
        "/v1/checkout/sessions/cs_1?{}",
        pair("expand[]", "payment_intent.latest_charge")
    );
    assert_eq!((r.method.as_str(), r.path.as_str()), ("GET", want.as_str()));

    rx.reply(ok(listed("o1", "complete", later, intent("succeeded", true, false))));
    assert!(matches!(
        p.session_status("o1", "cs_1").await.unwrap(),
        PaymentStatus::Reversed(r) if r.payment_ref == "pi_1"
    ));
    rx.reply(ok(listed("o1", "open", later, Value::Null)));
    assert_eq!(p.session_status("o1", "cs_1").await.unwrap(), PaymentStatus::Open);
    rx.reply(ok(listed("o1", "expired", later, Value::Null)));
    assert_eq!(p.session_status("o1", "cs_1").await.unwrap(), PaymentStatus::Expired);
    rx.reply(Reply::status(404).body(r#"{"error":{"type":"invalid_request_error","code":"resource_missing"}}"#));
    assert_eq!(p.session_status("o1", "cs_1").await.unwrap(), PaymentStatus::Expired);
    rx.reply(Reply::status(503).body("{}"));
    assert!(matches!(
        p.session_status("o1", "cs_1").await,
        Err(ProviderError::Unavailable(_))
    ));
}

#[tokio::test]
async fn session_state_is_expired_only_when_the_session_says_so() {
    let (rx, p) = double().await;
    let answer = |status: &str, payment_status: &str| json!({"id": "cs_1", "status": status, "payment_status": payment_status, "metadata": {"order_id": "o1"}});
    for (status, payment_status, want) in [
        ("expired", "unpaid", SessionState::Expired),
        ("open", "unpaid", SessionState::Open),
        ("complete", "paid", SessionState::Paid),
    ] {
        rx.reply(ok(answer(status, payment_status)));
        assert_eq!(p.session_state("o1", "cs_1").await, want);
    }
    let seen = &rx.received()[0];
    assert_eq!(
        (seen.method.as_str(), seen.path.as_str()),
        ("GET", "/v1/checkout/sessions/cs_1")
    );
    assert_eq!(seen.header("stripe-version"), None);

    let mut another_order = answer("expired", "unpaid");
    another_order["metadata"]["order_id"] = "o2".into();
    let mut another_session = answer("expired", "unpaid");
    another_session["id"] = "cs_2".into();
    let error = |status: u16, code: &str| {
        Reply::status(status).body(json!({"error": {"type": "invalid_request_error", "code": code}}).to_string())
    };
    for (what, reply) in [
        ("complete without a payment", ok(answer("complete", "unpaid"))),
        ("a word of a newer version", ok(answer("closed", "unpaid"))),
        ("no status", ok(json!({"id": "cs_1", "metadata": {"order_id": "o1"}}))),
        ("another order's", ok(another_order)),
        ("another session", ok(another_session)),
        (
            "unknown, as with a key of another account",
            error(404, "resource_missing"),
        ),
        ("a changed secret key", error(401, "api_key_expired")),
        ("refused", error(400, "parameter_invalid")),
        ("down", Reply::status(503).body("{}")),
    ] {
        rx.reply(reply);
        let state = p.session_state("o1", "cs_1").await;
        assert!(matches!(state, SessionState::Unknown(_)), "{what}: {state:?}");
    }
}

#[tokio::test]
async fn status_pages_through_the_session_list() {
    let (rx, p) = double().await;
    let later = now() + 600;
    let first = listed("o2", "open", later, Value::Null);
    let first_id = first["id"].as_str().unwrap().to_owned();
    rx.reply(ok(json!({"has_more": true, "data": [first]})));
    rx.reply(ok(
        json!({"has_more": false, "data": [listed("o1", "open", later, Value::Null)]}),
    ));
    assert_eq!(p.status(&by_order()).await.unwrap(), PaymentStatus::Open);
    let seen = rx.received();
    assert_eq!(seen.len(), 2);
    assert!(
        seen[1].path.contains(&pair("starting_after", &first_id)),
        "{}",
        seen[1].path
    );
}

#[tokio::test]
async fn status_of_one_payment_reads_its_intent() {
    let (rx, p) = double().await;
    let q = StatusQuery {
        order_id: "o1".into(),
        payment_ref: Some("pi_1".into()),
    };
    rx.reply(ok(intent("succeeded", false, true)));
    rx.reply(ok(json!({"data": [{"id": "du_1"}], "has_more": false})));
    let PaymentStatus::Reversed(r) = p.status(&q).await.unwrap() else {
        panic!("a disputed payment is reversed");
    };
    assert_eq!((r.reversal_ref.as_str(), r.reason), ("du_1", RefundReason::Chargeback));
    let seen = rx.received();
    assert!(
        seen[0].path.starts_with("/v1/payment_intents/pi_1?"),
        "{}",
        seen[0].path
    );
    assert!(seen[1].path.starts_with("/v1/disputes?"), "{}", seen[1].path);

    rx.reply(ok(
        json!({"id": "pi_1", "status": "succeeded", "amount_received": 4200, "currency": "pln",
        "metadata": {"order_id": "other"}, "latest_charge": {"id": "ch_1"}}),
    ));
    assert_eq!(
        p.status(&q).await.unwrap(),
        PaymentStatus::Expired,
        "another order's payment"
    );

    rx.reply(Reply::status(404).body(r#"{"error":{"type":"invalid_request_error","code":"resource_missing"}}"#));
    assert_eq!(p.status(&q).await.unwrap(), PaymentStatus::Expired);
}

#[tokio::test]
async fn open_checkouts_lists_the_order_open_sessions() {
    let (rx, p) = double().await;
    let later = now() + 600;
    let mine = listed("o1", "open", later, Value::Null);
    let id = mine["id"].as_str().unwrap().to_owned();
    rx.reply(ok(
        json!({"has_more": false, "data": [mine, listed("o2", "open", later, Value::Null)]}),
    ));
    assert_eq!(p.open_checkouts("o1").await.unwrap(), Some(vec![id]));
    assert!(rx.received()[0].path.contains("status=open"));
}

#[tokio::test]
async fn refund_is_keyed_by_the_store_idempotency_key() {
    let (rx, p) = double().await;
    let req = RefundRequest {
        order_id: "o1".into(),
        payment_ref: "pi_1".into(),
        amount: 4200,
        currency: "PLN".into(),
        idempotency_key: "refund-o1-1".into(),
    };
    rx.reply(ok(json!({"id": "pi_1", "currency": "pln"})));
    rx.reply(ok(json!({"id": "re_1", "status": "pending"})));
    assert_eq!(p.refund(&req).await.unwrap(), "re_1");
    let seen = rx.received();
    assert_eq!(seen[1].path, "/v1/refunds");
    assert_eq!(seen[1].header("idempotency-key"), Some("refund-o1-1"));
    let sent = pairs(&seen[1].body);
    assert!(sent.contains(&pair("payment_intent", "pi_1")) && sent.contains(&pair("amount", "4200")));

    rx.reply(ok(json!({"id": "pi_1", "currency": "eur"})));
    assert!(matches!(p.refund(&req).await, Err(ProviderError::Rejected(_))));
    rx.reply(ok(json!({"id": "pi_1", "currency": "pln"})));
    rx.reply(ok(json!({"id": "re_2", "status": "failed"})));
    assert!(matches!(p.refund(&req).await, Err(ProviderError::Rejected(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dispute_without_an_order_id_reaches_the_order_by_its_payment() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let stripe = std::sync::Arc::new(StripeProvider::new());
    stripe.set_webhook_secret(SECRET.as_bytes());
    w.svc.add_provider(stripe).unwrap();
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let o = w
        .svc
        .start_checkout(user(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let payment_ref = unique("pi_");
    let paid = w
        .svc
        .mark_paid(VerifiedPayment {
            order_id: o.id.clone(),
            provider: STRIPE.into(),
            payment_ref: payment_ref.clone(),
            amount: o.total,
            currency: o.currency.clone(),
            method: None,
            session_id: None,
        })
        .await
        .unwrap();
    assert_eq!(paid, PaidOutcome::Paid);

    let unknown = serde_json::to_vec(&dispute(&unique("pi_"))).unwrap();
    let e = w
        .svc
        .ingest_webhook(STRIPE, &signed(&unknown, now()), &unknown)
        .await
        .unwrap_err();
    assert_eq!(
        e.status,
        Status::Unavailable,
        "a payment no order holds yet is redelivered"
    );

    let body = serde_json::to_vec(&dispute(&payment_ref)).unwrap();
    let outcome = w
        .svc
        .ingest_webhook(STRIPE, &signed(&body, now()), &body)
        .await
        .unwrap();
    assert_eq!(outcome, WebhookOutcome::Applied);
    assert_eq!(order(&w.svc, &o.id).await.state, OrderState::Chargeback);
    cleanup(&pool, &o.id).await;
}

async fn stripe_wired(pool: &sqlx::PgPool) -> crate::order_tests::Wired {
    let w = wired(pool).await;
    let stripe = std::sync::Arc::new(StripeProvider::new());
    stripe.set_webhook_secret(SECRET.as_bytes());
    w.svc.add_provider(stripe).unwrap();
    w
}

async fn inbox_rows(pool: &sqlx::PgPool, body: &[u8]) -> i64 {
    let event: Value = serde_json::from_slice(body).unwrap();
    sqlx::query_scalar("SELECT count(*) FROM store.webhook_inbox WHERE provider = $1 AND event_id = $2")
        .bind(STRIPE)
        .bind(event["id"].as_str().unwrap())
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dispute_before_the_paid_event_is_redelivered_and_applied_once_paid() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = stripe_wired(&pool).await;
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let o = w
        .svc
        .start_checkout(user(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let payment_ref = unique("pi_");
    let body = serde_json::to_vec(&dispute(&payment_ref)).unwrap();
    let early = w
        .svc
        .ingest_webhook(STRIPE, &signed(&body, now()), &body)
        .await
        .unwrap_err();
    assert_eq!(early.status, Status::Unavailable, "answered 503 so Stripe redelivers");
    assert_eq!(early.status.http(), 503);
    assert_eq!(inbox_rows(&pool, &body).await, 0, "the redelivery is not a duplicate");

    let paid = w
        .svc
        .mark_paid(VerifiedPayment {
            order_id: o.id.clone(),
            provider: STRIPE.into(),
            payment_ref: payment_ref.clone(),
            amount: o.total,
            currency: o.currency.clone(),
            method: None,
            session_id: None,
        })
        .await
        .unwrap();
    assert_eq!(paid, PaidOutcome::Paid);
    let outcome = w
        .svc
        .ingest_webhook(STRIPE, &signed(&body, now()), &body)
        .await
        .unwrap();
    assert_eq!(outcome, WebhookOutcome::Applied);
    assert_eq!(order(&w.svc, &o.id).await.state, OrderState::Chargeback);
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reversal_of_a_mismatched_payment_reaches_the_order_it_arrived_for() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = stripe_wired(&pool).await;
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let o = w
        .svc
        .start_checkout(user(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let payment_ref = unique("pi_");
    let wrong = w
        .svc
        .mark_paid(VerifiedPayment {
            order_id: o.id.clone(),
            provider: STRIPE.into(),
            payment_ref: payment_ref.clone(),
            amount: o.total + 1,
            currency: o.currency.clone(),
            method: None,
            session_id: None,
        })
        .await
        .unwrap();
    assert_eq!(wrong, PaidOutcome::Mismatch);

    let disputed = serde_json::to_vec(&dispute(&payment_ref)).unwrap();
    let outcome = w
        .svc
        .ingest_webhook(STRIPE, &signed(&disputed, now()), &disputed)
        .await
        .unwrap();
    assert_eq!(
        outcome,
        WebhookOutcome::Applied,
        "a mismatch's dispute is taken, not dropped"
    );
    assert_eq!(inbox_rows(&pool, &disputed).await, 1);
    assert_eq!(
        order(&w.svc, &o.id).await.state,
        OrderState::Pending,
        "the mismatched payment is not the order's"
    );

    w.svc.request_refund_payment(STRIPE, &payment_ref).await.unwrap();
    let refunded = serde_json::to_vec(&json!({
        "id": unique("evt_c"), "type": "charge.refunded",
        "data": {"object": {
            "id": unique("ch_"), "object": "charge", "refunded": true, "amount_refunded": o.total + 1,
            "payment_intent": payment_ref, "currency": "pln", "metadata": {}
        }}
    }))
    .unwrap();
    let outcome = w
        .svc
        .ingest_webhook(STRIPE, &signed(&refunded, now()), &refunded)
        .await
        .unwrap();
    assert_eq!(outcome, WebhookOutcome::Applied);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM store.payment_mismatches WHERE payment_ref = $1")
        .bind(&payment_ref)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0, "the refund clears the mismatch");

    let late = serde_json::to_vec(&dispute(&payment_ref)).unwrap();
    let outcome = w
        .svc
        .ingest_webhook(STRIPE, &signed(&late, now()), &late)
        .await
        .unwrap();
    assert_eq!(
        outcome,
        WebhookOutcome::Applied,
        "the queued refund still names the order once the mismatch is gone"
    );
    assert_eq!(order(&w.svc, &o.id).await.state, OrderState::Pending);
    cleanup(&pool, &o.id).await;
}
