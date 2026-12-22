//! What becomes of a payment Stripe reports as wholly returned after partial refunds it had accepted failed.

use outbound::testing::{HttpsReceiver, Reply};
use serde_json::{json, Value};
use sqlx::PgPool;
use storeapi::{Order, OrderState};
use testdb::test_pool;

use super::refund_tests::{deliver, error, event, failed, intent, page, refund, stripe_shop};
use super::tests::ok;
use super::STRIPE;
use crate::delivery::tests::{forget, CURRENCY};
use crate::order_delivery::tests::{Shop, PRICE, UNIT};
use crate::order_tests::order;
use crate::partial_refund_tests::{ask, asked, done_with, state_of};
use crate::partial_refund_worker_tests::{flagged, paid_by, run};
use crate::partial_refunds::PartialRefund;
use crate::payment_tests::job_state;
use crate::payments::PaymentProvider;
use crate::refunds::MAX_JOB_ATTEMPTS;
use crate::returned_payments_tests::{look, refunded_events, returned, still_paid};
use crate::tests::DB_LOCK;
use crate::WebhookOutcome;

const WHOLE: i64 = UNIT + PRICE;

fn charge_refunded(payment: &str) -> Value {
    event(
        "charge.refunded",
        json!({"id": "ch_1", "object": "charge", "refunded": true, "amount_refunded": WHOLE, "payment_intent": payment,
               "currency": CURRENCY.to_ascii_lowercase(), "metadata": {}}),
    )
}

/// The payment as `status()` reads it.
fn payment_read(payment: &str, refunded: bool) -> Reply {
    ok(json!({
        "id": payment, "object": "payment_intent", "currency": CURRENCY.to_ascii_lowercase(), "status": "succeeded",
        "amount_received": WHOLE, "latest_charge": {"id": "ch_1", "disputed": false, "refunded": refunded}
    }))
}

/// Asks for a partial refund and has Stripe make it; the refund as Stripe holds it.
async fn made(
    s: &Shop,
    rx: &HttpsReceiver,
    pool: &PgPool,
    o: &Order,
    pay: &str,
    (id, lines, delivery): (&str, i64, i64),
) -> (PartialRefund, Value) {
    let pieces: &[(i32, i64)] = if lines > 0 { &[(0, 1)] } else { &[] };
    let part = asked(s, &ask(o, pieces, lines, delivery)).await;
    let held = refund(id, Some(&part.id), pay, lines + delivery, "succeeded");
    rx.reply(intent(pay));
    rx.reply(ok(held.clone()));
    run(s, pool, &o.id).await;
    assert_eq!(state_of(pool, &part).await, "done");
    (part, held)
}

async fn run_jobs(s: &Shop, pool: &PgPool, order_id: &str) {
    sqlx::query("UPDATE store.payment_jobs SET next_attempt_at = now() - interval '1 hour' WHERE order_id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .unwrap();
    s.svc().drain_payment_jobs(1_000).await.unwrap();
}

async fn refunded_once(s: &Shop, pool: &PgPool, order_id: &str) {
    assert_eq!(order(s.svc(), order_id).await.state, OrderState::Refunded);
    assert_eq!(refunded_events(pool, order_id).await, 1);
    assert!(!flagged(s, order_id).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn parts_that_all_failed_leave_the_order_as_it_was() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;
    for case in [
        "failures first",
        "report first",
        "report between",
        "looked up before the failures",
    ] {
        let (o, fact) = paid_by(&s, STRIPE).await;
        let pay = fact.payment_ref.as_str();
        let (first, a) = made(&s, &rx, &pool, &o, pay, ("re_1", UNIT, 0)).await;
        let (second, b) = made(&s, &rx, &pool, &o, pay, ("re_2", 0, PRICE)).await;
        let report = charge_refunded(pay);
        let failures = [
            event("refund.failed", failed(a.clone())),
            event("refund.failed", failed(b.clone())),
        ];
        let events = match case {
            "failures first" => [&failures[0], &failures[1], &report],
            "report between" => [&failures[0], &report, &failures[1]],
            _ => [&report, &failures[0], &failures[1]],
        };
        for (at, e) in events.into_iter().enumerate() {
            assert_eq!(deliver(&s, e).await, WebhookOutcome::Applied, "{case}");
            still_paid(&s, &pool, &o.id).await;
            if at == 0 && case == "looked up before the failures" {
                rx.reply(page(&[a.clone(), b.clone()], false));
                look(&s, &pool, &o.id).await;
                assert!(!flagged(&s, &o.id).await);
            }
        }
        if case != "looked up before the failures" {
            assert_eq!(returned(&pool, &o.id).await, Some(("open".into(), 0)), "{case}");
            rx.reply(page(&[failed(b), failed(a)], false));
            look(&s, &pool, &o.id).await;
        }
        assert_eq!(returned(&pool, &o.id).await, Some(("settled".into(), 0)), "{case}");
        for part in [&first, &second] {
            assert_eq!(state_of(&pool, part).await, "failed", "{case}");
        }
        still_paid(&s, &pool, &o.id).await;
        assert!(flagged(&s, &o.id).await, "the failed refunds are shown");
        asked(&s, &ask(&o, &[(0, 1)], UNIT, PRICE)).await;
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_return_outside_our_refunds_is_shown_until_the_operator_refunds_the_order() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;
    for failure_first in [true, false] {
        let (o, fact) = paid_by(&s, STRIPE).await;
        let pay = fact.payment_ref.as_str();
        let (part, held) = made(&s, &rx, &pool, &o, pay, ("re_1", UNIT, 0)).await;
        let failure = event("refund.failed", failed(held.clone()));
        let report = charge_refunded(pay);
        let list = [refund("re_2", None, pay, WHOLE, "succeeded"), failed(held)];
        if failure_first {
            deliver(&s, &failure).await;
        }
        deliver(&s, &report).await;
        still_paid(&s, &pool, &o.id).await;
        rx.reply(page(&list, false));
        look(&s, &pool, &o.id).await;
        if !failure_first {
            deliver(&s, &failure).await;
        }
        assert_eq!(state_of(&pool, &part).await, "failed");
        assert_eq!(returned(&pool, &o.id).await, Some(("settled".into(), WHOLE)));
        assert!(flagged(&s, &o.id).await);
        still_paid(&s, &pool, &o.id).await;

        s.svc().request_refund(&o.id).await.unwrap();
        rx.reply(payment_read(pay, true));
        run_jobs(&s, &pool, &o.id).await;
        assert_eq!(job_state(&pool, "refund", &o.id).await.as_deref(), Some("pending"));
        assert_eq!(order(s.svc(), &o.id).await.state, OrderState::Paid);
        rx.reply(page(&list, false));
        look(&s, &pool, &o.id).await;
        refunded_once(&s, &pool, &o.id).await;
        rx.reply(payment_read(pay, true));
        run_jobs(&s, &pool, &o.id).await;
        assert_eq!(job_state(&pool, "refund", &o.id).await.as_deref(), Some("done"));
        refunded_once(&s, &pool, &o.id).await;
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_refund_asked_for_after_a_failed_part_refunds_the_order_once() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;
    for event_first in [true, false] {
        let (o, fact) = paid_by(&s, STRIPE).await;
        let pay = fact.payment_ref.as_str();
        let (_, held) = made(&s, &rx, &pool, &o, pay, ("re_1", UNIT, 0)).await;
        deliver(&s, &event("refund.failed", failed(held.clone()))).await;
        s.svc().request_refund(&o.id).await.unwrap();
        let whole = refund("re_2", None, pay, WHOLE, "succeeded");
        rx.reply(payment_read(pay, false));
        rx.reply(intent(pay));
        rx.reply(ok(whole.clone()));
        // The answer after the request is lost when the event is to come first.
        rx.reply(if event_first {
            error(503, "api_error", None)
        } else {
            payment_read(pay, true)
        });
        run_jobs(&s, &pool, &o.id).await;
        if event_first {
            deliver(&s, &charge_refunded(pay)).await;
        }
        assert_eq!(refunded_events(&pool, &o.id).await, 0);
        rx.reply(page(&[whole, failed(held)], false));
        look(&s, &pool, &o.id).await;
        refunded_once(&s, &pool, &o.id).await;
        if !event_first {
            deliver(&s, &charge_refunded(pay)).await;
        }
        rx.reply(payment_read(pay, true));
        run_jobs(&s, &pool, &o.id).await;
        assert_eq!(job_state(&pool, "refund", &o.id).await.as_deref(), Some("done"));
        refunded_once(&s, &pool, &o.id).await;
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_refund_stripe_only_seems_to_have_made_ends_with_the_operator() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;
    let (o, fact) = paid_by(&s, STRIPE).await;
    let pay = fact.payment_ref.as_str();
    let (_, held) = made(&s, &rx, &pool, &o, pay, ("re_1", UNIT, PRICE)).await;
    deliver(&s, &event("refund.failed", failed(held.clone()))).await;
    s.svc().request_refund(&o.id).await.unwrap();
    for _ in 0..MAX_JOB_ATTEMPTS {
        assert_eq!(job_state(&pool, "refund", &o.id).await.as_deref(), Some("pending"));
        rx.reply(payment_read(pay, true));
        run_jobs(&s, &pool, &o.id).await;
        rx.reply(page(&[failed(held.clone())], false));
        look(&s, &pool, &o.id).await;
        assert_eq!(order(s.svc(), &o.id).await.state, OrderState::Paid);
    }
    assert_eq!(job_state(&pool, "refund", &o.id).await.as_deref(), Some("parked"));
    assert!(flagged(&s, &o.id).await);
    assert_eq!(refunded_events(&pool, &o.id).await, 0);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_part_that_turns_out_made_counts_again_and_is_shown() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, p) = stripe_shop(&pool).await;
    for case in ["failure first", "report first", "failed after the lookup"] {
        let (o, fact) = paid_by(&s, STRIPE).await;
        let pay = fact.payment_ref.as_str();
        let (part, held) = made(&s, &rx, &pool, &o, pay, ("re_1", UNIT, PRICE)).await;
        let failure = event("refund.failed", failed(held.clone()));
        let report = charge_refunded(pay);
        rx.reply(page(std::slice::from_ref(&held), false));
        if case == "failed after the lookup" {
            deliver(&s, &report).await;
            let claimed = s.svc().claim_returned_payment().await.unwrap().unwrap();
            assert_eq!(claimed.order_id, o.id);
            let list = p.list_refunds(pay).await.unwrap();
            deliver(&s, &failure).await;
            s.svc().record_returned_payment(&claimed, Ok(list)).await.unwrap();
            assert_eq!(
                state_of(&pool, &part).await,
                "failed",
                "the list is older than the failure"
            );
        } else {
            let (one, two) = if case == "failure first" {
                (&failure, &report)
            } else {
                (&report, &failure)
            };
            deliver(&s, one).await;
            deliver(&s, two).await;
            assert_eq!(state_of(&pool, &part).await, "failed");
            look(&s, &pool, &o.id).await;
            assert_eq!(state_of(&pool, &part).await, "parked", "{case}");
        }
        assert_eq!(returned(&pool, &o.id).await, Some(("settled".into(), 0)), "{case}");
        assert!(flagged(&s, &o.id).await, "{case}");
        still_paid(&s, &pool, &o.id).await;
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_refund_beside_a_part_stripe_refused_keeps_its_path() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;
    for refused_first in [true, false] {
        let (o, fact) = paid_by(&s, STRIPE).await;
        let pay = fact.payment_ref.as_str();
        let part = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
        if !refused_first {
            // The refund was asked for when the report came, so a lookup decides and the operator is shown.
            deliver(&s, &charge_refunded(pay)).await;
        }
        rx.reply(intent(pay));
        rx.reply(error(400, "invalid_request_error", Some("charge_already_refunded")));
        run(&s, &pool, &o.id).await;
        assert_eq!(state_of(&pool, &part).await, "failed");
        if refused_first {
            deliver(&s, &charge_refunded(pay)).await;
            assert_eq!(returned(&pool, &o.id).await, None);
            refunded_once(&s, &pool, &o.id).await;
        } else {
            rx.reply(page(&[refund("re_2", None, pay, WHOLE, "succeeded")], false));
            look(&s, &pool, &o.id).await;
            assert_eq!(returned(&pool, &o.id).await, Some(("settled".into(), WHOLE)));
            assert!(flagged(&s, &o.id).await);
            still_paid(&s, &pool, &o.id).await;
        }
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_our_own_ids_must_be_unique_in_a_lookup() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, rx, _) = stripe_shop(&pool).await;
    let (o, fact) = paid_by(&s, STRIPE).await;
    let pay = fact.payment_ref.as_str();
    let (part, held) = made(&s, &rx, &pool, &o, pay, ("re_1", UNIT, 0)).await;
    deliver(&s, &charge_refunded(pay)).await;

    let mut twin = held.clone();
    twin["id"] = json!("re_2");
    rx.reply(page(&[held.clone(), twin.clone()], false));
    look(&s, &pool, &o.id).await;
    assert_eq!(
        returned(&pool, &o.id).await,
        Some(("open".into(), 0)),
        "the money moved twice"
    );

    let foreign = |id: &str| refund(id, Some("theirs"), pay, 1, "succeeded");
    rx.reply(page(&[held, failed(twin), foreign("re_3"), foreign("re_4")], false));
    look(&s, &pool, &o.id).await;
    assert_eq!(returned(&pool, &o.id).await, Some(("settled".into(), 2)));
    assert_eq!(
        state_of(&pool, &part).await,
        "done",
        "the refund that stands speaks for its id"
    );
    still_paid(&s, &pool, &o.id).await;
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_foreign_refund_without_a_payment_is_taken_and_ignored() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let (s, _, _) = stripe_shop(&pool).await;
    let mut foreign = refund("re_1", Some("theirs"), "pi_1", 1, "succeeded");
    foreign["payment_intent"] = Value::Null;
    assert_eq!(
        deliver(&s, &event("refund.created", foreign)).await,
        WebhookOutcome::Ignored
    );
    forget(&pool).await;
}
