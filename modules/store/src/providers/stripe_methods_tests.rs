use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use opsapi::Status;
use outbound::testing::Reply;
use serde_json::{json, Value};
use storeapi::OrderState;

use super::tests::{double, now, ok, pair, pairs, signed};
use super::STRIPE;
use crate::code_with_sets::SettingSaved::Saved;
use crate::order_cards::tests::put_card;
use crate::payment_methods::tests::{Kit, Placed};
use crate::payment_methods::Method;
use crate::payments::{
    provider_error, CheckoutOrder, PaymentProvider, PaymentStatus, ProviderError, ProviderFact, StatusQuery,
};
use crate::return_url::ReturnOrigins;
use crate::tests::unique;
use crate::WebhookOutcome;

const BACK: &str = "https://shop.test/";

/// The whole body of the create call without a method.
const PLAIN_BODY: &str = "mode=payment&line_items%5B0%5D%5Bprice_data%5D%5Bcurrency%5D=pln\
&line_items%5B0%5D%5Bprice_data%5D%5Bunit_amount%5D=4200\
&line_items%5B0%5D%5Bprice_data%5D%5Bproduct_data%5D%5Bname%5D=Order%20o1&line_items%5B0%5D%5Bquantity%5D=1\
&success_url=https%3A%2F%2Fshop.test%2F&cancel_url=https%3A%2F%2Fshop.test%2F&expires_at=1800000000\
&client_reference_id=o1&metadata%5Border_id%5D=o1&payment_intent_data%5Bmetadata%5D%5Border_id%5D=o1";

fn asked(method: Option<Method>) -> CheckoutOrder {
    CheckoutOrder {
        order_id: "o1".into(),
        currency: "PLN".into(),
        amount: 4200,
        return_url: Some(BACK.into()),
        method,
    }
}

fn expires() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000)
}

fn made(types: Value) -> Reply {
    ok(json!({"id": "cs_1", "url": "https://checkout.stripe.com/c/pay/cs_1", "payment_method_types": types}))
}

fn error(status: u16, e: Value) -> Reply {
    Reply::status(status).body(json!({ "error": e }).to_string())
}

#[tokio::test]
async fn a_call_without_a_method_is_the_call_of_before() {
    let (rx, p) = double().await;
    rx.reply(made(json!(["card", "blik", "link"])));
    p.create_checkout(&asked(None), expires()).await.unwrap();
    let seen = rx.received();
    assert_eq!(seen.len(), 1);
    assert_eq!(String::from_utf8_lossy(&seen[0].body), PLAIN_BODY);
    assert_eq!(seen[0].header("idempotency-key"), Some("checkout-o1-1800000000-4200"));
    assert_eq!(seen[0].header("stripe-version"), None);
}

#[tokio::test]
async fn a_call_with_a_method_names_it_and_the_version() {
    let (rx, p) = double().await;
    for (n, method) in [Method::Card, Method::Blik].into_iter().enumerate() {
        let word = method.word();
        rx.reply(made(json!([word])));
        let s = p.create_checkout(&asked(Some(method)), expires()).await.unwrap();
        assert_eq!(s.session_id, "cs_1");
        let r = &rx.received()[n];
        assert_eq!(r.header("stripe-version"), Some("2026-09-30.endive"));
        let key = format!("checkout-o1-1800000000-4200-{word}");
        assert_eq!(r.header("idempotency-key"), Some(key.as_str()));
        let sent = pairs(&r.body);
        let mut want: Vec<String> = PLAIN_BODY.split('&').map(str::to_owned).collect();
        want.extend([
            pair("allowed_payment_method_types[0]", word),
            pair("metadata[method]", word),
            pair("payment_intent_data[metadata][method]", word),
        ]);
        assert_eq!(sent, want);
    }
}

#[tokio::test]
async fn a_method_stripe_refuses_is_told_apart_from_an_outage() {
    let (rx, p) = double().await;
    for e in [
        json!({"type": "invalid_request_error", "param": "allowed_payment_method_types[0]", "message": "not enabled"}),
        json!({"type": "invalid_request_error", "code": "payment_method_unactivated", "message": "not enabled"}),
    ] {
        rx.reply(error(400, e));
        let e = p
            .create_checkout(&asked(Some(Method::Blik)), expires())
            .await
            .unwrap_err();
        let ProviderError::Rejected(m) = &e else {
            panic!("a refusal, got {e:?}")
        };
        assert!(
            m.contains("does not take the payment method blik") && m.contains("not enabled"),
            "{m}"
        );
        assert!(!m.contains("sk_test"), "{m}");
        assert_eq!(provider_error(e).status, Status::Invalid);
    }

    rx.reply(error(
        400,
        json!({"type": "invalid_request_error", "param": "success_url"}),
    ));
    let e = p
        .create_checkout(&asked(Some(Method::Blik)), expires())
        .await
        .unwrap_err();
    assert!(
        matches!(&e, ProviderError::Rejected(m) if !m.contains("does not take")),
        "{e:?}"
    );

    for reply in [
        error(503, json!({"type": "api_error"})),
        error(401, json!({"type": "invalid_request_error"})),
    ] {
        rx.reply(reply);
        let e = p
            .create_checkout(&asked(Some(Method::Blik)), expires())
            .await
            .unwrap_err();
        assert!(matches!(e, ProviderError::Unavailable(_)), "{e:?}");
    }
}

#[tokio::test]
async fn a_session_that_leaves_the_method_out_is_expired_and_refused() {
    let (rx, p) = double().await;
    rx.reply(made(json!(["card"])));
    rx.reply(ok(json!({"id": "cs_1", "status": "expired"})));
    let e = p
        .create_checkout(&asked(Some(Method::Blik)), expires())
        .await
        .unwrap_err();
    assert!(
        matches!(&e, ProviderError::Rejected(m) if m.contains("does not take the payment method blik")),
        "{e:?}"
    );
    let seen = rx.received();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1].path, "/v1/checkout/sessions/cs_1/expire");
    assert_eq!(seen[1].header("stripe-version"), None);
}

fn paid_intent(kind: Value, metadata: Value) -> Value {
    json!({
        "id": "pi_1", "status": "succeeded", "amount_received": 4200, "currency": "pln", "metadata": metadata,
        "latest_charge": {"id": "ch_1", "refunded": false, "disputed": false, "payment_method_details": kind}
    })
}

#[tokio::test]
async fn a_status_read_tells_what_the_payment_was_made_with() {
    let (rx, p) = double().await;
    let chosen = json!({"order_id": "o1", "method": "card"});
    let by_ref = StatusQuery {
        order_id: "o1".into(),
        payment_ref: Some("pi_1".into()),
    };
    for (what, details, metadata, want) in [
        (
            "a card",
            json!({"type": "card", "card": {}}),
            &chosen,
            Some(Method::Card),
        ),
        (
            "a card from Link",
            json!({"type": "card", "card": {"wallet": {"type": "link"}}}),
            &chosen,
            Some(Method::Card),
        ),
        (
            "not the chosen one",
            json!({"type": "blik"}),
            &chosen,
            Some(Method::Blik),
        ),
        ("Link of its own", json!({"type": "link"}), &chosen, None),
        ("nothing told", Value::Null, &chosen, None),
        (
            "a session without a method",
            json!({"type": "card"}),
            &json!({"order_id": "o1"}),
            None,
        ),
    ] {
        let intent = paid_intent(details, metadata.clone());
        rx.reply(ok(intent.clone()));
        let PaymentStatus::Paid(paid) = p.status(&by_ref).await.unwrap() else {
            panic!("{what}: paid");
        };
        assert_eq!(paid.method, want, "{what}");
        rx.reply(ok(json!({
            "id": "cs_1", "status": "complete", "metadata": metadata, "payment_intent": intent
        })));
        let PaymentStatus::Paid(paid) = p.session_status("o1", "cs_1").await.unwrap() else {
            panic!("{what}: paid");
        };
        assert_eq!(
            (paid.method, paid.session_id.as_deref()),
            (want, Some("cs_1")),
            "{what}"
        );
    }
    assert!(rx.received().iter().all(|r| r.header("stripe-version").is_none()));
}

fn paid_event(order_id: &str, payment_ref: &str, metadata: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "id": unique("evt_"), "type": "checkout.session.completed",
        "data": {"object": {
            "id": "cs_1", "payment_status": "paid", "payment_intent": payment_ref, "amount_total": 5000,
            "currency": "pln", "client_reference_id": order_id, "metadata": metadata,
            "payment_method_types": ["card"]
        }}
    }))
    .unwrap()
}

#[tokio::test]
async fn only_a_payment_for_a_chosen_method_asks_how_it_was_made() {
    let (_rx, p) = double().await;
    for (metadata, untold) in [
        (json!({"order_id": "o1", "method": "blik"}), true),
        (json!({"order_id": "o1"}), false),
    ] {
        let body = paid_event("o1", "pi_1", metadata);
        let event = p.verify_webhook(&signed(&body, now()), &body).unwrap().unwrap();
        assert_eq!(event.method_untold, untold);
        assert!(
            matches!(event.fact, ProviderFact::Paid(paid) if paid.method.is_none()),
            "the event's own list is what the session offers, not what was used"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_paid_at_stripe_names_the_method_the_payment_was_made_with() {
    let Some(k) = Kit::new().await else { return };
    let (rx, stripe) = double().await;
    k.svc().add_provider(Arc::new(stripe)).unwrap();
    k.svc()
        .set_return_origins(ReturnOrigins::parse(Some("https://shop.test")).unwrap());
    let press = |p: &Placed, method: Option<&str>| {
        k.svc().begin_payment(
            p.who.clone(),
            p.id.clone(),
            STRIPE.into(),
            Some(BACK.into()),
            method.map(str::to_owned),
        )
    };
    let first = k.placed().await;
    let e = press(&first, Some("blik")).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict, "the switch is off: {}", e.msg);
    assert!(rx.received().is_empty());
    let on = k.svc().save_method_choice(STRIPE, 0, true, "tester").await.unwrap();
    assert_eq!(on, Saved(1));

    let intent = |id: &str, kind: &str| {
        ok(json!({"id": id, "status": "succeeded", "latest_charge": {"payment_method_details": {"type": kind}}}))
    };
    let answers = [
        ("used as chosen", intent("pi_a", "blik"), Some("blik")),
        ("a word the store does not know", intent("pi_b", "link"), None),
        ("another payment's answer", intent("pi_x", "blik"), None),
        ("no answer", error(503, json!({"type": "api_error"})), None),
    ];
    for ((what, reply, want), payment_ref) in answers.into_iter().zip(["pi_a", "pi_b", "pi_c", "pi_d"]) {
        let p = k.placed().await;
        rx.reply(ok(json!({
            "id": format!("cs_{payment_ref}"), "url": "https://checkout.stripe.com/c/pay/x",
            "payment_method_types": ["blik"]
        })));
        let session = press(&p, Some("blik")).await.unwrap();
        assert_eq!(session.method.as_deref(), Some("blik"));
        let before = rx.received().len();
        rx.reply(reply);
        let body = paid_event(&p.id, payment_ref, json!({"order_id": p.id, "method": "blik"}));
        let outcome = k.svc().ingest_webhook(STRIPE, &signed(&body, now()), &body).await;
        assert_eq!(outcome.unwrap(), WebhookOutcome::Applied, "{what}");
        let seen = rx.received();
        assert_eq!(seen.len(), before + 1, "{what}");
        let path = format!(
            "/v1/payment_intents/{payment_ref}?{}",
            pair("expand[]", "latest_charge")
        );
        assert_eq!(seen[before].path, path);
        let order = k.order(&p).await;
        assert_eq!(
            (order.state, order.paid_method.as_deref()),
            (OrderState::Paid, want),
            "{what}"
        );
    }

    let before = rx.received().len();
    let body = paid_event(&first.id, "pi_e", json!({"order_id": first.id}));
    let outcome = k.svc().ingest_webhook(STRIPE, &signed(&body, now()), &body).await;
    assert_eq!(outcome.unwrap(), WebhookOutcome::Applied);
    assert_eq!(rx.received().len(), before, "a payment without a choice asks nothing");
    assert_eq!(k.order(&first).await.paid_method, None);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_card_on_the_order_replaces_the_session_at_stripe_by_one_for_the_rest() {
    let Some(k) = Kit::new().await else { return };
    let (rx, stripe) = double().await;
    k.svc().add_provider(Arc::new(stripe)).unwrap();
    k.svc()
        .set_return_origins(ReturnOrigins::parse(Some("https://shop.test")).unwrap());
    let p = k.placed().await;
    let press = || {
        k.svc()
            .begin_payment(p.who.clone(), p.id.clone(), STRIPE.into(), Some(BACK.into()), None)
    };
    let page = |id: &str| ok(json!({"id": id, "url": format!("https://checkout.stripe.com/c/pay/{id}")}));
    rx.reply(page("cs_whole"));
    press().await.unwrap();
    put_card(&k, &p, "held", Some(1_800)).await;
    let closed = json!({
        "id": "cs_whole", "status": "expired", "payment_status": "unpaid", "client_reference_id": p.id,
        "metadata": {"order_id": p.id}
    });
    rx.reply(ok(closed.clone()));
    rx.reply(ok(closed));
    rx.reply(page("cs_rest"));
    let rest = press().await.unwrap();
    assert!(rest.redirect_url.ends_with("cs_rest"));

    let seen = rx.received();
    let paths: Vec<&str> = seen.iter().map(|r| r.path.as_str()).collect();
    let create = "/v1/checkout/sessions";
    let whole = "/v1/checkout/sessions/cs_whole";
    assert_eq!(paths, [create, &format!("{whole}/expire"), whole, create]);
    for (call, amount) in [(&seen[0], "5000"), (&seen[3], "3200")] {
        assert!(pairs(&call.body).contains(&pair("line_items[0][price_data][unit_amount]", amount)));
        let key = call.header("idempotency-key").unwrap();
        assert!(key.ends_with(&format!("-{amount}")), "{key}");
    }
    k.close().await;
}
