use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use opsapi::{Error, Status};
use sqlx::PgPool;
use storeapi::{AttentionReason, OrderState};
use testdb::test_pool;

use crate::order_tests::{cleanup, fed_product, line, order, paid_events, reasons, user, wired};
use crate::orders::cancel_expired_on;
use crate::payments::{
    CheckoutOrder, PaymentProvider, PaymentStatus, ProviderError, ProviderSession, RefundRequest, SignedWebhook,
    StatusQuery, VerifiedEvent, WebhookSink,
};
use crate::reconcile::queue_reconcile_on;
use crate::refunds::{JobOutcome, MAX_JOB_ATTEMPTS};
use crate::tests::{unique, DB_LOCK};
use crate::{FakeAction, FakeProvider, PaidOutcome, Service, VerifiedPayment, WebhookOutcome, CHECKOUT_TTL};

/// Accepts every refund and never confirms one; opens a session per order.
struct Slow;

#[async_trait]
impl PaymentProvider for Slow {
    fn name(&self) -> &str {
        "slow"
    }

    async fn create_checkout(&self, order: &CheckoutOrder, _: SystemTime) -> Result<ProviderSession, ProviderError> {
        Ok(ProviderSession {
            session_id: format!("slow-{}", order.order_id),
            redirect_url: format!("http://slow.test/{}", order.order_id),
        })
    }

    async fn expire_checkout(&self, _: &str) -> Result<(), ProviderError> {
        Ok(())
    }

    fn verify_webhook(&self, _: &[(String, String)], _: &[u8]) -> Result<Option<VerifiedEvent>, ProviderError> {
        Err(ProviderError::Rejected("unsigned".into()))
    }

    async fn refund(&self, request: &RefundRequest) -> Result<String, ProviderError> {
        Ok(format!("sr_{}", request.payment_ref))
    }

    async fn status(&self, _: &StatusQuery) -> Result<PaymentStatus, ProviderError> {
        Ok(PaymentStatus::Open)
    }

    async fn session_status(&self, _: &str, _: &str) -> Result<PaymentStatus, ProviderError> {
        Ok(PaymentStatus::Open)
    }
}

#[derive(Default)]
struct Captured(Mutex<Vec<SignedWebhook>>);

#[async_trait]
impl WebhookSink for Captured {
    async fn deliver(&self, _: &str, hook: &SignedWebhook) -> Result<(), Error> {
        self.0.lock().unwrap().push(hook.clone());
        Ok(())
    }
}

fn fake(svc: &Service, pool: &PgPool) -> Arc<FakeProvider> {
    let f = Arc::new(FakeProvider::new(pool.clone(), b"test-secret", "http://shop.test"));
    svc.add_provider(f.clone()).unwrap();
    f
}

fn session_id(redirect_url: &str) -> String {
    redirect_url.rsplit('/').next().unwrap().to_owned()
}

async fn count(pool: &PgPool, sql: &'static str, key: &str) -> i64 {
    sqlx::query_scalar(sql).bind(key).fetch_one(pool).await.unwrap()
}

async fn refunded_events(pool: &PgPool, order_id: &str) -> i64 {
    asyncevents::testing::events_count(pool, "store.order_refunded", "order_id", order_id)
        .await
        .unwrap()
}

async fn make_due(pool: &PgPool, table: &str, order_id: &str) {
    let sql = match table {
        "payment_jobs" => {
            "UPDATE store.payment_jobs SET next_attempt_at = now() - interval '1 hour' WHERE order_id = $1"
        }
        "payment_checks" => {
            "UPDATE store.payment_checks SET next_attempt_at = now() - interval '1 hour' WHERE order_id = $1"
        }
        _ => "UPDATE store.session_takeovers SET next_attempt_at = now() - interval '1 hour' WHERE order_id = $1",
    };
    sqlx::query(sql).bind(order_id).execute(pool).await.unwrap();
}

/// A pending order with an open fake session; returns the order and session ids.
async fn open_at_fake(svc: &Service, pool: &PgPool) -> (String, String) {
    let (p, _) = fed_product(svc, pool, &unique("f"), 5).await;
    let who = user();
    let o = svc
        .start_checkout(who.clone(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let s = svc
        .begin_payment(who, o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    (o.id, session_id(&s.redirect_url))
}

#[tokio::test(flavor = "multi_thread")]
async fn begin_payment_moves_the_order_and_reservation_expiry_to_the_session_expiry() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    fake(&w.svc, &pool);
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let who = user();
    let o = w
        .svc
        .start_checkout(who.clone(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    for sql in [
        "UPDATE store.orders SET expires_at = expires_at - interval '5 minutes' WHERE id = $1",
        "UPDATE store.reservations SET expires_at = expires_at - interval '5 minutes' WHERE hold_id = $1",
    ] {
        sqlx::query(sql).bind(&o.id).execute(&pool).await.unwrap();
    }
    let s = w
        .svc
        .begin_payment(who, o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    let (left, reservation_gap, session_gap, shown): (f64, f64, f64, String) = sqlx::query_as(
        "SELECT extract(epoch FROM o.expires_at - now())::float8, \
                abs(extract(epoch FROM o.expires_at - r.expires_at))::float8, \
                abs(extract(epoch FROM o.expires_at - f.expires_at))::float8, \
                to_char(o.expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') \
           FROM store.orders o JOIN store.reservations r ON r.hold_id = o.id \
           JOIN store.fake_sessions f ON f.order_id = o.id WHERE o.id = $1",
    )
    .bind(&o.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let ttl = CHECKOUT_TTL.as_secs_f64();
    assert!(
        left > ttl - 10.0 && left <= ttl,
        "the order expires at now + CHECKOUT_TTL, {left}s left"
    );
    assert!(
        left > 31.0 * 60.0,
        "the session leaves Stripe's 30 min minimum a margin, {left}s left"
    );
    assert!(reservation_gap < 0.001, "the reservation moves with the order");
    assert!(session_gap < 0.001, "the provider session expires at the same instant");
    assert_eq!(s.expires_at, shown);
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mismatched_payment_is_refunded_by_its_payment_ref() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    let (id, session) = open_at_fake(&w.svc, &pool).await;
    sqlx::query("UPDATE store.fake_sessions SET amount = amount + 1 WHERE id = $1")
        .bind(&session)
        .execute(&pool)
        .await
        .unwrap();
    f.hosted_page(&session, FakeAction::Pay).await.unwrap();
    let query = StatusQuery {
        order_id: id.clone(),
        payment_ref: None,
    };
    let PaymentStatus::Paid(wrong) = f.status(&query).await.unwrap() else {
        panic!("the fake reports the session paid");
    };
    assert_eq!(w.svc.mark_paid(wrong.clone()).await.unwrap(), PaidOutcome::Mismatch);
    assert_eq!(w.svc.request_refund(&id).await.unwrap_err().status, Status::Conflict);
    w.svc.request_refund_payment("fake", &wrong.payment_ref).await.unwrap();
    make_due(&pool, "payment_jobs", &id).await;
    w.svc.drain_payment_jobs(1_000).await.unwrap();
    let state: String = sqlx::query_scalar("SELECT state FROM store.payment_jobs WHERE kind = 'refund' AND ref = $1")
        .bind(&wrong.payment_ref)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "done");
    let fake_state: String = sqlx::query_scalar("SELECT state FROM store.fake_sessions WHERE id = $1")
        .bind(&session)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(fake_state, "refunded", "the provider refunded the mismatched amount");
    let kept = order(&w.svc, &id).await;
    assert_eq!(kept.state, OrderState::Pending);
    assert!(reasons(&kept).is_empty(), "the refund clears the mismatch");
    let mismatches = count(
        &pool,
        "SELECT count(*) FROM store.payment_mismatches WHERE payment_ref = $1",
        &wrong.payment_ref,
    )
    .await;
    assert_eq!(mismatches, 0);
    assert_eq!(refunded_events(&pool, &id).await, 0);
    let late = serde_json::to_vec(&serde_json::json!({
        "event_id": unique("evt_"), "type": "refunded", "order_id": id, "payment_ref": wrong.payment_ref,
        "amount": wrong.amount, "currency": wrong.currency, "reversal_ref": format!("fr_{session}"),
    }))
    .unwrap();
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let hook = f.sign(&late, now).unwrap();
    w.svc.ingest_webhook("fake", &hook.headers, &hook.body).await.unwrap();
    let state: String = sqlx::query_scalar("SELECT state FROM store.payment_jobs WHERE kind = 'refund' AND ref = $1")
        .bind(&wrong.payment_ref)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "done");
    let deferred = count(
        &pool,
        "SELECT count(*) FROM store.early_reversals WHERE payment_ref = $1",
        &wrong.payment_ref,
    )
    .await;
    assert_eq!(deferred, 0, "a mismatch's refund is not waiting for a payment");
    assert_eq!(
        w.svc
            .request_refund_payment("fake", "fp_nothing")
            .await
            .unwrap_err()
            .status,
        Status::NotFound
    );
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unkeyed_fake_refuses_to_pay_sign_or_verify() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    fake(&w.svc, &pool);
    let (id, session) = open_at_fake(&w.svc, &pool).await;
    let unkeyed = FakeProvider::unkeyed(pool.clone(), "");
    assert!(!unkeyed.is_keyed());
    let refused = unkeyed.hosted_page(&session, FakeAction::Pay).await.unwrap_err();
    assert_eq!(refused.status, Status::Unavailable);
    let state: String = sqlx::query_scalar("SELECT state FROM store.fake_sessions WHERE id = $1")
        .bind(&session)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "open");
    assert!(unkeyed.sign(b"{}", 0).is_none());
    let keyed = FakeProvider::new(pool.clone(), b"test-secret", "")
        .sign(b"{}", 0)
        .unwrap();
    assert!(unkeyed.verify_webhook(&keyed.headers, &keyed.body).is_err());
    let chargeback = unkeyed.chargeback(&format!("fp_{session}")).await.unwrap_err();
    assert_eq!(chargeback.status, Status::Unavailable);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_signature_is_refused_with_no_inbox_row() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    fake(&w.svc, &pool);
    let (id, session) = open_at_fake(&w.svc, &pool).await;
    let event_id = unique("evt_");
    let body = serde_json::to_vec(&serde_json::json!({
        "event_id": event_id, "type": "paid", "order_id": id, "payment_ref": format!("fp_{session}"),
        "amount": 100, "currency": "PLN",
    }))
    .unwrap();
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let forged = FakeProvider::new(pool.clone(), b"another-secret", "")
        .sign(&body, now)
        .unwrap();
    let refused = w
        .svc
        .ingest_webhook("fake", &forged.headers, &forged.body)
        .await
        .unwrap_err();
    assert_eq!(refused.status, Status::Invalid);
    let genuine = FakeProvider::new(pool.clone(), b"test-secret", "")
        .sign(&body, now)
        .unwrap();
    let mut tampered = genuine.body.clone();
    tampered.extend_from_slice(b" ");
    let refused = w
        .svc
        .ingest_webhook("fake", &genuine.headers, &tampered)
        .await
        .unwrap_err();
    assert_eq!(refused.status, Status::Invalid);
    let rows = count(
        &pool,
        "SELECT count(*) FROM store.webhook_inbox WHERE event_id = $1",
        &event_id,
    )
    .await;
    assert_eq!(rows, 0);
    assert_eq!(order(&w.svc, &id).await.state, OrderState::Pending);
    assert_eq!(
        w.svc
            .ingest_webhook("nobody", &genuine.headers, &genuine.body)
            .await
            .unwrap_err()
            .status,
        Status::NotFound
    );
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_paid_event_twice_is_one_inbox_row_and_one_order_paid() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    let sink = Arc::new(Captured::default());
    f.set_sink(sink.clone());
    let (id, session) = open_at_fake(&w.svc, &pool).await;
    f.hosted_page(&session, FakeAction::Pay).await.unwrap();
    let paid = sink
        .0
        .lock()
        .unwrap()
        .pop()
        .expect("the hosted page sent the paid webhook");
    let first = w.svc.ingest_webhook("fake", &paid.headers, &paid.body).await.unwrap();
    let again = w.svc.ingest_webhook("fake", &paid.headers, &paid.body).await.unwrap();
    assert_eq!((first, again), (WebhookOutcome::Applied, WebhookOutcome::Duplicate));
    let rows = count(
        &pool,
        "SELECT count(*) FROM store.webhook_inbox WHERE order_id = $1",
        &id,
    )
    .await;
    assert_eq!(rows, 1);
    assert_eq!(paid_events(&pool, &id).await, 1);
    assert_eq!(order(&w.svc, &id).await.state, OrderState::Paid);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refunded_event_before_the_paid_one_ends_the_order_refunded() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    let sink = Arc::new(Captured::default());
    f.set_sink(sink.clone());
    let (id, session) = open_at_fake(&w.svc, &pool).await;
    f.hosted_page(&session, FakeAction::Pay).await.unwrap();
    let o = order(&w.svc, &id).await;
    f.refund(&RefundRequest {
        order_id: id.clone(),
        payment_ref: format!("fp_{session}"),
        amount: o.total,
        currency: o.currency.clone(),
        idempotency_key: unique("rk-"),
    })
    .await
    .unwrap();
    let (paid, refunded) = {
        let hooks = sink.0.lock().unwrap();
        assert_eq!(hooks.len(), 2, "a paid and a refunded webhook");
        (hooks[0].clone(), hooks[1].clone())
    };
    assert_eq!(
        w.svc
            .ingest_webhook("fake", &refunded.headers, &refunded.body)
            .await
            .unwrap(),
        WebhookOutcome::Applied
    );
    assert_eq!(
        order(&w.svc, &id).await.state,
        OrderState::Pending,
        "nothing to reverse yet"
    );
    w.svc.ingest_webhook("fake", &paid.headers, &paid.body).await.unwrap();
    assert_eq!(order(&w.svc, &id).await.state, OrderState::Refunded);
    assert_eq!(paid_events(&pool, &id).await, 1);
    assert_eq!(refunded_events(&pool, &id).await, 1);
    let left = count(
        &pool,
        "SELECT count(*) FROM store.early_reversals WHERE order_id = $1",
        &id,
    )
    .await;
    assert_eq!(left, 0, "the recorded reversal was applied");
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reconcile_moves_a_pending_order_whose_provider_says_paid() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    let (id, session) = open_at_fake(&w.svc, &pool).await;
    f.hosted_page(&session, FakeAction::Pay).await.unwrap();
    assert_eq!(
        order(&w.svc, &id).await.state,
        OrderState::Pending,
        "the webhook was lost"
    );
    let mut conn = pool.acquire().await.unwrap();
    queue_reconcile_on(&mut conn, None).await.unwrap();
    drop(conn);
    make_due(&pool, "payment_checks", &id).await;
    w.svc.drain_payment_checks(100_000).await.unwrap();
    assert_eq!(order(&w.svc, &id).await.state, OrderState::Paid);
    assert_eq!(paid_events(&pool, &id).await, 1);
    let left = count(
        &pool,
        "SELECT count(*) FROM store.payment_checks WHERE order_id = $1",
        &id,
    )
    .await;
    assert_eq!(left, 0);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_in_flight_when_the_retries_run_out_stays_pending() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    w.svc.add_provider(Arc::new(Slow)).unwrap();
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let o = w
        .svc
        .start_checkout(user(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let paid = VerifiedPayment {
        order_id: o.id.clone(),
        provider: "slow".into(),
        payment_ref: unique("sp-"),
        amount: o.total,
        currency: o.currency.clone(),
        method: None,
        session_id: None,
    };
    assert_eq!(w.svc.mark_paid(paid).await.unwrap(), PaidOutcome::Paid);
    w.svc.request_refund(&o.id).await.unwrap();
    sqlx::query(
        "UPDATE store.payment_jobs SET attempts = $2, next_attempt_at = now() - interval '1 hour' WHERE order_id = $1",
    )
    .bind(&o.id)
    .bind(MAX_JOB_ATTEMPTS - 1)
    .execute(&pool)
    .await
    .unwrap();
    let job = w.svc.claim_job().await.unwrap().expect("the refund job is due first");
    assert_eq!((job.order_id.as_str(), job.attempts), (o.id.as_str(), MAX_JOB_ATTEMPTS));
    let outcome = w.svc.attempt_job(&job).await;
    assert!(matches!(outcome, JobOutcome::InFlight(_)), "{outcome:?}");
    w.svc.record_job(&job, outcome).await.unwrap();
    let state: String = sqlx::query_scalar("SELECT state FROM store.payment_jobs WHERE order_id = $1")
        .bind(&o.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "pending");
    assert!(reasons(&order(&w.svc, &o.id).await).is_empty(), "no refund_failed");
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reconcile_expires_a_session_never_recorded_after_a_take_over() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    w.svc.add_provider(Arc::new(Slow)).unwrap();
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let who = user();
    let o = w
        .svc
        .start_checkout(who.clone(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    sqlx::query("INSERT INTO store.payment_sessions (order_id, provider) VALUES ($1, 'fake')")
        .bind(&o.id)
        .execute(&pool)
        .await
        .unwrap();
    let orphan = f
        .create_checkout(
            &CheckoutOrder {
                order_id: o.id.clone(),
                currency: o.currency.clone(),
                amount: o.total,
                return_url: None,
                method: None,
            },
            SystemTime::now() + Duration::from_secs(600),
        )
        .await
        .unwrap();
    w.svc
        .begin_payment(who, o.id.clone(), "slow".into(), None, None)
        .await
        .unwrap();
    make_due(&pool, "session_takeovers", &o.id).await;
    w.svc.drain_takeovers(1_000).await.unwrap();
    let left = count(
        &pool,
        "SELECT count(*) FROM store.session_takeovers WHERE order_id = $1",
        &o.id,
    )
    .await;
    assert_eq!(left, 0);
    make_due(&pool, "payment_jobs", &o.id).await;
    w.svc.drain_payment_jobs(1_000).await.unwrap();
    let state: String = sqlx::query_scalar("SELECT state FROM store.fake_sessions WHERE id = $1")
        .bind(&orphan.session_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "expired");
    cleanup(&pool, &o.id).await;
}

async fn taken_over_by_slow(svc: &Service, pool: &PgPool, f: &FakeProvider) -> (String, String) {
    let (p, _) = fed_product(svc, pool, &unique("f"), 5).await;
    let who = user();
    let o = svc
        .start_checkout(who.clone(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    sqlx::query("INSERT INTO store.payment_sessions (order_id, provider) VALUES ($1, 'fake')")
        .bind(&o.id)
        .execute(pool)
        .await
        .unwrap();
    let orphan = f
        .create_checkout(
            &CheckoutOrder {
                order_id: o.id.clone(),
                currency: o.currency.clone(),
                amount: o.total,
                return_url: None,
                method: None,
            },
            SystemTime::now() + Duration::from_secs(600),
        )
        .await
        .unwrap();
    svc.begin_payment(who, o.id.clone(), "slow".into(), None, None)
        .await
        .unwrap();
    (o.id, orphan.session_id)
}

async fn paid_at_fake(f: &FakeProvider, order_id: &str, session: &str) -> VerifiedPayment {
    f.hosted_page(session, FakeAction::Pay).await.unwrap();
    let query = StatusQuery {
        order_id: order_id.to_owned(),
        payment_ref: None,
    };
    let PaymentStatus::Paid(fact) = f.status(&query).await.unwrap() else {
        panic!("the fake reports the session paid");
    };
    fact
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_payment_on_a_paid_order_is_a_mismatch_and_is_refunded() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    w.svc.add_provider(Arc::new(Slow)).unwrap();
    let (id, orphan) = taken_over_by_slow(&w.svc, &pool, &f).await;
    let o = order(&w.svc, &id).await;
    let at_slow = VerifiedPayment {
        order_id: id.clone(),
        provider: "slow".into(),
        payment_ref: unique("sp-"),
        amount: o.total,
        currency: o.currency.clone(),
        method: None,
        session_id: None,
    };
    assert_eq!(w.svc.mark_paid(at_slow).await.unwrap(), PaidOutcome::Paid);
    let at_fake = paid_at_fake(&f, &id, &orphan).await;
    assert_eq!(w.svc.mark_paid(at_fake.clone()).await.unwrap(), PaidOutcome::Mismatch);
    let o = order(&w.svc, &id).await;
    assert_eq!(o.state, OrderState::Paid);
    assert!(reasons(&o).contains(&AttentionReason::PaymentMismatch));
    w.svc
        .request_refund_payment("fake", &at_fake.payment_ref)
        .await
        .unwrap();
    w.svc.drain_payment_jobs(1_000).await.unwrap();
    let state: String = sqlx::query_scalar("SELECT state FROM store.fake_sessions WHERE id = $1")
        .bind(&orphan)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "refunded");
    assert_eq!(order(&w.svc, &id).await.state, OrderState::Paid);
    assert_eq!(paid_events(&pool, &id).await, 1);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_at_one_provider_expires_the_session_open_at_the_other() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    w.svc.add_provider(Arc::new(Slow)).unwrap();
    let (id, orphan) = taken_over_by_slow(&w.svc, &pool, &f).await;
    let at_fake = paid_at_fake(&f, &id, &orphan).await;
    assert_eq!(w.svc.mark_paid(at_fake).await.unwrap(), PaidOutcome::Paid);
    let job: Option<(String, String)> =
        sqlx::query_as("SELECT provider, ref FROM store.payment_jobs WHERE kind = 'expire_checkout' AND order_id = $1")
            .bind(&id)
            .fetch_optional(&pool)
            .await
            .unwrap();
    assert_eq!(job, Some(("slow".to_owned(), format!("slow-{id}"))));
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_after_the_sweep_cancelled_with_the_webhook_lost_revives_the_order() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    let (id, session) = open_at_fake(&w.svc, &pool).await;
    sqlx::query("UPDATE store.orders SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    while cancel_expired_on(&mut conn, 256).await.unwrap() > 0 {}
    drop(conn);
    assert_eq!(order(&w.svc, &id).await.state, OrderState::Cancelled);
    f.hosted_page(&session, FakeAction::Pay).await.unwrap();
    for _ in 0..2 {
        make_due(&pool, "payment_jobs", &id).await;
        w.svc.reconcile_pass(1_000).await.unwrap();
    }
    let o = order(&w.svc, &id).await;
    assert_eq!(o.state, OrderState::Paid);
    assert!(reasons(&o).contains(&AttentionReason::PaidAfterCancel));
    assert_eq!(paid_events(&pool, &id).await, 1);
    let state: String =
        sqlx::query_scalar("SELECT state FROM store.payment_jobs WHERE kind = 'expire_checkout' AND order_id = $1")
            .bind(&id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(state, "done");
    cleanup(&pool, &id).await;
}
