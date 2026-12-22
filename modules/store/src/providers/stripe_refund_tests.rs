//! Partial refunds at Stripe, over recorded shapes and a local HTTPS double.

use std::sync::Arc;

use outbound::testing::{HttpsReceiver, Received, Reply};
use serde_json::{json, Value};
use sqlx::PgPool;
use testdb::test_pool;

use super::tests::{double, now, ok, pair, pairs, signed};
use super::{event_fact, StripeProvider, STRIPE};
use crate::delivery::tests::{forget, CURRENCY};
use crate::order_delivery::tests::{shop, Shop, PRICE, UNIT};
use crate::partial_refund_tests::{ask, asked, done_with, state_of};
use crate::partial_refund_worker_tests::{age, flagged, last_error, paid_by, run};
use crate::payments::{
    PartRefusal, PaymentProvider, ProviderError, ProviderFact, ProviderRefund, RefundQuery, RefundRequest,
    RefundStanding,
};
use crate::returned_payments_tests::{look, returned, still_paid};
use crate::tests::{unique, DB_LOCK};
use crate::WebhookOutcome;

const STATUSES: [(&str, Option<RefundStanding>); 5] = [
    ("pending", Some(RefundStanding::Pending)),
    ("requires_action", Some(RefundStanding::Pending)),
    ("succeeded", Some(RefundStanding::Made)),
    ("failed", None),
    ("canceled", None),
];

/// A refund as Stripe answers it; `ours` is the store's id in its metadata.
pub(super) fn refund(id: &str, ours: Option<&str>, payment: &str, amount: i64, status: &str) -> Value {
    let metadata = match ours {
        Some(ours) => json!({"order_id": "o1", "refund_id": ours}),
        None => json!({}),
    };
    json!({
        "id": id, "object": "refund", "amount": amount, "charge": "ch_1", "currency": CURRENCY.to_ascii_lowercase(),
        "metadata": metadata, "payment_intent": payment, "reason": null, "status": status
    })
}

pub(super) fn failed(mut refund: Value) -> Value {
    refund["status"] = json!("failed");
    refund["failure_reason"] = json!("lost_or_stolen_card");
    refund
}

pub(super) fn page(refunds: &[Value], has_more: bool) -> Reply {
    ok(json!({"object": "list", "url": "/v1/refunds", "has_more": has_more, "data": refunds}))
}

pub(super) fn intent(payment: &str) -> Reply {
    ok(
        json!({"id": payment, "object": "payment_intent", "currency": CURRENCY.to_ascii_lowercase(), "status": "succeeded"}),
    )
}

pub(super) fn error(status: u16, kind: &str, code: Option<&str>) -> Reply {
    Reply::status(status).body(json!({"error": {"type": kind, "code": code, "message": "no"}}).to_string())
}

fn part() -> RefundRequest {
    RefundRequest {
        order_id: "o1".into(),
        payment_ref: "pi_1".into(),
        amount: 100,
        currency: CURRENCY.into(),
        idempotency_key: "r1".into(),
    }
}

fn query() -> RefundQuery {
    RefundQuery {
        refund_id: "r1".into(),
        payment_ref: "pi_1".into(),
    }
}

fn posts(rx: &HttpsReceiver) -> Vec<Received> {
    rx.received().into_iter().filter(|r| r.method == "POST").collect()
}

pub(super) fn event(kind: &str, object: Value) -> Value {
    json!({"id": unique("evt_"), "type": kind, "data": {"object": object}})
}

#[tokio::test]
async fn a_partial_refund_carries_our_id_as_its_key_and_in_its_metadata() {
    let (rx, p) = double().await;
    rx.reply(intent("pi_1"));
    rx.reply(ok(refund("re_1", Some("r1"), "pi_1", 100, "succeeded")));
    let held = ProviderRefund {
        refund_id: Some("r1".into()),
        provider_ref: "re_1".into(),
        payment_ref: "pi_1".into(),
        amount: 100,
        currency: CURRENCY.into(),
        standing: RefundStanding::Made,
    };
    assert_eq!(p.refund_part(&part()).await, Ok(held));
    let sent = &posts(&rx)[0];
    assert_eq!(sent.path, "/v1/refunds");
    assert_eq!(sent.header("idempotency-key"), Some("r1"));
    let mut body = pairs(&sent.body);
    body.sort();
    let mut want = vec![
        pair("payment_intent", "pi_1"),
        pair("amount", "100"),
        pair("metadata[order_id]", "o1"),
        pair("metadata[refund_id]", "r1"),
    ];
    want.sort();
    assert_eq!(body, want);
}

#[tokio::test]
async fn each_refund_status_has_one_answer() {
    let (rx, p) = double().await;
    for (status, standing) in STATUSES {
        let answered = refund("re_1", Some("r1"), "pi_1", 100, status);
        rx.reply(intent("pi_1"));
        rx.reply(ok(answered.clone()));
        rx.reply(page(std::slice::from_ref(&answered), false));
        let asked = p.refund_part(&part()).await.unwrap();
        let found = p.find_refund(&query()).await.unwrap().unwrap();
        assert_eq!(asked, found, "{status}");
        match standing {
            Some(standing) => assert_eq!(asked.standing, standing, "{status}"),
            None => assert_eq!(
                asked.standing,
                RefundStanding::Failed(format!("stripe: the refund is {status}"))
            ),
        }
    }
    for status in [json!("reversed"), Value::Null] {
        let mut answered = refund("re_1", Some("r1"), "pi_1", 100, "");
        answered["status"] = status;
        rx.reply(intent("pi_1"));
        rx.reply(ok(answered.clone()));
        rx.reply(page(&[answered], false));
        assert!(matches!(p.refund_part(&part()).await, Err(PartRefusal::Unclear(_))));
        assert!(p.find_refund(&query()).await.is_err());
    }
}

#[tokio::test]
async fn only_a_request_stripe_calls_invalid_is_refused() {
    let (rx, p) = double().await;
    let invalid = "invalid_request_error";
    for (reply, refused) in [
        (error(400, invalid, Some("charge_already_refunded")), true),
        // An amount above what is left has no code.
        (error(400, invalid, None), true),
        (error(400, invalid, Some("charge_disputed")), true),
        (error(402, invalid, None), true),
        (error(404, invalid, Some("resource_missing")), true),
        (error(400, "idempotency_error", None), false),
        (error(409, "idempotency_error", Some("idempotency_key_in_use")), false),
        (error(409, invalid, Some("idempotency_key_in_use")), false),
        (error(400, invalid, Some("idempotency_key_in_use")), false),
        (error(400, invalid, Some("lock_timeout")), false),
        (error(429, invalid, Some("lock_timeout")), false),
        (error(429, invalid, Some("rate_limit")), false),
        (error(401, invalid, None), false),
        (error(403, invalid, None), false),
        (error(402, "api_error", None), false),
        (error(424, "api_error", None), false),
        (error(500, "api_error", None), false),
        (error(500, invalid, None), false),
        (Reply::status(302), false),
        (Reply::status(400).body("<html>bad request</html>"), false),
        (Reply::status(400), false),
        (Reply::status(200).body("not json"), false),
        (ok(json!({"object": "refund"})), false),
        (ok(refund("re_9", Some("r9"), "pi_1", 100, "succeeded")), false),
    ] {
        let case = format!("{reply:?}");
        rx.reply(intent("pi_1"));
        rx.reply(reply);
        let answer = p.refund_part(&part()).await;
        assert_eq!(matches!(answer, Err(PartRefusal::Refused(_))), refused, "{case}");
        assert_eq!(matches!(answer, Err(PartRefusal::Unclear(_))), !refused, "{case}");
    }
}

#[tokio::test]
async fn an_answer_that_breaks_off_after_the_request_is_unclear() {
    let (rx, p) = double().await;
    rx.reply(intent("pi_1"));
    rx.reply(Reply::status(400).body(vec![b' '; super::MAX_BODY_BYTES + 1]));
    assert!(matches!(p.refund_part(&part()).await, Err(PartRefusal::Unclear(_))));
    assert_eq!(posts(&rx).len(), 1);
}

#[tokio::test]
async fn nothing_is_sent_while_the_payment_is_unknown_or_in_another_currency() {
    let (rx, p) = double().await;
    rx.reply(ok(json!({"id": "pi_1", "currency": "eur"})));
    assert!(matches!(p.refund_part(&part()).await, Err(PartRefusal::Refused(_))));
    rx.reply(error(404, "invalid_request_error", Some("resource_missing")));
    assert!(matches!(p.refund_part(&part()).await, Err(PartRefusal::Refused(_))));
    for outage in [error(503, "api_error", None), ok(json!({"id": "pi_1"}))] {
        rx.reply(outage);
        assert!(matches!(p.refund_part(&part()).await, Err(PartRefusal::Unclear(_))));
    }
    assert!(posts(&rx).is_empty());
}

#[tokio::test]
async fn the_list_of_a_payment_is_whole_and_holds_refunds_without_our_id() {
    let (rx, p) = double().await;
    let other = refund("re_3", None, "pi_1", 5, "succeeded");
    let ours = refund("re_2", Some("r1"), "pi_1", 100, "pending");
    rx.reply(page(std::slice::from_ref(&other), true));
    rx.reply(page(std::slice::from_ref(&ours), false));
    let ids: Vec<Option<String>> = p
        .list_refunds("pi_1")
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.refund_id)
        .collect();
    assert_eq!(ids, [None, Some("r1".into())]);
    let seen = rx.received();
    assert!(
        seen[0].path.contains(&pair("payment_intent", "pi_1")),
        "{}",
        seen[0].path
    );
    assert!(!seen[0].path.contains("starting_after"), "{}", seen[0].path);
    assert!(
        seen[1].path.contains(&pair("starting_after", "re_3")),
        "{}",
        seen[1].path
    );

    rx.reply(page(std::slice::from_ref(&other), true));
    rx.reply(page(&[ours], false));
    assert_eq!(p.find_refund(&query()).await.unwrap().unwrap().provider_ref, "re_2");
}

#[tokio::test]
async fn none_is_found_only_in_a_whole_list_of_a_known_payment() {
    let (rx, p) = double().await;
    let other = refund("re_3", None, "pi_1", 5, "succeeded");
    rx.reply(page(std::slice::from_ref(&other), false));
    assert_eq!(p.find_refund(&query()).await, Ok(None));
    rx.reply(page(&[], false));
    rx.reply(intent("pi_1"));
    assert_eq!(p.find_refund(&query()).await, Ok(None));

    let mut bare = other.clone();
    bare.as_object_mut().unwrap().remove("metadata");
    for replies in [
        vec![
            page(&[], false),
            error(404, "invalid_request_error", Some("resource_missing")),
        ],
        vec![page(&[], false), intent("pi_2")],
        vec![page(&[], true)],
        vec![page(std::slice::from_ref(&other), true), error(500, "api_error", None)],
        vec![ok(json!({"data": [other]}))],
        vec![ok(json!({"has_more": false}))],
        vec![page(&[bare], false)],
        vec![error(404, "invalid_request_error", Some("resource_missing"))],
        vec![Reply::status(200)],
    ] {
        let case = format!("{replies:?}");
        let calls = rx.received().len() + replies.len();
        for reply in replies {
            rx.reply(reply);
        }
        assert!(p.find_refund(&query()).await.is_err(), "{case}");
        assert_eq!(rx.received().len(), calls, "{case}");
    }
}

#[tokio::test]
async fn two_standing_refunds_under_one_id_are_unclear() {
    let (rx, p) = double().await;
    let first = refund("re_1", Some("r1"), "pi_1", 100, "succeeded");
    let second = refund("re_2", Some("r1"), "pi_1", 100, "pending");
    rx.reply(page(&[second.clone(), first.clone()], false));
    assert!(matches!(
        p.find_refund(&query()).await,
        Err(ProviderError::Unavailable(_))
    ));
    rx.reply(page(&[failed(second), first], false));
    assert_eq!(p.find_refund(&query()).await.unwrap().unwrap().provider_ref, "re_1");
}

#[test]
fn a_refund_event_with_our_id_is_a_refund_fact() {
    for kind in [
        "refund.created",
        "refund.updated",
        "refund.failed",
        "charge.refund.updated",
    ] {
        let ours = failed(refund("re_1", Some("r1"), "pi_1", 100, "succeeded"));
        let Ok(Some(ProviderFact::Refund(r))) = event_fact(&event(kind, ours)) else {
            panic!("{kind} is a refund's fact");
        };
        assert_eq!(
            (r.refund_id.as_deref(), r.provider_ref.as_str(), r.amount),
            (Some("r1"), "re_1", 100)
        );
        assert_eq!(
            r.standing,
            RefundStanding::Failed("stripe: the refund is failed: lost_or_stolen_card".into())
        );
        let unknown = refund("re_1", Some("r1"), "pi_1", 100, "reversed");
        assert!(event_fact(&event(kind, unknown)).is_err(), "{kind}");
        // The store refunds by a payment, so a refund without one is foreign whatever its metadata says.
        let mut no_payment = refund("re_1", Some("r1"), "pi_1", 100, "succeeded");
        no_payment["payment_intent"] = Value::Null;
        assert_eq!(event_fact(&event(kind, no_payment)), Ok(None), "{kind}");
        // The store's refund of a whole payment names its order only.
        let mut whole = refund("re_1", None, "pi_1", 100, "failed");
        whole["metadata"] = json!({"order_id": "o1"});
        assert_eq!(event_fact(&event(kind, whole)), Ok(None), "{kind}");
    }
}

pub(super) async fn stripe_shop(pool: &PgPool) -> (Shop, HttpsReceiver, Arc<StripeProvider>) {
    let s = shop(pool).await;
    let (rx, p) = double().await;
    let p = Arc::new(p);
    s.svc().add_provider(p.clone()).unwrap();
    (s, rx, p)
}

pub(super) async fn deliver(s: &Shop, event: &Value) -> WebhookOutcome {
    let body = serde_json::to_vec(event).unwrap();
    s.svc()
        .ingest_webhook(STRIPE, &signed(&body, now()), &body)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_whose_answer_was_lost_is_found_and_never_sent_again() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;
    let (o, fact) = paid_by(&s, STRIPE).await;
    let part = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    rx.reply(intent(&fact.payment_ref));
    rx.reply(error(500, "api_error", None));
    run(&s, &pool, &o.id).await;
    assert_eq!(state_of(&pool, &part).await, "sent");

    // Stripe may have forgotten the key by now: a second request would move the money again.
    age(&pool, &part).await;
    rx.reply(page(&[refund("re_9", None, &fact.payment_ref, 1, "succeeded")], true));
    rx.reply(page(
        &[refund("re_1", Some(&part.id), &fact.payment_ref, UNIT, "succeeded")],
        false,
    ));
    run(&s, &pool, &o.id).await;
    assert_eq!(state_of(&pool, &part).await, "done");
    assert_eq!(posts(&rx).len(), 1);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_stripe_surely_has_not_is_sent_again_under_the_same_id() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;
    let (o, fact) = paid_by(&s, STRIPE).await;
    let part = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    rx.reply(intent(&fact.payment_ref));
    rx.reply(error(409, "idempotency_error", Some("idempotency_key_in_use")));
    run(&s, &pool, &o.id).await;
    rx.reply(error(503, "api_error", None));
    run(&s, &pool, &o.id).await;
    assert_eq!(posts(&rx).len(), 1, "an unclear lookup sends nothing");

    rx.reply(page(&[], false));
    rx.reply(intent(&fact.payment_ref));
    rx.reply(intent(&fact.payment_ref));
    rx.reply(ok(refund("re_1", Some(&part.id), &fact.payment_ref, UNIT, "succeeded")));
    run(&s, &pool, &o.id).await;
    assert_eq!(state_of(&pool, &part).await, "done");
    let sent = posts(&rx);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].body, sent[1].body);
    for request in &sent {
        assert_eq!(request.header("idempotency-key"), Some(part.id.as_str()));
    }
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_of_the_first_request_fails_the_refund_with_its_reason() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;
    let (o, fact) = paid_by(&s, STRIPE).await;
    let part = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    rx.reply(intent(&fact.payment_ref));
    rx.reply(error(400, "invalid_request_error", Some("charge_already_refunded")));
    run(&s, &pool, &o.id).await;
    assert_eq!(state_of(&pool, &part).await, "failed");
    assert!(last_error(&pool, &part).await.contains("charge_already_refunded"));
    assert!(flagged(&s, &o.id).await);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_refund_follows_its_events_also_to_a_late_failure() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;
    for (made_first, failure) in [(false, "refund.failed"), (true, "charge.refund.updated")] {
        let (o, fact) = paid_by(&s, STRIPE).await;
        let part = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
        let held = |status: &str| refund("re_1", Some(&part.id), &fact.payment_ref, UNIT, status);
        rx.reply(intent(&fact.payment_ref));
        rx.reply(ok(held("pending")));
        run(&s, &pool, &o.id).await;
        assert_eq!(state_of(&pool, &part).await, "sent");
        let created = event("refund.created", held("pending"));
        assert_eq!(deliver(&s, &created).await, WebhookOutcome::Applied);
        assert_eq!(state_of(&pool, &part).await, "sent");
        if made_first {
            deliver(&s, &event("refund.updated", held("succeeded"))).await;
            assert_eq!(state_of(&pool, &part).await, "done");
        }
        deliver(&s, &event(failure, failed(held("pending")))).await;
        assert_eq!(state_of(&pool, &part).await, "failed", "{failure}");
        assert!(last_error(&pool, &part).await.contains("lost_or_stolen_card"));
        assert!(flagged(&s, &o.id).await);
        deliver(&s, &event("refund.updated", held("succeeded"))).await;
        assert_eq!(state_of(&pool, &part).await, "failed", "an older event comes late");
        asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn parts_that_add_up_to_the_whole_leave_the_order_paid() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;
    for outside in [0, PRICE] {
        let (o, fact) = paid_by(&s, STRIPE).await;
        let part = asked(&s, &ask(&o, &[(0, 1)], UNIT, PRICE - outside)).await;
        let pay = fact.payment_ref.as_str();
        let ours = refund("re_1", Some(&part.id), pay, UNIT + PRICE - outside, "succeeded");
        rx.reply(intent(pay));
        rx.reply(ok(ours.clone()));
        run(&s, &pool, &o.id).await;
        assert_eq!(state_of(&pool, &part).await, "done");

        let charge = |whole: bool| {
            event(
                "charge.refunded",
                json!({"id": "ch_1", "object": "charge", "refunded": whole, "amount_refunded": UNIT,
                       "payment_intent": pay, "currency": CURRENCY.to_ascii_lowercase(), "metadata": {}}),
            )
        };
        assert_eq!(deliver(&s, &charge(false)).await, WebhookOutcome::Ignored);
        assert_eq!(returned(&pool, &o.id).await, None);
        assert_eq!(deliver(&s, &charge(true)).await, WebhookOutcome::Applied);
        still_paid(&s, &pool, &o.id).await;
        let mut all = vec![ours];
        if outside > 0 {
            all.insert(0, refund("re_2", None, pay, outside, "succeeded"));
        }
        rx.reply(page(&all, false));
        look(&s, &pool, &o.id).await;
        assert_eq!(returned(&pool, &o.id).await, Some(("settled".into(), outside)));
        assert_eq!(flagged(&s, &o.id).await, outside > 0);
        still_paid(&s, &pool, &o.id).await;
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}
