use std::sync::Arc;

use sqlx::PgPool;
use storeapi::OrderState;
use testdb::test_pool;

use crate::delivery::tests::forget;
use crate::order_delivery::tests::{shop, Shop, PRICE, UNIT};
use crate::order_tests::order;
use crate::partial_refund_tests::{ask, asked, done_with, state_of, TOTAL};
use crate::partial_refund_worker_tests::{deliver_events, flagged, paid_at_fake, run, Withheld};
use crate::payment_tests::{fake, job_state};
use crate::payments::{PaymentProvider, PaymentStatus, StatusQuery};
use crate::refunds::MAX_JOB_ATTEMPTS;
use crate::tests::DB_LOCK;
use crate::{RefundAnswers, ReversalOutcome, VerifiedPayment, VerifiedReversal};

pub(crate) async fn refunded_events(pool: &PgPool, order_id: &str) -> i64 {
    asyncevents::testing::events_count(pool, "store.order_refunded", "order_id", order_id)
        .await
        .unwrap()
}

/// The lookup of the order's payment: its state and the money returned outside the store.
pub(crate) async fn returned(pool: &PgPool, order_id: &str) -> Option<(String, i64)> {
    sqlx::query_as("SELECT state, outside_amount FROM store.returned_payments WHERE order_id = $1")
        .bind(order_id)
        .fetch_optional(pool)
        .await
        .unwrap()
}

pub(crate) async fn look(s: &Shop, pool: &PgPool, order_id: &str) {
    sqlx::query("UPDATE store.returned_payments SET next_attempt_at = now() - interval '1 hour' WHERE order_id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .unwrap();
    s.svc().drain_returned_payments(1_000).await.unwrap();
}

async fn reversed(f: &crate::FakeProvider, fact: &VerifiedPayment) -> VerifiedReversal {
    let query = StatusQuery {
        order_id: fact.order_id.clone(),
        payment_ref: Some(fact.payment_ref.clone()),
    };
    let PaymentStatus::Reversed(r) = f.status(&query).await.unwrap() else {
        panic!("the provider reports the whole payment as returned");
    };
    r
}

pub(crate) async fn still_paid(s: &Shop, pool: &PgPool, order_id: &str) {
    assert_eq!(order(s.svc(), order_id).await.state, OrderState::Paid);
    assert_eq!(refunded_events(pool, order_id).await, 0);
    assert_eq!(job_state(pool, "refund", order_id).await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn parts_that_add_up_to_the_whole_never_run_the_whole_refund() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    for case in ["event before the record", "event after the record", "slow"] {
        let (o, fact) = paid_at_fake(&s, &f).await;
        let withheld = Arc::new(Withheld::default());
        if case == "event after the record" {
            f.set_sink(withheld.clone());
        } else {
            deliver_events(&s, &f);
        }
        if case == "slow" {
            f.answer_refunds(RefundAnswers::Slow);
        }
        let first = asked(&s, &ask(&o, &[(0, 2)], 2 * UNIT, 0)).await;
        let second = asked(&s, &ask(&o, &[(1, 1)], UNIT, PRICE)).await;
        run(&s, &pool, &o.id).await;
        withheld.release(&s).await;
        still_paid(&s, &pool, &o.id).await;
        assert_eq!(returned(&pool, &o.id).await, Some(("open".into(), 0)), "{case}");
        let outcome = s.svc().apply_reversal(&reversed(&f, &fact).await).await.unwrap();
        assert_eq!(outcome, ReversalOutcome::InParts, "a status lookup says the same");
        look(&s, &pool, &o.id).await;
        if case == "slow" {
            assert_eq!(state_of(&pool, &first).await, "sent");
            f.confirm_refund(&first.id).await.unwrap();
            f.confirm_refund(&second.id).await.unwrap();
            f.answer_refunds(RefundAnswers::Prompt);
        }
        for part in [&first, &second] {
            assert_eq!(state_of(&pool, part).await, "done", "{case}");
        }
        assert_eq!(returned(&pool, &o.id).await, Some(("settled".into(), 0)), "{case}");
        assert!(!flagged(&s, &o.id).await, "{case}");
        still_paid(&s, &pool, &o.id).await;
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn money_returned_outside_our_refunds_is_shown_and_moves_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    deliver_events(&s, &f);
    for sent in [true, false] {
        let (o, fact) = paid_at_fake(&s, &f).await;
        let part = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
        let outside = if sent {
            run(&s, &pool, &o.id).await;
            TOTAL - UNIT
        } else {
            TOTAL
        };
        f.refund_outside(&fact.payment_ref, outside, &fact.currency)
            .await
            .unwrap();
        still_paid(&s, &pool, &o.id).await;
        look(&s, &pool, &o.id).await;
        assert_eq!(returned(&pool, &o.id).await, Some(("settled".into(), outside)));
        assert!(flagged(&s, &o.id).await);
        run(&s, &pool, &o.id).await;
        assert_eq!(state_of(&pool, &part).await, if sent { "done" } else { "failed" });
        assert!(flagged(&s, &o.id).await);
        still_paid(&s, &pool, &o.id).await;
        if !sent {
            s.svc().request_refund(&o.id).await.unwrap();
            s.svc().drain_payment_jobs(1_000).await.unwrap();
            assert_eq!(order(s.svc(), &o.id).await.state, OrderState::Refunded);
            assert!(!flagged(&s, &o.id).await, "the operator settled it as a whole refund");
        }
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lookup_that_keeps_failing_is_shown_and_goes_on() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    deliver_events(&s, &f);
    let (o, _) = paid_at_fake(&s, &f).await;
    asked(&s, &ask(&o, &[], TOTAL, 0)).await;
    run(&s, &pool, &o.id).await;
    f.lose_lookups(true);
    for _ in 0..MAX_JOB_ATTEMPTS {
        assert!(!flagged(&s, &o.id).await);
        look(&s, &pool, &o.id).await;
    }
    assert_eq!(returned(&pool, &o.id).await, Some(("unclear".into(), 0)));
    assert!(flagged(&s, &o.id).await);
    f.lose_lookups(false);
    look(&s, &pool, &o.id).await;
    assert_eq!(returned(&pool, &o.id).await, Some(("settled".into(), 0)));
    assert!(!flagged(&s, &o.id).await);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_refund_at_the_provider_beside_a_part_it_never_accepted_keeps_its_path() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    deliver_events(&s, &f);
    let (o, fact) = paid_at_fake(&s, &f).await;
    let part = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    f.refund_outside(&fact.payment_ref, TOTAL - 1, &fact.currency)
        .await
        .unwrap();
    run(&s, &pool, &o.id).await;
    assert_eq!(state_of(&pool, &part).await, "failed", "more than is left is refused");
    assert!(flagged(&s, &o.id).await);
    f.refund_outside(&fact.payment_ref, 1, &fact.currency).await.unwrap();
    assert_eq!(order(s.svc(), &o.id).await.state, OrderState::Refunded);
    assert_eq!(refunded_events(&pool, &o.id).await, 1);
    assert_eq!(returned(&pool, &o.id).await, None);
    assert!(!flagged(&s, &o.id).await);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}
