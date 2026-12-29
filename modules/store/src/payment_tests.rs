use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use opsapi::{Error, Identity, Status};
use sqlx::PgPool;
use storeapi::{AttentionReason, OrderState};
use storeevents::RefundReason;
use testdb::test_pool;

use crate::order_tests::{
    available, cleanup, committed, fed_product, level, line, order, paid_events, payment, reasons, user, wired,
};
use crate::orders::cancel_expired_on;
use crate::partial_refund_worker::ClaimedRefund;
use crate::payments::{
    CheckoutOrder, PaymentProvider, PaymentStatus, ProviderError, ProviderFact, ProviderSession, RefundRequest,
    SignedWebhook, StatusQuery, VerifiedEvent, WebhookSink,
};
use crate::refunds::{auto_refund_after, ClaimedJob, JobOutcome, Lane};
use crate::returned_payments::ReturnedPayment;
use crate::tests::{unique, DB_LOCK};
use crate::{FakeAction, FakeProvider, PaidOutcome, ReversalOutcome, Service, VerifiedPayment, VerifiedReversal};

/// The passes over the refunds at payment providers.
impl Service {
    pub(crate) async fn drain_payment_jobs(&self, max: usize) -> Result<usize, Error> {
        self.drain_payment_jobs_of(Lane::Providers, max).await
    }

    pub(crate) async fn claim_job(&self) -> Result<Option<ClaimedJob>, Error> {
        self.claim_job_of(Lane::Providers).await
    }

    pub(crate) async fn drain_partial_refunds(&self, max: usize) -> Result<usize, Error> {
        self.drain_partial_refunds_of(Lane::Providers, max).await
    }

    pub(crate) async fn claim_partial_refund(&self) -> Result<Option<ClaimedRefund>, Error> {
        self.claim_partial_refund_of(Lane::Providers).await
    }

    pub(crate) async fn drain_returned_payments(&self, max: usize) -> Result<usize, Error> {
        self.drain_returned_payments_of(Lane::Providers, max).await
    }

    pub(crate) async fn claim_returned_payment(&self) -> Result<Option<ReturnedPayment>, Error> {
        self.claim_returned_payment_of(Lane::Providers).await
    }
}

struct Other;

#[async_trait]
impl PaymentProvider for Other {
    fn name(&self) -> &str {
        "other"
    }

    async fn create_checkout(&self, order: &CheckoutOrder, _: SystemTime) -> Result<ProviderSession, ProviderError> {
        Ok(ProviderSession {
            session_id: format!("other-{}", order.order_id),
            redirect_url: format!("http://other.test/{}", order.order_id),
        })
    }

    async fn expire_checkout(&self, _: &str) -> Result<(), ProviderError> {
        Ok(())
    }

    fn verify_webhook(&self, _: &[(String, String)], _: &[u8]) -> Result<Option<VerifiedEvent>, ProviderError> {
        Err(ProviderError::Rejected("unsigned".into()))
    }

    async fn refund(&self, _: &RefundRequest) -> Result<String, ProviderError> {
        Err(ProviderError::Rejected("no refunds".into()))
    }

    async fn status(&self, _: &StatusQuery) -> Result<PaymentStatus, ProviderError> {
        Ok(PaymentStatus::Open)
    }

    async fn session_status(&self, _: &str, _: &str) -> Result<PaymentStatus, ProviderError> {
        Ok(PaymentStatus::Open)
    }
}

struct Down;

#[async_trait]
impl PaymentProvider for Down {
    fn name(&self) -> &str {
        "down"
    }

    async fn create_checkout(&self, _: &CheckoutOrder, _: SystemTime) -> Result<ProviderSession, ProviderError> {
        Err(ProviderError::Unavailable("down".into()))
    }

    async fn expire_checkout(&self, _: &str) -> Result<(), ProviderError> {
        Err(ProviderError::Unavailable("down".into()))
    }

    fn verify_webhook(&self, _: &[(String, String)], _: &[u8]) -> Result<Option<VerifiedEvent>, ProviderError> {
        Err(ProviderError::Rejected("unsigned".into()))
    }

    async fn refund(&self, _: &RefundRequest) -> Result<String, ProviderError> {
        Err(ProviderError::Unavailable("down".into()))
    }

    async fn status(&self, _: &StatusQuery) -> Result<PaymentStatus, ProviderError> {
        Err(ProviderError::Unavailable("down".into()))
    }

    async fn session_status(&self, _: &str, _: &str) -> Result<PaymentStatus, ProviderError> {
        Err(ProviderError::Unavailable("down".into()))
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

pub(crate) fn fake(svc: &Service, pool: &PgPool) -> Arc<FakeProvider> {
    let f = Arc::new(FakeProvider::new(pool.clone(), b"test-secret", "http://shop.test"));
    svc.add_provider(f.clone()).unwrap();
    f
}

pub(crate) fn session_id(redirect_url: &str) -> String {
    redirect_url.rsplit('/').next().unwrap().to_owned()
}

async fn refunded_events(pool: &PgPool, order_id: &str) -> i64 {
    asyncevents::testing::events_count(pool, "store.order_refunded", "order_id", order_id)
        .await
        .unwrap()
}

pub(crate) async fn fake_state(pool: &PgPool, order_id: &str) -> String {
    sqlx::query_scalar("SELECT state FROM store.fake_sessions WHERE order_id = $1")
        .bind(order_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

pub(crate) async fn job_state(pool: &PgPool, kind: &str, order_id: &str) -> Option<String> {
    sqlx::query_scalar("SELECT state FROM store.payment_jobs WHERE kind = $1 AND order_id = $2")
        .bind(kind)
        .bind(order_id)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn expire_now(pool: &PgPool, order_id: &str) {
    sqlx::query("UPDATE store.orders SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    while cancel_expired_on(&mut conn, 256).await.unwrap() > 0 {}
}

/// A fed order paid through the fake: begin payment, the hosted page, and the paid fact
/// the provider's `status()` answers.
async fn paid_through_fake(svc: &Service, f: &FakeProvider, who: Identity, product: &str) -> (String, VerifiedPayment) {
    let o = svc
        .start_checkout(who.clone(), vec![line(product, 1)], unique("k-"))
        .await
        .unwrap();
    let s = svc
        .begin_payment(who, o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    f.hosted_page(&session_id(&s.redirect_url), FakeAction::Pay)
        .await
        .unwrap();
    let query = StatusQuery {
        order_id: o.id.clone(),
        payment_ref: None,
    };
    let PaymentStatus::Paid(fact) = f.status(&query).await.unwrap() else {
        panic!("the fake reports the session paid");
    };
    assert_eq!(svc.mark_paid(fact.clone()).await.unwrap(), PaidOutcome::Paid);
    (o.id, fact)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_order_paid_while_short_carries_both_reasons() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let source = unique("f");
    let (p, r) = fed_product(&w.svc, &pool, &source, 1).await;
    let o = w
        .svc
        .start_checkout(user(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    expire_now(&pool, &o.id).await;
    w.svc
        .set_stock(source.clone(), vec![level(&r, 0, 2)], Vec::new())
        .await
        .unwrap();
    assert_eq!(
        w.svc.mark_paid(payment(&o)).await.unwrap(),
        PaidOutcome::PaidAfterCancel
    );
    let revived = order(&w.svc, &o.id).await;
    assert_eq!(revived.state, OrderState::Paid);
    assert_eq!(
        reasons(&revived),
        vec![AttentionReason::OutOfStock, AttentionReason::PaidAfterCancel]
    );
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mismatched_payment_flags_the_order_and_leaves_it_unpaid() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let o = w
        .svc
        .start_checkout(user(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let wrong = VerifiedPayment {
        amount: o.total + 1,
        ..payment(&o)
    };
    assert_eq!(w.svc.mark_paid(wrong.clone()).await.unwrap(), PaidOutcome::Mismatch);
    assert_eq!(w.svc.mark_paid(wrong.clone()).await.unwrap(), PaidOutcome::Mismatch);
    let flagged = order(&w.svc, &o.id).await;
    assert_eq!(flagged.state, OrderState::Pending);
    assert_eq!(reasons(&flagged), vec![AttentionReason::PaymentMismatch]);
    assert_eq!(paid_events(&pool, &o.id).await, 0);
    assert!(!committed(&pool, &o.id, &p).await);
    let kept: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM store.payment_mismatches WHERE provider = $1 AND payment_ref = $2 AND amount = $3",
    )
    .bind(&wrong.provider)
    .bind(&wrong.payment_ref)
    .bind(wrong.amount)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, 1, "the fact is kept once for the operator's refund");
    let other_currency = VerifiedPayment {
        currency: "EUR".into(),
        ..payment(&o)
    };
    assert_eq!(w.svc.mark_paid(other_currency).await.unwrap(), PaidOutcome::Mismatch);
    assert_eq!(order(&w.svc, &o.id).await.state, OrderState::Pending);
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn begin_payment_holds_one_session_per_order() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    fake(&w.svc, &pool);
    w.svc.add_provider(Arc::new(Other)).unwrap();
    assert_eq!(w.svc.provider_names(), vec!["fake".to_string(), "other".to_string()]);
    assert_eq!(
        w.svc.add_provider(Arc::new(Other)).unwrap_err().status,
        Status::Invalid,
        "a name is registered once"
    );
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let who = user();
    let o = w
        .svc
        .start_checkout(who.clone(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let first = w
        .svc
        .begin_payment(who.clone(), o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    let again = w
        .svc
        .begin_payment(who.clone(), o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    assert_eq!(first, again);
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM store.fake_sessions WHERE order_id = $1")
        .bind(&o.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(sessions, 1);
    let other = w
        .svc
        .begin_payment(who.clone(), o.id.clone(), "other".into(), None, None)
        .await
        .unwrap_err();
    assert_eq!(other.status, Status::Conflict);
    let stranger = w
        .svc
        .begin_payment(user(), o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap_err();
    assert_eq!(stranger.status, Status::NotFound);
    let unknown = w
        .svc
        .begin_payment(who.clone(), o.id.clone(), "nope".into(), None, None)
        .await
        .unwrap_err();
    assert_eq!(unknown.status, Status::Invalid);
    assert_eq!(w.svc.mark_paid(payment(&o)).await.unwrap(), PaidOutcome::Paid);
    let paid = w
        .svc
        .begin_payment(who, o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap_err();
    assert_eq!(paid.status, Status::Conflict, "a paid order is not pending");
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_expires_the_provider_session() {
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
    w.svc
        .begin_payment(who, o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    expire_now(&pool, &o.id).await;
    assert_eq!(
        job_state(&pool, "expire_checkout", &o.id).await.as_deref(),
        Some("pending")
    );
    assert_eq!(fake_state(&pool, &o.id).await, "open");
    w.svc.drain_payment_jobs(1_000).await.unwrap();
    assert_eq!(
        job_state(&pool, "expire_checkout", &o.id).await.as_deref(),
        Some("done")
    );
    assert_eq!(fake_state(&pool, &o.id).await, "expired");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_survives_a_worker_crash_between_call_and_record() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let (id, _) = paid_through_fake(&w.svc, &f, user(), &p).await;
    assert!(committed(&pool, &id, &p).await);
    assert_eq!(available(&w.svc, &p).await, 4);
    w.svc.request_refund(&id).await.unwrap();
    sqlx::query("UPDATE store.payment_jobs SET next_attempt_at = now() - interval '1 hour' WHERE order_id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    let job = w.svc.claim_job().await.unwrap().expect("the refund job is due first");
    assert_eq!(job.order_id, id);
    assert!(matches!(w.svc.attempt_job(&job).await, JobOutcome::Verified(_)));
    drop(job);
    assert_eq!(fake_state(&pool, &id).await, "refunded", "the provider refunded");
    assert_eq!(order(&w.svc, &id).await.state, OrderState::Paid, "nothing was recorded");
    sqlx::query("UPDATE store.payment_jobs SET next_attempt_at = now() WHERE order_id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    w.svc.drain_payment_jobs(1_000).await.unwrap();
    assert_eq!(job_state(&pool, "refund", &id).await.as_deref(), Some("done"));
    let refunded = order(&w.svc, &id).await;
    assert_eq!(refunded.state, OrderState::Refunded);
    assert_eq!(refunded_events(&pool, &id).await, 1);
    assert!(
        !committed(&pool, &id, &p).await,
        "the refund releases the committed line"
    );
    assert_eq!(available(&w.svc, &p).await, 5);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chargeback_is_one_event_per_reason_and_the_webhook_verifies() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    let sink = Arc::new(Captured::default());
    f.set_sink(sink.clone());
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let (id, paid) = paid_through_fake(&w.svc, &f, user(), &p).await;
    let hooks = sink.0.lock().unwrap().clone();
    assert_eq!(hooks.len(), 1, "the hosted page sent the paid webhook");
    let verified = f.verify_webhook(&hooks[0].headers, &hooks[0].body).unwrap().unwrap();
    assert_eq!(verified.fact, ProviderFact::Paid(paid.clone()));
    let mut tampered = hooks[0].body.clone();
    tampered.push(b' ');
    assert!(f.verify_webhook(&hooks[0].headers, &tampered).is_err());
    let hook = f.chargeback(&paid.payment_ref).await.unwrap();
    let Some(VerifiedEvent {
        fact: ProviderFact::Reversed(reversal),
        ..
    }) = f.verify_webhook(&hook.headers, &hook.body).unwrap()
    else {
        panic!("a chargeback webhook verifies as a reversal");
    };
    assert_eq!(reversal.reason, RefundReason::Chargeback);
    assert_eq!(
        w.svc.apply_reversal(&reversal).await.unwrap(),
        ReversalOutcome::Reversed
    );
    assert_eq!(
        w.svc.apply_reversal(&reversal).await.unwrap(),
        ReversalOutcome::Unchanged
    );
    let stranger = VerifiedReversal {
        payment_ref: "fp_other".into(),
        reason: RefundReason::Refund,
        ..reversal.clone()
    };
    assert_eq!(
        w.svc.apply_reversal(&stranger).await.unwrap(),
        ReversalOutcome::NotThisPayment
    );
    assert_eq!(order(&w.svc, &id).await.state, OrderState::Chargeback);
    assert_eq!(refunded_events(&pool, &id).await, 1);
    assert!(!committed(&pool, &id, &p).await);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_refund_fires_only_past_the_threshold_and_only_when_set() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let source = unique("f");
    let (p, r) = fed_product(&w.svc, &pool, &source, 2).await;
    let old = w
        .svc
        .start_checkout(user(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let new = w
        .svc
        .start_checkout(user(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    w.svc.mark_paid(payment(&old)).await.unwrap();
    w.svc.mark_paid(payment(&new)).await.unwrap();
    w.svc
        .set_stock(source, vec![level(&r, 0, 2)], Vec::new())
        .await
        .unwrap();
    for (id, ago) in [(&old.id, "3 hours"), (&new.id, "30 minutes")] {
        assert_eq!(reasons(&order(&w.svc, id).await), vec![AttentionReason::OutOfStock]);
        sqlx::query("UPDATE store.order_attention SET since = now() - $2::interval WHERE order_id = $1")
            .bind(id)
            .bind(ago)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(w.svc.request_auto_refunds_after(None).await.unwrap(), 0);
    assert_eq!(
        job_state(&pool, "refund", &old.id).await,
        None,
        "off when the env is unset"
    );
    w.svc
        .request_auto_refunds_after(Some(Duration::from_secs(3600)))
        .await
        .unwrap();
    assert_eq!(job_state(&pool, "refund", &old.id).await.as_deref(), Some("pending"));
    assert_eq!(
        job_state(&pool, "refund", &new.id).await,
        None,
        "not past the threshold"
    );
    assert_eq!(auto_refund_after(None).unwrap(), None);
    assert_eq!(auto_refund_after(Some(" ")).unwrap(), None);
    assert_eq!(auto_refund_after(Some("2")).unwrap(), Some(Duration::from_secs(7200)));
    assert!(auto_refund_after(Some("0")).is_err());
    assert!(auto_refund_after(Some("1.5")).is_err());
    sqlx::query("DELETE FROM store.payment_jobs WHERE order_id = ANY ($1)")
        .bind(vec![old.id.clone(), new.id.clone()])
        .execute(&pool)
        .await
        .unwrap();
    cleanup(&pool, &old.id).await;
    cleanup(&pool, &new.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn report_fulfilled_twice_with_one_key_is_one_transition() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let o = w
        .svc
        .start_checkout(user(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let early = w
        .svc
        .report_fulfilled(o.id.clone(), "shipping".into(), "k1".into())
        .await
        .unwrap_err();
    assert_eq!(early.status, Status::Conflict, "a pending order is not fulfilled");
    w.svc.mark_paid(payment(&o)).await.unwrap();
    w.svc
        .report_fulfilled(o.id.clone(), "shipping".into(), "k1".into())
        .await
        .unwrap();
    w.svc
        .report_fulfilled(o.id.clone(), "shipping".into(), "k1".into())
        .await
        .unwrap();
    let other = w
        .svc
        .report_fulfilled(o.id.clone(), "shipping".into(), "k2".into())
        .await
        .unwrap_err();
    assert_eq!(other.status, Status::Conflict);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM store.fulfillments WHERE order_id = $1")
        .bind(&o.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    assert_eq!(order(&w.svc, &o.id).await.state, OrderState::Fulfilled);
    let unknown = w
        .svc
        .report_fulfilled(unique("o-"), "shipping".into(), "k1".into())
        .await
        .unwrap_err();
    assert_eq!(unknown.status, Status::NotFound);
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_checkout_does_not_block_another_provider() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    fake(&w.svc, &pool);
    w.svc.add_provider(Arc::new(Down)).unwrap();
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let who = user();
    let o = w
        .svc
        .start_checkout(who.clone(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let down = w
        .svc
        .begin_payment(who.clone(), o.id.clone(), "down".into(), None, None)
        .await
        .unwrap_err();
    assert_eq!(down.status, Status::Unavailable);
    let session = w
        .svc
        .begin_payment(who, o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    assert_eq!(session.provider, "fake");
    let held: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT provider, session_id FROM store.payment_sessions WHERE order_id = $1")
            .bind(&o.id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].0, "fake");
    assert!(held[0].1.is_some());
    assert_eq!(fake_state(&pool, &o.id).await, "open");
    cleanup(&pool, &o.id).await;
}

async fn provider_refunds(pool: &PgPool, order_id: &str) -> Vec<Option<String>> {
    sqlx::query_scalar(
        "SELECT r.rejected FROM store.fake_refunds r JOIN store.fake_sessions s ON s.id = r.session_id \
          WHERE s.order_id = $1 ORDER BY r.created_at",
    )
    .bind(order_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_refund_requested_again_uses_a_new_key() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let (id, _) = paid_through_fake(&w.svc, &f, user(), &p).await;
    let shift = |by: i64| {
        sqlx::query("UPDATE store.fake_sessions SET amount = amount + $2 WHERE order_id = $1")
            .bind(id.clone())
            .bind(by)
            .execute(&pool)
    };
    shift(1).await.unwrap();
    w.svc.request_refund(&id).await.unwrap();
    w.svc.drain_payment_jobs(1_000).await.unwrap();
    assert_eq!(job_state(&pool, "refund", &id).await.as_deref(), Some("parked"));
    assert_eq!(fake_state(&pool, &id).await, "paid");
    shift(-1).await.unwrap();
    w.svc.request_refund(&id).await.unwrap();
    w.svc.drain_payment_jobs(1_000).await.unwrap();
    assert_eq!(job_state(&pool, "refund", &id).await.as_deref(), Some("done"));
    assert_eq!(order(&w.svc, &id).await.state, OrderState::Refunded);
    assert_eq!(refunded_events(&pool, &id).await, 1);
    let answers = provider_refunds(&pool, &id).await;
    assert_eq!(answers.len(), 2, "each request round has its own key");
    assert!(answers[0].is_some() && answers[1].is_none());
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_that_landed_before_parking_is_recorded_without_a_second_refund() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let (id, _) = paid_through_fake(&w.svc, &f, user(), &p).await;
    w.svc.request_refund(&id).await.unwrap();
    sqlx::query("UPDATE store.payment_jobs SET next_attempt_at = now() - interval '1 hour' WHERE order_id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    let job = w.svc.claim_job().await.unwrap().expect("the refund job is due first");
    assert_eq!(job.order_id, id);
    assert!(matches!(w.svc.attempt_job(&job).await, JobOutcome::Verified(_)));
    drop(job);
    sqlx::query("UPDATE store.payment_jobs SET state = 'parked' WHERE order_id = $1 AND kind = 'refund'")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    w.svc.request_refund(&id).await.unwrap();
    w.svc.drain_payment_jobs(1_000).await.unwrap();
    assert_eq!(job_state(&pool, "refund", &id).await.as_deref(), Some("done"));
    assert_eq!(order(&w.svc, &id).await.state, OrderState::Refunded);
    assert_eq!(refunded_events(&pool, &id).await, 1);
    assert_eq!(
        provider_refunds(&pool, &id).await,
        vec![None],
        "one refund at the provider"
    );
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_fake_status_is_the_combined_answer_over_the_orders_sessions() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let who = user();
    let o = w
        .svc
        .start_checkout(who.clone(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let query = StatusQuery {
        order_id: o.id.clone(),
        payment_ref: None,
    };
    let first = w
        .svc
        .begin_payment(who, o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    let first_id = session_id(&first.redirect_url);
    assert_eq!(f.status(&query).await.unwrap(), PaymentStatus::Open);
    f.expire_checkout(&first_id).await.unwrap();
    assert_eq!(f.status(&query).await.unwrap(), PaymentStatus::Expired);

    let checkout = CheckoutOrder {
        order_id: o.id.clone(),
        currency: o.currency.clone(),
        amount: o.total,
        return_url: None,
        method: None,
    };
    let expires = SystemTime::now() + Duration::from_secs(600);
    let second = f.create_checkout(&checkout, expires).await.unwrap();
    assert_ne!(second.session_id, first_id);
    assert_eq!(f.create_checkout(&checkout, expires).await.unwrap(), second);
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM store.fake_sessions WHERE order_id = $1")
        .bind(&o.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(sessions, 2);
    assert_eq!(
        f.status(&query).await.unwrap(),
        PaymentStatus::Open,
        "an expired session beside an open one is not expired"
    );

    f.hosted_page(&second.session_id, FakeAction::Pay).await.unwrap();
    let PaymentStatus::Paid(fact) = f.status(&query).await.unwrap() else {
        panic!("a paid session makes the order paid");
    };
    assert_eq!(fact.payment_ref, format!("fp_{}", second.session_id));
    assert_eq!(fact.amount, o.total);
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_of_two_paid_sessions_is_refunded_by_its_own_status() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let who = user();
    let o = w
        .svc
        .start_checkout(who.clone(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let first = w
        .svc
        .begin_payment(who, o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    let first_id = session_id(&first.redirect_url);
    f.hosted_page(&first_id, FakeAction::Pay).await.unwrap();
    let checkout = CheckoutOrder {
        order_id: o.id.clone(),
        currency: o.currency.clone(),
        amount: o.total,
        return_url: None,
        method: None,
    };
    let second = f
        .create_checkout(&checkout, SystemTime::now() + Duration::from_secs(600))
        .await
        .unwrap();
    assert_ne!(second.session_id, first_id);
    f.hosted_page(&second.session_id, FakeAction::Pay).await.unwrap();

    let PaymentStatus::Paid(a) = f
        .status(&StatusQuery {
            order_id: o.id.clone(),
            payment_ref: None,
        })
        .await
        .unwrap()
    else {
        panic!("the first session is paid");
    };
    assert_eq!(a.payment_ref, format!("fp_{first_id}"));
    let b = VerifiedPayment {
        payment_ref: format!("fp_{}", second.session_id),
        ..a.clone()
    };
    assert_eq!(w.svc.mark_paid(a.clone()).await.unwrap(), PaidOutcome::Paid);
    assert_eq!(w.svc.mark_paid(b.clone()).await.unwrap(), PaidOutcome::Mismatch);

    w.svc.request_refund(&o.id).await.unwrap();
    w.svc.request_refund_payment("fake", &b.payment_ref).await.unwrap();
    w.svc.drain_payment_jobs(1_000).await.unwrap();
    for paid in [&a, &b] {
        let state: String =
            sqlx::query_scalar("SELECT state FROM store.payment_jobs WHERE kind = 'refund' AND ref = $1")
                .bind(&paid.payment_ref)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(state, "done", "the refund of {} is verified", paid.payment_ref);
    }
    let sessions: Vec<String> =
        sqlx::query_scalar("SELECT state FROM store.fake_sessions WHERE order_id = $1 ORDER BY created_at, id")
            .bind(&o.id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(sessions, vec!["refunded", "refunded"]);
    assert_eq!(order(&w.svc, &o.id).await.state, OrderState::Refunded);
    cleanup(&pool, &o.id).await;
}
