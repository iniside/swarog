//! Refunds and disputes of payments the store does not hold: those of the module `payments` in the same account.

use opsapi::{Error, Status};
use outbound::testing::Reply;
use serde_json::{json, Value};
use sqlx::PgPool;
use storeapi::OrderState;
use testdb::test_pool;

use super::refund_tests::{error, event, refund, stripe_shop};
use super::tests::{double, now, ok, signed};
use super::{event_fact, STRIPE};
use crate::delivery::tests::forget;
use crate::order_delivery::tests::Shop;
use crate::order_tests::order;
use crate::partial_refund_tests::done_with;
use crate::partial_refund_worker_tests::paid_by;
use crate::payments::PaymentProvider;
use crate::tests::{unique, DB_LOCK};
use crate::WebhookOutcome;

fn charge_refunded(payment: &str, metadata: Value) -> Value {
    event(
        "charge.refunded",
        json!({"id": "ch_1", "object": "charge", "refunded": true, "amount_refunded": 4200,
               "payment_intent": payment, "currency": "pln", "metadata": metadata}),
    )
}

fn disputed(payment: &str, metadata: Value) -> Value {
    event(
        "charge.dispute.created",
        json!({"id": unique("du_"), "object": "dispute", "charge": "ch_1", "payment_intent": payment,
               "amount": 4200, "currency": "pln", "metadata": metadata, "status": "needs_response"}),
    )
}

fn intent(payment: &str, metadata: Value) -> Reply {
    ok(json!({"id": payment, "object": "payment_intent", "status": "succeeded", "metadata": metadata}))
}

fn mark() -> Value {
    json!({"payments_charge": "c1"})
}

async fn sent(s: &Shop, event: &Value) -> Result<WebhookOutcome, Error> {
    let body = serde_json::to_vec(event).unwrap();
    s.svc().ingest_webhook(STRIPE, &signed(&body, now()), &body).await
}

/// The rows the store keeps of the event and of its payment.
async fn kept(pool: &PgPool, event: &Value) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM store.webhook_inbox WHERE provider = $1 AND event_id = $2) \
              + (SELECT count(*) FROM store.early_reversals WHERE provider = $1 AND payment_ref = $3)",
    )
    .bind(STRIPE)
    .bind(event["id"].as_str().unwrap())
    .bind(event["data"]["object"]["payment_intent"].as_str().unwrap())
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn only_a_charge_without_an_order_brings_the_mark_itself() {
    let (_rx, p) = double().await;
    for (what, event, marked) in [
        ("a marked charge", charge_refunded("pi_1", mark()), true),
        ("no mark", charge_refunded("pi_1", json!({})), false),
        (
            "an empty mark",
            charge_refunded("pi_1", json!({"payments_charge": ""})),
            false,
        ),
        (
            "an order too",
            charge_refunded("pi_1", json!({"payments_charge": "c1", "order_id": "o1"})),
            false,
        ),
        // Stripe documents no copy of a payment's metadata to its dispute.
        ("a dispute", disputed("pi_1", mark()), false),
    ] {
        let body = serde_json::to_vec(&event).unwrap();
        let read = p.verify_webhook(&signed(&body, now()), &body).unwrap().unwrap();
        assert_eq!(read.of_payments, marked, "{what}");
    }
}

#[test]
fn a_refund_of_the_module_payments_is_not_acted_on() {
    for kind in [
        "refund.created",
        "refund.updated",
        "refund.failed",
        "charge.refund.updated",
    ] {
        let mut theirs = refund("re_1", None, "pi_1", 100, "failed");
        theirs["metadata"] = json!({"payments_refund": "r1"});
        assert_eq!(event_fact(&event(kind, theirs)), Ok(None), "{kind}");
    }
}

#[test]
fn a_page_of_the_module_payments_is_not_acted_on() {
    for kind in [
        "checkout.session.completed",
        "checkout.session.async_payment_succeeded",
        "checkout.session.expired",
    ] {
        let theirs = json!({"id": "cs_1", "object": "checkout.session", "mode": "payment", "payment_status": "paid",
                            "payment_intent": "pi_1", "amount_total": 4200, "currency": "pln", "metadata": mark()});
        assert_eq!(event_fact(&event(kind, theirs)), Ok(None), "{kind}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reversal_of_a_payment_with_the_mark_is_received_and_not_kept() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;

    let e = charge_refunded(&unique("pi_"), mark());
    assert_eq!(sent(&s, &e).await.unwrap(), WebhookOutcome::Ignored);
    assert_eq!(kept(&pool, &e).await, 0);
    assert!(rx.received().is_empty(), "the charge carries the mark itself");

    let (charge, dispute) = (unique("pi_"), unique("pi_"));
    for (payment, e) in [
        (&charge, charge_refunded(&charge, json!({}))),
        (&dispute, disputed(&dispute, json!({}))),
    ] {
        let before = rx.received().len();
        rx.reply(intent(payment, mark()));
        assert_eq!(sent(&s, &e).await.unwrap(), WebhookOutcome::Ignored);
        assert_eq!(kept(&pool, &e).await, 0);
        let seen = rx.received();
        assert_eq!(seen.len(), before + 1);
        assert_eq!(seen[before].path, format!("/v1/payment_intents/{payment}"));
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reversal_without_the_mark_or_in_doubt_is_asked_for_again() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;
    let payment = unique("pi_");
    let mut e = Value::Null;
    for (what, answer) in [
        ("no mark", intent(&payment, json!({}))),
        ("an empty mark", intent(&payment, json!({"payments_charge": ""}))),
        (
            "the mark of a refund",
            intent(&payment, json!({"payments_refund": "r1"})),
        ),
        ("an order of the store", intent(&payment, json!({"order_id": "o1"}))),
        (
            "an order and the mark",
            intent(&payment, json!({"payments_charge": "c1", "order_id": "o1"})),
        ),
        ("another payment", intent("pi_other", mark())),
        ("an outage", error(503, "api_error", None)),
        (
            "an unknown payment",
            error(404, "invalid_request_error", Some("resource_missing")),
        ),
        ("not JSON", Reply::status(200).body("<html>")),
    ] {
        for reversal in [charge_refunded(&payment, json!({})), disputed(&payment, mark())] {
            rx.reply(answer.clone());
            let refused = sent(&s, &reversal).await.unwrap_err();
            assert_eq!(refused.status, Status::Unavailable, "{what}");
            assert_eq!(kept(&pool, &reversal).await, 0, "{what}");
            e = reversal;
        }
    }
    rx.reply(intent(&payment, mark()));
    assert_eq!(
        sent(&s, &e).await.unwrap(),
        WebhookOutcome::Ignored,
        "the same event sent again is asked about again"
    );
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_the_store_holds_is_its_own_whatever_the_mark() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;
    for (refund, state) in [(true, OrderState::Refunded), (false, OrderState::Chargeback)] {
        let (o, fact) = paid_by(&s, STRIPE).await;
        let e = if refund {
            charge_refunded(&fact.payment_ref, mark())
        } else {
            disputed(&fact.payment_ref, mark())
        };
        assert_eq!(sent(&s, &e).await.unwrap(), WebhookOutcome::Applied);
        assert_eq!(order(s.svc(), &o.id).await.state, state);
        done_with(&pool, &o.id).await;
    }
    assert!(rx.received().is_empty(), "the store's own payment asks nothing");
    forget(&pool).await;
}
