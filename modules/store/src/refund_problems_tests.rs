use std::sync::Arc;

use opsapi::Status;
use sqlx::PgPool;
use storeapi::{Order, OrderState};
use testdb::test_pool;

use super::SettleOutcome;
use crate::admin::tests::{mismatch, pending_order};
use crate::delivery::tests::forget;
use crate::order_delivery::tests::{shop, Shop, UNIT};
use crate::order_tests::order;
use crate::partial_refund_tests::{ask, asked, done_with, state_of, status, TOTAL};
use crate::partial_refund_worker_tests::{deliver_events, flagged, paid_at_fake, paid_by, run, Withheld};
use crate::partial_refunds::{PartialRefund, PartialRefundState};
use crate::payment_tests::{fake, job_state};
use crate::refunds::JobOutcome;
use crate::returned_payments_tests::{look, refunded_events, returned};
use crate::tests::DB_LOCK;
use crate::{FakeProvider, RefundAnswers, ReversalOutcome, VerifiedReversal};

/// The kinds of the open problems, in the order of their keys.
async fn open(s: &Shop, order_id: &str) -> Vec<String> {
    let open = s.svc().open_refund_problems(order_id).await.unwrap();
    open.problems.into_iter().map(|p| p.kind).collect()
}

async fn settle(s: &Shop, order_id: &str) {
    let seen = s.svc().open_refund_problems(order_id).await.unwrap().seen;
    let settled = s
        .svc()
        .settle_refund_problems(order_id, &seen, "tester", "done by hand")
        .await;
    assert_eq!(settled.unwrap(), SettleOutcome::Settled);
    assert!(!flagged(s, order_id).await);
}

async fn job_due(pool: &PgPool, order_id: &str) {
    sqlx::query("UPDATE store.payment_jobs SET next_attempt_at = now() - interval '1 hour' WHERE order_id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .unwrap();
}

/// A part taken as never made, the whole refund asked for after it, and the provider holding the part after all.
async fn neither_path(s: &Shop, f: &FakeProvider, pool: &PgPool) -> (Order, PartialRefund) {
    let withheld = Arc::new(Withheld::default());
    f.set_sink(withheld.clone());
    let (o, _) = paid_at_fake(s, f).await;
    let part = asked(s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    run(s, pool, &o.id).await;
    sqlx::query("UPDATE store.partial_refunds SET state = 'failed', provider_ref = NULL WHERE id = $1")
        .bind(&part.id)
        .execute(pool)
        .await
        .unwrap();
    s.svc().request_refund(&o.id).await.unwrap();
    withheld.release(s).await;
    assert_eq!(state_of(pool, &part).await, "parked");
    job_due(pool, &o.id).await;
    s.svc().drain_payment_jobs(1_000).await.unwrap();
    assert_eq!(job_state(pool, "refund", &o.id).await.as_deref(), Some("parked"));
    (o, part)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_rest_is_refunded_when_a_made_part_stopped_the_whole_refund() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let (o, part) = neither_path(&s, &f, &pool).await;
    let early = s.svc().request_partial_refund(&ask(&o, &[], 1, 0)).await;
    assert_eq!(status(early), Status::Conflict, "the part is not known to be made yet");

    let found = s.svc().look_up_parked_refund(&part.id).await.unwrap();
    assert_eq!(found.state, PartialRefundState::Done);
    assert_eq!(open(&s, &o.id).await, ["rest_left"]);
    assert!(flagged(&s, &o.id).await);
    assert_eq!(status(s.svc().request_refund(&o.id).await), Status::Conflict);
    let above = s.svc().request_partial_refund(&ask(&o, &[], TOTAL - UNIT + 1, 0)).await;
    assert_eq!(status(above), Status::Conflict);
    let rest = asked(&s, &ask(&o, &[], TOTAL - UNIT, 0)).await;
    run(&s, &pool, &o.id).await;
    assert_eq!(state_of(&pool, &rest).await, "done");
    assert!(!flagged(&s, &o.id).await, "nothing is left");
    assert_eq!(order(s.svc(), &o.id).await.state, OrderState::Paid);
    assert_eq!(refunded_events(&pool, &o.id).await, 0);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_settled_rest_is_shown_again_when_the_made_part_fails() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let (o, part) = neither_path(&s, &f, &pool).await;
    s.svc().look_up_parked_refund(&part.id).await.unwrap();
    settle(&s, &o.id).await;
    deliver_events(&s, &f);
    f.fail_refund(&part.id, "the account is closed").await.unwrap();
    assert_eq!(state_of(&pool, &part).await, "failed");
    assert_eq!(open(&s, &o.id).await, ["whole_parked", "part_failed"]);
    assert!(flagged(&s, &o.id).await);
    let more = s.svc().request_partial_refund(&ask(&o, &[], 1, 0)).await;
    assert_eq!(status(more), Status::Conflict, "the whole refund stands again");
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_that_fails_after_everything_was_settled_is_shown_beside_the_parked_whole() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    for made_first in [true, false] {
        let (o, part) = neither_path(&s, &f, &pool).await;
        assert_eq!(open(&s, &o.id).await, ["whole_parked", "part_unclear"]);
        settle(&s, &o.id).await;
        if made_first {
            let found = s.svc().look_up_parked_refund(&part.id).await.unwrap();
            assert_eq!(found.state, PartialRefundState::Done);
        }
        deliver_events(&s, &f);
        f.fail_refund(&part.id, "the account is closed").await.unwrap();
        assert_eq!(state_of(&pool, &part).await, "failed");
        assert_eq!(open(&s, &o.id).await, ["part_failed"], "made first: {made_first}");
        assert!(flagged(&s, &o.id).await, "made first: {made_first}");
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn settling_a_parked_part_frees_nothing_and_a_new_answer_is_shown() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    f.answer_refunds(RefundAnswers::Slow);
    let (o, _) = paid_at_fake(&s, &f).await;
    let part = asked(&s, &ask(&o, &[], TOTAL, 0)).await;
    run(&s, &pool, &o.id).await;
    sqlx::query(
        "UPDATE store.partial_refunds SET state = 'parked', last_error = 'another amount', updated_at = now() \
          WHERE id = $1",
    )
    .bind(&part.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(open(&s, &o.id).await, ["part_unclear"]);
    settle(&s, &o.id).await;
    assert_eq!(state_of(&pool, &part).await, "parked");
    let more = s.svc().request_partial_refund(&ask(&o, &[], 1, 0)).await;
    assert_eq!(status(more), Status::Conflict, "the amount stays taken");
    assert_eq!(status(s.svc().request_refund(&o.id).await), Status::Conflict);

    deliver_events(&s, &f);
    f.fail_refund(&part.id, "the account is closed").await.unwrap();
    assert_eq!(open(&s, &o.id).await, ["part_failed"]);
    assert!(flagged(&s, &o.id).await, "a failure is news");
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn money_returned_outside_is_settled_until_the_amount_changes() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    deliver_events(&s, &f);
    let (o, fact) = paid_at_fake(&s, &f).await;
    asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    run(&s, &pool, &o.id).await;
    f.refund_outside(&fact.payment_ref, TOTAL - UNIT, &fact.currency)
        .await
        .unwrap();
    look(&s, &pool, &o.id).await;
    assert_eq!(returned(&pool, &o.id).await, Some(("settled".into(), TOTAL - UNIT)));
    assert_eq!(open(&s, &o.id).await, ["outside"]);
    settle(&s, &o.id).await;
    let set = "UPDATE store.returned_payments SET state = 'open', generation = generation + 1, outside_amount = $2 \
                WHERE order_id = $1";
    for (outside, shown) in [(TOTAL - UNIT, false), (1, true)] {
        sqlx::query(set).bind(&o.id).bind(outside).execute(&pool).await.unwrap();
        let mut conn = pool.acquire().await.unwrap();
        super::settle_attention_on(&mut conn, &o.id).await.unwrap();
        assert_eq!(flagged(&s, &o.id).await, shown, "{outside}");
    }
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parked_whole_refund_is_done_once_the_payment_was_returned() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    for parked_first in [true, false] {
        let (o, fact) = paid_by(&s, "gone").await;
        s.svc().request_refund(&o.id).await.unwrap();
        job_due(&pool, &o.id).await;
        let job = s.svc().claim_job().await.unwrap().expect("the refund job is due first");
        assert_eq!(job.order_id, o.id);
        let park = || s.svc().record_job(&job, JobOutcome::Park("refused".into()));
        if parked_first {
            park().await.unwrap();
            assert_eq!(job_state(&pool, "refund", &o.id).await.as_deref(), Some("parked"));
            assert!(flagged(&s, &o.id).await);
        }
        let back = VerifiedReversal {
            order_id: o.id.clone(),
            provider: fact.provider.clone(),
            payment_ref: fact.payment_ref.clone(),
            reversal_ref: "re_1".into(),
            reason: storeevents::RefundReason::Refund,
        };
        assert_eq!(s.svc().apply_reversal(&back).await.unwrap(), ReversalOutcome::Reversed);
        if !parked_first {
            park().await.unwrap();
        }
        assert_eq!(job_state(&pool, "refund", &o.id).await.as_deref(), Some("done"));
        assert!(!flagged(&s, &o.id).await, "parked first: {parked_first}");
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_returned_mismatched_payment_ends_its_parked_refund_and_the_flag() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let id = pending_order(s.svc(), &pool).await;
    let payment_ref = mismatch(&pool, &id).await;
    s.svc().request_refund_payment("fake", &payment_ref).await.unwrap();
    job_due(&pool, &id).await;
    let job = s.svc().claim_job().await.unwrap().expect("the refund job is due first");
    assert_eq!(job.order_id, id);
    s.svc()
        .record_job(&job, JobOutcome::Park("refused".into()))
        .await
        .unwrap();
    assert_eq!(open(&s, &id).await, ["mismatch_parked"]);
    assert!(flagged(&s, &id).await);
    let back = VerifiedReversal {
        order_id: id.clone(),
        provider: "fake".into(),
        payment_ref,
        reversal_ref: "re_1".into(),
        reason: storeevents::RefundReason::Refund,
    };
    assert_eq!(
        s.svc().apply_reversal(&back).await.unwrap(),
        ReversalOutcome::NotThisPayment
    );
    assert_eq!(job_state(&pool, "refund", &id).await.as_deref(), Some("done"));
    assert!(!flagged(&s, &id).await);
    done_with(&pool, &id).await;
    forget(&pool).await;
}
