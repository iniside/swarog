use opsapi::{Identity, Status};
use sqlx::PgPool;
use storeapi::{LocalText, Order, OrderDelivery, OrderState};
use storeevents::RefundReason;
use testdb::test_pool;

use crate::delivery::tests::{forget, settings};
use crate::delivery::MethodSettings;
use crate::order_delivery::tests::{request, shop, Shop, PRICE, UNIT};
use crate::order_tests::{cleanup, payment, user};
use crate::tests::{unique, DB_LOCK};
use crate::{PaidOutcome, ReversalOutcome, VerifiedPayment, VerifiedReversal};

fn breakdown(o: &Order) -> (Option<i64>, Option<i64>, i64) {
    (o.lines_total, o.delivery.as_ref().map(|d| d.price), o.total)
}

#[tokio::test(flavor = "multi_thread")]
async fn each_listed_order_carries_its_own_number_breakdown_and_time_limit() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let delivered = request(&s.product, 3, Some(&s.courier), None);
    let delivered = s.svc().checkout(who.clone(), delivered).await.unwrap();
    let off = MethodSettings {
        active: false,
        ..settings(PRICE)
    };
    s.save(&s.courier, Some(1), &off).await;
    let bare = s
        .svc()
        .checkout(who.clone(), request(&s.product, 1, None, None))
        .await
        .unwrap();

    assert_eq!(breakdown(&delivered), (Some(3 * UNIT), Some(PRICE), 3 * UNIT + PRICE));
    assert_eq!(breakdown(&bare), (Some(UNIT), None, UNIT));
    assert_eq!(
        delivered.delivery,
        Some(OrderDelivery {
            key: s.courier.clone(),
            names: LocalText {
                pl: Some("Kurier".into()),
                en: Some("Courier".into()),
            },
            price: PRICE,
            kind: None,
            net_price: None,
            estimated_days: Some(2),
        })
    );
    assert_ne!(delivered.number, bare.number);
    let expires: String = sqlx::query_scalar(
        "SELECT to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') \
           FROM store.orders WHERE id = $1",
    )
    .bind(&bare.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(bare.payable_until, Some(expires));

    let mine = s.svc().my_orders(who.clone(), String::new(), 0).await.unwrap();
    assert_eq!(mine.items, [bare.clone(), delivered.clone()]);
    assert_eq!(s.svc().get_my_order(who, bare.id.clone()).await.unwrap(), bare);
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_order_that_can_still_be_paid_says_until_when() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let paid = s
        .svc()
        .checkout(user(), request(&s.product, 1, Some(&s.courier), None))
        .await
        .unwrap();
    let lapsed = s
        .svc()
        .checkout(user(), request(&s.product, 1, Some(&s.courier), None))
        .await
        .unwrap();
    assert!(paid.payable_until.is_some() && lapsed.payable_until.is_some());

    assert_eq!(s.svc().mark_paid(payment(&paid)).await.unwrap(), PaidOutcome::Paid);
    // Past its time and not yet swept: still pending, no longer payable.
    sqlx::query("UPDATE store.orders SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(&lapsed.id)
        .execute(&pool)
        .await
        .unwrap();
    for id in [&paid.id, &lapsed.id] {
        let o = s.svc().load_order(id).await.unwrap().unwrap();
        assert_eq!(o.payable_until, None, "{:?}", o.state);
    }
    cleanup(&pool, &paid.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_made_before_the_numbers_is_read_without_one() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let o = s
        .svc()
        .checkout(who.clone(), request(&s.product, 1, Some(&s.courier), None))
        .await
        .unwrap();
    sqlx::query("DELETE FROM store.order_numbers WHERE order_id = $1")
        .bind(&o.id)
        .execute(&pool)
        .await
        .unwrap();
    let old = Order { number: None, ..o };
    assert_eq!(
        s.svc().my_orders(who.clone(), String::new(), 0).await.unwrap().items,
        std::slice::from_ref(&old)
    );
    assert_eq!(s.svc().get_my_order(who, old.id.clone()).await.unwrap(), old);
    forget(&pool).await;
}

/// Paid, cancelled, refund asked for, refunded, charged back.
fn happened(o: &Order) -> [bool; 5] {
    [
        &o.paid_at,
        &o.cancelled_at,
        &o.refund_requested_at,
        &o.refunded_at,
        &o.charged_back_at,
    ]
    .map(Option::is_some)
}

async fn placed(s: &Shop, who: &Identity) -> Order {
    let r = request(&s.product, 1, Some(&s.courier), None);
    s.svc().checkout(who.clone(), r).await.unwrap()
}

/// The order as its owner reads it, the same from the list, the single read and the wire-only one.
async fn read(s: &Shop, who: &Identity, id: &str) -> Order {
    let one = s.svc().get_my_order(who.clone(), id.into()).await.unwrap();
    let mine = s.svc().my_orders(who.clone(), String::new(), 0).await.unwrap();
    assert_eq!(mine.items.iter().find(|o| o.id == id), Some(&one));
    let orders: &dyn storeapi::Orders = s.svc().as_ref();
    assert_eq!(orders.find_order(id.into()).await.unwrap().as_ref(), Some(&one));
    one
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

async fn set_refund_job(pool: &PgPool, fact: &VerifiedPayment, state: &str) {
    let done = sqlx::query("UPDATE store.payment_jobs SET state = $2 WHERE kind = 'refund' AND ref = $1")
        .bind(&fact.payment_ref)
        .bind(state)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(done.rows_affected(), 1);
}

async fn forget_order(pool: &PgPool, id: &str) {
    sqlx::query("DELETE FROM store.payment_jobs WHERE order_id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    cleanup(pool, id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_tells_its_payment_its_refund_request_and_its_refund() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let o = placed(&s, &who).await;
    assert_eq!((happened(&o), &o.paid_provider), ([false; 5], &None));

    let fact = payment(&o);
    s.svc().mark_paid(fact.clone()).await.unwrap();
    let paid = read(&s, &who, &o.id).await;
    assert_eq!(happened(&paid), [true, false, false, false, false]);
    assert_eq!(paid.paid_provider.as_deref(), Some("fake"));

    s.svc().request_refund(&o.id).await.unwrap();
    let asked = read(&s, &who, &o.id).await;
    assert_eq!(asked.state, OrderState::Paid);
    assert_eq!(happened(&asked), [true, false, true, false, false]);

    set_refund_job(&pool, &fact, "parked").await;
    let parked = read(&s, &who, &o.id).await;
    assert_eq!(
        happened(&parked),
        [true, false, false, false, false],
        "nothing is in progress"
    );

    s.svc().request_refund(&o.id).await.unwrap();
    let again = read(&s, &who, &o.id).await;
    assert_eq!(
        again.refund_requested_at, asked.refund_requested_at,
        "the first request"
    );

    set_refund_job(&pool, &fact, "done").await;
    reverse(&s, &fact, RefundReason::Refund).await;
    let refunded = read(&s, &who, &o.id).await;
    assert_eq!(refunded.state, OrderState::Refunded);
    assert_eq!(happened(&refunded), [true, false, true, true, false]);

    reverse(&s, &fact, RefundReason::Chargeback).await;
    let both = read(&s, &who, &o.id).await;
    assert_eq!(both.state, OrderState::Chargeback);
    assert_eq!(happened(&both), [true, false, true, true, true]);
    forget_order(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chargeback_is_not_told_as_a_refund() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let o = placed(&s, &who).await;
    let fact = payment(&o);
    s.svc().mark_paid(fact.clone()).await.unwrap();
    reverse(&s, &fact, RefundReason::Chargeback).await;
    let taken = read(&s, &who, &o.id).await;
    assert_eq!(taken.state, OrderState::Chargeback);
    assert_eq!(happened(&taken), [true, false, false, false, true]);
    forget_order(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_refund_of_a_mismatched_payment_is_not_the_orders_refund() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let o = placed(&s, &who).await;
    let wrong = VerifiedPayment {
        amount: o.total + 1,
        ..payment(&o)
    };
    assert_eq!(s.svc().mark_paid(wrong.clone()).await.unwrap(), PaidOutcome::Mismatch);
    s.svc()
        .request_refund_payment(&wrong.provider, &wrong.payment_ref)
        .await
        .unwrap();
    assert_eq!(happened(&read(&s, &who, &o.id).await), [false; 5]);

    let right = payment(&o);
    assert_eq!(s.svc().mark_paid(right).await.unwrap(), PaidOutcome::Paid);
    let paid = read(&s, &who, &o.id).await;
    assert_eq!(happened(&paid), [true, false, false, false, false]);

    s.svc().request_refund(&o.id).await.unwrap();
    let asked = read(&s, &who, &o.id).await;
    assert_eq!(
        happened(&asked),
        [true, false, true, false, false],
        "its own refund counts"
    );
    forget_order(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_after_a_cancel_keeps_both_and_each_time_is_its_own() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let o = placed(&s, &who).await;
    let cancelled = s.svc().cancel_order(who.clone(), o.id.clone()).await.unwrap();
    assert_eq!(happened(&cancelled), [false, true, false, false, false]);

    let fact = payment(&o);
    let outcome = s.svc().mark_paid(fact.clone()).await.unwrap();
    assert_eq!(outcome, PaidOutcome::PaidAfterCancel);
    assert_eq!(
        happened(&read(&s, &who, &o.id).await),
        [true, true, false, false, false]
    );

    s.svc().request_refund(&o.id).await.unwrap();
    reverse(&s, &fact, RefundReason::Refund).await;
    reverse(&s, &fact, RefundReason::Chargeback).await;
    for sql in [
        "UPDATE store.orders SET cancelled_at = '2026-01-01 10:00:00.5+00', paid_at = '2026-01-02 10:00:00+00' \
          WHERE id = $1",
        "UPDATE store.payment_jobs SET created_at = '2026-01-03 10:00:00+00' WHERE order_id = $1",
        "UPDATE store.order_reversals SET created_at = CASE reason WHEN 'refund' \
          THEN timestamptz '2026-01-04 10:00:00+00' ELSE timestamptz '2026-01-05 10:00:00+00' END WHERE order_id = $1",
    ] {
        sqlx::query(sql).bind(&o.id).execute(&pool).await.unwrap();
    }
    let told = read(&s, &who, &o.id).await;
    assert_eq!(told.cancelled_at.as_deref(), Some("2026-01-01T10:00:00.500000Z"));
    assert_eq!(told.paid_at.as_deref(), Some("2026-01-02T10:00:00.000000Z"));
    assert_eq!(told.refund_requested_at.as_deref(), Some("2026-01-03T10:00:00.000000Z"));
    assert_eq!(told.refunded_at.as_deref(), Some("2026-01-04T10:00:00.000000Z"));
    assert_eq!(told.charged_back_at.as_deref(), Some("2026-01-05T10:00:00.000000Z"));
    forget_order(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_foreign_or_unknown_order_is_not_found_and_the_wire_read_answers_none() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let o = placed(&s, &who).await;
    s.svc().mark_paid(payment(&o)).await.unwrap();
    let stranger = user();
    let foreign = s.svc().get_my_order(stranger.clone(), o.id.clone()).await;
    assert_eq!(foreign.unwrap_err().status, Status::NotFound);
    let theirs = s.svc().my_orders(stranger, String::new(), 0).await.unwrap();
    assert_eq!(theirs.items, []);

    let orders: &dyn storeapi::Orders = s.svc().as_ref();
    assert_eq!(orders.find_order("no-such-order".into()).await.unwrap(), None);
    let found = orders.find_order(o.id.clone()).await.unwrap().unwrap();
    assert_eq!((found.number, found.total), (o.number, o.total));
    assert_eq!((found.lines, found.delivery), (o.lines, o.delivery));
    forget_order(&pool, &o.id).await;
    forget(&pool).await;
}
