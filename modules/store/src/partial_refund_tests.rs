use std::time::Duration;

use opsapi::{Error, Status};
use sqlx::PgPool;
use storeapi::{AttentionReason, Order, OrderState};
use storeevents::RefundReason;
use testdb::test_pool;

use crate::delivery::tests::forget;
use crate::order_delivery::tests::{request, shop, Shop, PRICE, UNIT};
use crate::order_tests::{cleanup, line, order, payment, reasons, user};
use crate::partial_refunds::{
    request_partial_refund_on, PartialRefund, PartialRefundRequest, PartialRefundState, RefundLine,
};
use crate::payment_tests::job_state;
use crate::tests::{unique, DB_LOCK};
use crate::{PaidOutcome, ReversalOutcome, VerifiedPayment, VerifiedReversal};

pub(crate) const TOTAL: i64 = 3 * UNIT + PRICE;

/// A paid order of two lines, two pieces and one, with a delivery it pays for.
async fn paid(s: &Shop) -> (Order, VerifiedPayment) {
    let mut r = request(&s.product, 2, Some(&s.courier), Some(TOTAL));
    r.lines.push(line(&s.product, 1));
    let o = s.svc().checkout(user(), r).await.unwrap();
    let fact = payment(&o);
    assert_eq!(s.svc().mark_paid(fact.clone()).await.unwrap(), PaidOutcome::Paid);
    (o, fact)
}

pub(crate) fn ask(o: &Order, lines: &[(i32, i64)], lines_amount: i64, delivery_amount: i64) -> PartialRefundRequest {
    PartialRefundRequest {
        order_id: o.id.clone(),
        key: unique("rk-"),
        lines: lines
            .iter()
            .map(|&(idx, quantity)| RefundLine { idx, quantity })
            .collect(),
        lines_amount,
        delivery_amount,
        extras_amount: None,
    }
}

pub(crate) fn status<T: std::fmt::Debug>(result: Result<T, impl Into<Error>>) -> Status {
    result.map_err(Into::into).unwrap_err().status
}

pub(crate) async fn asked(s: &Shop, r: &PartialRefundRequest) -> PartialRefund {
    let refund = s.svc().request_partial_refund(r).await.unwrap();
    assert_eq!(refund.state, PartialRefundState::Pending);
    refund
}

async fn set_state(pool: &PgPool, refund: &PartialRefund, state: &str) {
    let done = sqlx::query("UPDATE store.partial_refunds SET state = $2 WHERE id = $1")
        .bind(&refund.id)
        .bind(state)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(done.rows_affected(), 1);
}

pub(crate) async fn state_of(pool: &PgPool, refund: &PartialRefund) -> String {
    sqlx::query_scalar("SELECT state FROM store.partial_refunds WHERE id = $1")
        .bind(&refund.id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn partials(pool: &PgPool, order_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM store.partial_refunds WHERE order_id = $1")
        .bind(order_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Flags the order as out of stock for `ago`, which the automatic refund waits for.
async fn short_since(pool: &PgPool, order_id: &str, ago: &str) {
    sqlx::query(
        "INSERT INTO store.order_attention (order_id, reason, since) VALUES ($1, 'out_of_stock', now() - $2::interval)",
    )
    .bind(order_id)
    .bind(ago)
    .execute(pool)
    .await
    .unwrap();
}

async fn auto_refund(s: &Shop) {
    s.svc()
        .request_auto_refunds_after(Some(Duration::from_secs(3600)))
        .await
        .unwrap();
}

/// Leaves no row a worker of another test could take up.
pub(crate) async fn done_with(pool: &PgPool, order_id: &str) {
    for sql in [
        "DELETE FROM store.partial_refund_lines WHERE refund_id IN \
         (SELECT id FROM store.partial_refunds WHERE order_id = $1)",
        "DELETE FROM store.partial_refund_sends WHERE refund_id IN \
         (SELECT id FROM store.partial_refunds WHERE order_id = $1)",
        "DELETE FROM store.partial_refunds WHERE order_id = $1",
        "DELETE FROM store.partial_refund_refusals WHERE order_id = $1",
        "DELETE FROM store.returned_payments WHERE order_id = $1",
        "DELETE FROM store.refund_settlements WHERE order_id = $1",
        "DELETE FROM store.fake_partial_refunds WHERE session_id IN \
         (SELECT id FROM store.fake_sessions WHERE order_id = $1)",
        "DELETE FROM store.payment_jobs WHERE order_id = $1",
        "DELETE FROM store.order_attention WHERE order_id = $1",
    ] {
        sqlx::query(sql).bind(order_id).execute(pool).await.unwrap();
    }
    cleanup(pool, order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_requests_at_one_moment_share_the_last_of_the_money() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let (o, _) = paid(&s).await;
    asked(&s, &ask(&o, &[], TOTAL - 100, 0)).await;

    let mut first = pool.begin().await.unwrap();
    request_partial_refund_on(&mut *first, &ask(&o, &[], 60, 0))
        .await
        .unwrap();
    let (svc, late) = (s.svc().clone(), ask(&o, &[], 60, 0));
    let second = tokio::spawn(async move { svc.request_partial_refund(&late).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!second.is_finished(), "the second request waits for the order");
    first.commit().await.unwrap();
    assert_eq!(status(second.await.unwrap()), Status::Conflict);

    asked(&s, &ask(&o, &[], 40, 0)).await;
    assert_eq!(
        status(s.svc().request_partial_refund(&ask(&o, &[], 1, 0)).await),
        Status::Conflict
    );
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_and_a_partial_refund_at_one_moment_are_one_of_them() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;

    let (o, _) = paid(&s).await;
    let mut partial = pool.begin().await.unwrap();
    request_partial_refund_on(&mut *partial, &ask(&o, &[(0, 1)], UNIT, 0))
        .await
        .unwrap();
    let (svc, id) = (s.svc().clone(), o.id.clone());
    let whole = tokio::spawn(async move { svc.request_refund(&id).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!whole.is_finished(), "the whole refund waits for the order");
    short_since(&pool, &o.id, "3 hours").await;
    tokio::time::timeout(Duration::from_secs(5), auto_refund(&s))
        .await
        .expect("the automatic refund passes over an order somebody holds");
    partial.commit().await.unwrap();
    assert_eq!(status(whole.await.unwrap()), Status::Conflict);
    assert_eq!(job_state(&pool, "refund", &o.id).await, None);
    done_with(&pool, &o.id).await;

    let (o, fact) = paid(&s).await;
    let mut whole = pool.begin().await.unwrap();
    let outcome: String = sqlx::query_scalar("SELECT store.queue_refund($1, $2, true)")
        .bind(&fact.provider)
        .bind(&fact.payment_ref)
        .fetch_one(&mut *whole)
        .await
        .unwrap();
    assert_eq!(outcome, "queued");
    let (svc, late) = (s.svc().clone(), ask(&o, &[(0, 1)], UNIT, 0));
    let partial = tokio::spawn(async move { svc.request_partial_refund(&late).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!partial.is_finished(), "the partial refund waits for the order");
    whole.commit().await.unwrap();
    assert_eq!(status(partial.await.unwrap()), Status::Conflict);
    assert_eq!(partials(&pool, &o.id).await, 0);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_whole_refund_waits_for_the_parking_of_its_job_without_a_deadlock() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let (o, _) = paid(&s).await;
    s.svc().request_refund(&o.id).await.unwrap();
    let mut parking = pool.begin().await.unwrap();
    sqlx::query("UPDATE store.payment_jobs SET state = 'parked' WHERE order_id = $1")
        .bind(&o.id)
        .execute(&mut *parking)
        .await
        .unwrap();
    let (svc, id) = (s.svc().clone(), o.id.clone());
    let again = tokio::spawn(async move { svc.request_refund(&id).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!again.is_finished(), "the request waits for the job's row");
    crate::orders::flag_on(&mut parking, &o.id, AttentionReason::RefundFailed)
        .await
        .unwrap();
    parking.commit().await.unwrap();
    again.await.unwrap().unwrap();
    assert_eq!(job_state(&pool, "refund", &o.id).await.as_deref(), Some("pending"));
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_refund_is_refused_beside_a_partial_one_until_it_failed() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let (o, fact) = paid(&s).await;
    short_since(&pool, &o.id, "3 hours").await;
    let before = order(s.svc(), &o.id).await;
    let refund = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    let closed = Order {
        open_stock_choices: Some(Vec::new()),
        ..before
    };
    assert_eq!(
        order(s.svc(), &o.id).await,
        closed,
        "nothing but the customer's choice changes"
    );

    for state in ["pending", "sent", "parked", "done"] {
        set_state(&pool, &refund, state).await;
        assert_eq!(status(s.svc().request_refund(&o.id).await), Status::Conflict, "{state}");
        let by_ref = s.svc().request_refund_payment(&fact.provider, &fact.payment_ref).await;
        assert_eq!(status(by_ref), Status::Conflict, "{state}");
        auto_refund(&s).await;
        assert_eq!(job_state(&pool, "refund", &o.id).await, None, "{state}");
    }

    sqlx::query(
        "INSERT INTO store.payment_jobs (kind, order_id, provider, ref, amount, currency, state) \
         VALUES ('refund', $1, $2, $3, $4, $5, 'parked')",
    )
    .bind(&o.id)
    .bind(&fact.provider)
    .bind(&fact.payment_ref)
    .bind(fact.amount)
    .bind(&fact.currency)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(status(s.svc().request_refund(&o.id).await), Status::Conflict);
    assert_eq!(
        job_state(&pool, "refund", &o.id).await.as_deref(),
        Some("parked"),
        "a parked whole refund is not queued again"
    );
    sqlx::query("DELETE FROM store.payment_jobs WHERE order_id = $1")
        .bind(&o.id)
        .execute(&pool)
        .await
        .unwrap();

    set_state(&pool, &refund, "failed").await;
    auto_refund(&s).await;
    assert_eq!(job_state(&pool, "refund", &o.id).await.as_deref(), Some("pending"));
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_partial_refund_is_refused_beside_a_whole_one_even_parked() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let (o, _) = paid(&s).await;
    s.svc().request_refund(&o.id).await.unwrap();
    for state in ["pending", "parked"] {
        sqlx::query("UPDATE store.payment_jobs SET state = $2 WHERE order_id = $1")
            .bind(&o.id)
            .bind(state)
            .execute(&pool)
            .await
            .unwrap();
        let refused = s.svc().request_partial_refund(&ask(&o, &[(0, 1)], UNIT, 0)).await;
        assert_eq!(status(refused), Status::Conflict, "{state}");
    }
    s.svc().request_refund(&o.id).await.unwrap();
    assert_eq!(
        job_state(&pool, "refund", &o.id).await.as_deref(),
        Some("pending"),
        "the parked whole refund is queued again"
    );
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_refund_of_a_mismatched_payment_neither_blocks_nor_counts() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let (o, _) = paid(&s).await;
    let (early, late) = (payment(&o), payment(&o));
    for wrong in [&early, &late] {
        assert_eq!(s.svc().mark_paid(wrong.clone()).await.unwrap(), PaidOutcome::Mismatch);
    }
    let refund = |p: &VerifiedPayment| {
        let (svc, p) = (s.svc().clone(), p.clone());
        async move { svc.request_refund_payment(&p.provider, &p.payment_ref).await }
    };
    refund(&early).await.unwrap();
    asked(&s, &ask(&o, &[(0, 2), (1, 1)], 3 * UNIT, PRICE)).await;
    refund(&late).await.unwrap();
    let queued: i64 =
        sqlx::query_scalar("SELECT count(*) FROM store.payment_jobs WHERE kind = 'refund' AND ref = ANY ($1)")
            .bind(vec![early.payment_ref.clone(), late.payment_ref.clone()])
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(queued, 2);
    done_with(&pool, &o.id).await;
    sqlx::query("DELETE FROM store.payment_mismatches WHERE order_id = $1")
        .bind(&o.id)
        .execute(&pool)
        .await
        .unwrap();
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_delivery_price_is_given_back_once() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let (o, _) = paid(&s).await;
    let too_much = s.svc().request_partial_refund(&ask(&o, &[], 0, PRICE + 1)).await;
    assert_eq!(status(too_much), Status::Conflict);
    let part = asked(&s, &ask(&o, &[(0, 1)], UNIT, PRICE - 100)).await;
    let again = s.svc().request_partial_refund(&ask(&o, &[(0, 1)], UNIT, PRICE)).await;
    assert_eq!(status(again), Status::Conflict);
    asked(&s, &ask(&o, &[], 0, 100)).await;
    assert_eq!(
        status(s.svc().request_partial_refund(&ask(&o, &[], 0, 1)).await),
        Status::Conflict
    );
    set_state(&pool, &part, "failed").await;
    asked(&s, &ask(&o, &[], 0, PRICE - 100)).await;
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_line_is_refunded_for_no_more_pieces_and_money_than_it_has() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let (o, _) = paid(&s).await;
    let refused = |r: PartialRefundRequest| {
        let svc = s.svc().clone();
        async move { status(svc.request_partial_refund(&r).await) }
    };
    for bad in [
        ask(&o, &[(2, 1)], UNIT, 0),
        ask(&o, &[(-1, 1)], UNIT, 0),
        ask(&o, &[(0, 0)], UNIT, 0),
        ask(&o, &[(0, 1), (0, 1)], UNIT, 0),
        ask(&o, &[(0, 1)], 0, 0),
        ask(&o, &[(0, 1)], UNIT, -1),
        ask(&o, &[], -1, 100),
        PartialRefundRequest {
            key: String::new(),
            ..ask(&o, &[(0, 1)], UNIT, 0)
        },
    ] {
        assert_eq!(refused(bad.clone()).await, Status::Invalid, "{bad:?}");
    }
    assert_eq!(refused(ask(&o, &[(0, 3)], UNIT, 0)).await, Status::Conflict);
    assert_eq!(refused(ask(&o, &[(0, i64::MAX)], UNIT, 0)).await, Status::Conflict);
    assert_eq!(refused(ask(&o, &[(0, 1)], UNIT + 1, 0)).await, Status::Conflict);
    assert_eq!(refused(ask(&o, &[], i64::MAX, i64::MAX)).await, Status::Conflict);
    assert_eq!(partials(&pool, &o.id).await, 0, "a refusal takes nothing");

    let lower = asked(&s, &ask(&o, &[(0, 1)], UNIT - 1_000, 0)).await;
    assert_eq!(refused(ask(&o, &[(0, 2)], UNIT, 0)).await, Status::Conflict);
    let both = asked(&s, &ask(&o, &[(1, 1), (0, 1)], 2 * UNIT, 0)).await;
    assert_eq!(refused(ask(&o, &[(1, 1)], 1, 0)).await, Status::Conflict);
    set_state(&pool, &both, "failed").await;
    asked(&s, &ask(&o, &[(0, 1), (1, 1)], 2 * UNIT, 0)).await;

    assert_eq!(refused(ask(&o, &[], 1_000 + PRICE + 1, 0)).await, Status::Conflict);
    asked(&s, &ask(&o, &[], 1_000 + PRICE, 0)).await;
    set_state(&pool, &lower, "failed").await;
    asked(&s, &ask(&o, &[(0, 1)], UNIT - 1_000, 0)).await;
    assert_eq!(refused(ask(&o, &[], 1, 0)).await, Status::Conflict);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_key_is_the_same_refund_and_never_another() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let (o, fact) = paid(&s).await;
    let (other, _) = paid(&s).await;
    let r = ask(&o, &[(0, 1), (1, 1)], 2 * UNIT, PRICE);
    let first = asked(&s, &r).await;
    let mut reordered = r.clone();
    reordered.lines.reverse();
    assert_eq!(asked(&s, &r).await, first);
    assert_eq!(asked(&s, &reordered).await, first);

    let with = |change: fn(&mut PartialRefundRequest)| {
        let mut changed = r.clone();
        change(&mut changed);
        changed
    };
    let elsewhere = PartialRefundRequest {
        order_id: other.id.clone(),
        ..r.clone()
    };
    for changed in [
        with(|r| r.lines[0].quantity = 2),
        with(|r| r.lines.truncate(1)),
        with(|r| r.lines.clear()),
        with(|r| r.lines_amount -= 1),
        with(|r| r.delivery_amount -= 1),
        elsewhere,
    ] {
        let refused = s.svc().request_partial_refund(&changed).await;
        assert_eq!(status(refused), Status::Conflict, "{changed:?}");
    }
    assert_eq!((partials(&pool, &o.id).await, partials(&pool, &other.id).await), (1, 0));

    set_state(&pool, &first, "failed").await;
    reverse(&s, &fact, RefundReason::Chargeback).await;
    let after = s.svc().request_partial_refund(&r).await.unwrap();
    assert_eq!((after.id, after.state), (first.id, PartialRefundState::Failed));
    done_with(&pool, &o.id).await;
    done_with(&pool, &other.id).await;
    forget(&pool).await;
}

async fn reverse(s: &Shop, fact: &VerifiedPayment, reason: RefundReason) {
    let reversal = VerifiedReversal {
        order_id: fact.order_id.clone(),
        provider: fact.provider.clone(),
        payment_ref: fact.payment_ref.clone(),
        reversal_ref: unique("rev-"),
        reason,
    };
    let outcome = s.svc().apply_reversal(&reversal).await.unwrap();
    assert_eq!(outcome, ReversalOutcome::Reversed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chargeback_stops_what_was_not_sent_and_shows_what_was() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    for (state, after, shown) in [
        ("pending", "failed", false),
        ("sent", "sent", true),
        ("parked", "parked", true),
        ("done", "done", false),
        ("failed", "failed", false),
    ] {
        let (o, fact) = paid(&s).await;
        let refund = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
        set_state(&pool, &refund, state).await;
        reverse(&s, &fact, RefundReason::Chargeback).await;
        assert_eq!(state_of(&pool, &refund).await, after, "{state}");
        let seen = order(s.svc(), &o.id).await;
        assert_eq!(seen.state, OrderState::Chargeback);
        assert_eq!(
            reasons(&seen).contains(&AttentionReason::RefundFailed),
            shown,
            "{state} is shown to an operator"
        );
        let new = s.svc().request_partial_refund(&ask(&o, &[(1, 1)], UNIT, 0)).await;
        assert_eq!(status(new), Status::Conflict, "{state}");
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_paid_order_is_refunded_in_part() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let r = request(&s.product, 1, Some(&s.courier), Some(UNIT + PRICE));
    let pending = s.svc().checkout(user(), r).await.unwrap();
    let refused = s.svc().request_partial_refund(&ask(&pending, &[(0, 1)], UNIT, 0)).await;
    assert_eq!(status(refused), Status::Conflict);
    let unknown = PartialRefundRequest {
        order_id: unique("o-"),
        ..ask(&pending, &[(0, 1)], UNIT, 0)
    };
    assert_eq!(status(s.svc().request_partial_refund(&unknown).await), Status::NotFound);

    let (o, fact) = paid(&s).await;
    reverse(&s, &fact, RefundReason::Refund).await;
    let refused = s.svc().request_partial_refund(&ask(&o, &[(0, 1)], UNIT, 0)).await;
    assert_eq!(status(refused), Status::Conflict);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}
