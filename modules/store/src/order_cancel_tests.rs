use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use opsapi::{Identity, Status};
use sqlx::PgPool;
use storeapi::{AttentionReason, Order, OrderState};
use testdb::test_pool;
use tokio::sync::Semaphore;

use crate::order_tests::{
    available, cleanup, committed, fed_product, line, order, paid_events, payment, reasons, user, wired, Wired,
};
use crate::payment_tests::{fake, fake_state, job_state, session_id};
use crate::payments::{
    CheckoutOrder, PaymentProvider, PaymentStatus, ProviderError, ProviderSession, RefundRequest, StatusQuery,
    VerifiedEvent,
};
use crate::tests::{unique, DB_LOCK};
use crate::{FakeAction, PaidOutcome};

/// Opens a new session per call and answers only once the test lets it.
struct Slow {
    opened: Semaphore,
    answer: Semaphore,
    calls: AtomicUsize,
    expired: Mutex<Vec<String>>,
}

impl Slow {
    fn new() -> Arc<Slow> {
        Arc::new(Slow {
            opened: Semaphore::new(0),
            answer: Semaphore::new(0),
            calls: AtomicUsize::new(0),
            expired: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl PaymentProvider for Slow {
    fn name(&self) -> &str {
        "slow"
    }

    async fn create_checkout(&self, order: &CheckoutOrder, _: SystemTime) -> Result<ProviderSession, ProviderError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        self.opened.add_permits(1);
        self.answer.acquire().await.unwrap().forget();
        Ok(ProviderSession {
            session_id: format!("{}-{n}", order.order_id),
            redirect_url: format!("http://slow.test/{n}"),
        })
    }

    async fn expire_checkout(&self, session_id: &str) -> Result<(), ProviderError> {
        self.expired.lock().unwrap().push(session_id.to_owned());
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

async fn placed(w: &Wired, who: &Identity, product: &str, quantity: i64) -> Order {
    w.svc
        .start_checkout(who.clone(), vec![line(product, quantity)], unique("k-"))
        .await
        .unwrap()
}

async fn holds(pool: &PgPool, order_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM store.reservations WHERE hold_id = $1")
        .bind(order_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Long enough for a spawned call to reach the order's lock.
const REACHES_THE_LOCK: Duration = Duration::from_millis(500);

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_while_the_provider_opens_the_session_expires_every_session_it_makes() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let slow = Slow::new();
    w.svc.add_provider(slow.clone()).unwrap();
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 1).await;
    let who = user();
    let o = placed(&w, &who, &p, 1).await;
    let begin = || {
        let (svc, who, id) = (w.svc.clone(), who.clone(), o.id.clone());
        tokio::spawn(async move { svc.begin_payment(who, id, "slow".into(), None, None).await })
    };
    let calls = [begin(), begin()];
    let _ = slow.opened.acquire_many(2).await.unwrap();

    let cancelled = w.svc.cancel_order(who.clone(), o.id.clone()).await.unwrap();
    assert_eq!(cancelled.state, OrderState::Cancelled);
    assert_eq!(job_state(&pool, "expire_checkout", &o.id).await, None, "no session yet");
    slow.answer.add_permits(2);
    for call in calls {
        let e = call.await.unwrap().unwrap_err();
        assert_eq!(e.status, Status::Conflict);
    }
    w.svc.drain_payment_jobs(1_000).await.unwrap();
    let mut expired = slow.expired.lock().unwrap().clone();
    expired.retain(|id| id.starts_with(&o.id));
    expired.sort();
    assert_eq!(expired, [format!("{}-0", o.id), format!("{}-1", o.id)]);
    assert_eq!(order(&w.svc, &o.id).await.state, OrderState::Cancelled);
    assert_eq!(available(&w.svc, &p).await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_frees_the_stock_expires_the_session_and_can_be_repeated() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    fake(&w.svc, &pool);
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 2).await;
    let who = user();
    let o = placed(&w, &who, &p, 2).await;
    let other = placed(&w, &who, &fed_product(&w.svc, &pool, &unique("f"), 1).await.0, 1).await;
    w.svc
        .begin_payment(who.clone(), o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    assert!(order(&w.svc, &o.id).await.payable_until.is_some());
    assert_eq!(available(&w.svc, &p).await, 0);

    let cancelled = w.svc.cancel_order(who.clone(), o.id.clone()).await.unwrap();
    assert_eq!(cancelled.state, OrderState::Cancelled);
    assert_eq!(cancelled.payable_until, None, "the page sees it cannot be paid");
    assert_eq!(cancelled, order(&w.svc, &o.id).await);
    assert_eq!(holds(&pool, &o.id).await, 0);
    assert_eq!(available(&w.svc, &p).await, 2);
    let again = w.svc.cancel_order(who.clone(), o.id.clone()).await.unwrap();
    assert_eq!(again, cancelled);
    let pay = w
        .svc
        .begin_payment(who.clone(), o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap_err();
    assert_eq!(pay.status, Status::Conflict);
    w.svc.drain_payment_jobs(1_000).await.unwrap();
    assert_eq!(fake_state(&pool, &o.id).await, "expired");

    assert_eq!(order(&w.svc, &other.id).await.state, OrderState::Pending);
    assert_eq!(holds(&pool, &other.id).await, 1, "another order keeps its stock");
    placed(&w, &who, &p, 2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paid_a_foreign_and_an_unknown_order_are_not_cancelled() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 2).await;
    let who = user();
    let o = placed(&w, &who, &p, 1).await;
    for (caller, id) in [
        (user(), o.id.as_str()),
        (who.clone(), "00000000-0000-4000-8000-000000000000"),
        (who.clone(), "nul\0"),
    ] {
        let e = w.svc.cancel_order(caller, id.into()).await.unwrap_err();
        assert_eq!(e.status, Status::NotFound, "{id:?}");
    }
    assert_eq!(order(&w.svc, &o.id).await, o, "a stranger changed nothing");
    assert_eq!(holds(&pool, &o.id).await, 1);

    assert_eq!(w.svc.mark_paid(payment(&o)).await.unwrap(), PaidOutcome::Paid);
    let e = w.svc.cancel_order(who, o.id.clone()).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    assert_eq!(order(&w.svc, &o.id).await.state, OrderState::Paid);
    assert!(committed(&pool, &o.id, &p).await);
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_and_a_payment_at_the_same_moment_take_turns() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 2).await;
    let who = user();

    let first = placed(&w, &who, &p, 1).await;
    let mut paying = pool.begin().await.unwrap();
    w.svc.mark_paid_on(&mut paying, &payment(&first)).await.unwrap();
    let (svc, caller, id) = (w.svc.clone(), who.clone(), first.id.clone());
    let cancel = tokio::spawn(async move { svc.cancel_order(caller, id).await });
    tokio::time::sleep(REACHES_THE_LOCK).await;
    assert!(!cancel.is_finished(), "the cancel waits for the payment");
    paying.commit().await.unwrap();
    assert_eq!(cancel.await.unwrap().unwrap_err().status, Status::Conflict);
    let paid = order(&w.svc, &first.id).await;
    assert_eq!((paid.state, reasons(&paid)), (OrderState::Paid, Vec::new()));

    let second = placed(&w, &who, &p, 1).await;
    let mut cancelling = pool.begin().await.unwrap();
    w.svc
        .cancel_order_on(&mut cancelling, who.user_id().unwrap(), &second.id)
        .await
        .unwrap();
    let (svc, fact) = (w.svc.clone(), payment(&second));
    let pay = tokio::spawn(async move { svc.mark_paid(fact).await });
    tokio::time::sleep(REACHES_THE_LOCK).await;
    assert!(!pay.is_finished(), "the payment waits for the cancel");
    cancelling.commit().await.unwrap();
    assert_eq!(pay.await.unwrap().unwrap(), PaidOutcome::PaidAfterCancel);
    let paid = order(&w.svc, &second.id).await;
    assert_eq!(paid.state, OrderState::Paid);
    assert_eq!(reasons(&paid), [AttentionReason::PaidAfterCancel]);
    for id in [&first.id, &second.id] {
        assert_eq!(paid_events(&pool, id).await, 1);
        cleanup(&pool, id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_after_the_cancel_is_kept_for_the_operator() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 1).await;
    let who = user();
    let o = placed(&w, &who, &p, 1).await;
    let session = w
        .svc
        .begin_payment(who.clone(), o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    w.svc.cancel_order(who.clone(), o.id.clone()).await.unwrap();
    f.hosted_page(&session_id(&session.redirect_url), FakeAction::Pay)
        .await
        .unwrap();
    let query = StatusQuery {
        order_id: o.id.clone(),
        payment_ref: None,
    };
    let PaymentStatus::Paid(fact) = f.status(&query).await.unwrap() else {
        panic!("the session was paid before its expiry ran");
    };
    assert_eq!(w.svc.mark_paid(fact).await.unwrap(), PaidOutcome::PaidAfterCancel);
    let paid = order(&w.svc, &o.id).await;
    assert_eq!(paid.state, OrderState::Paid);
    assert_eq!(reasons(&paid), [AttentionReason::PaidAfterCancel]);
    assert_eq!(available(&w.svc, &p).await, 0);
    let e = w.svc.cancel_order(who, o.id.clone()).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    cleanup(&pool, &o.id).await;
}
