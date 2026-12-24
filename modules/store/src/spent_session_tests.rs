use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use opsapi::{Error, Identity, Status};
use sqlx::PgPool;
use storeapi::{AttentionReason, CheckoutSession, OrderState, ProblemAnswer, ProblemChoice};
use testdb::test_pool;
use tokio::sync::Barrier;

use crate::order_tests::{cleanup, fed_product, line, order, paid_events, reasons, user, wired, Wired};
use crate::payment_tests::{fake, session_id};
use crate::payments::{
    CheckoutOrder, PaymentProvider, PaymentStatus, ProviderError, ProviderSession, RefundRequest, SignedWebhook,
    StatusQuery, VerifiedEvent, WebhookSink,
};
use crate::reconcile::queue_reconcile_on;
use crate::tests::{unique, DB_LOCK};
use crate::{FakeAction, FakeProvider, PaidOutcome, Service, VerifiedPayment, WebhookOutcome};

#[derive(Default)]
struct Captured(Mutex<Vec<SignedWebhook>>);

#[async_trait]
impl WebhookSink for Captured {
    async fn deliver(&self, _: &str, hook: &SignedWebhook) -> Result<(), Error> {
        self.0.lock().unwrap().push(hook.clone());
        Ok(())
    }
}

const TILL: &str = "till";

struct TillSession {
    id: String,
    key: String,
    state: PaymentStatus,
}

/// Keeps its sessions as Stripe does: one per order and expiry in whole seconds, and a repeat of that key answers
/// the first one whatever became of it.
#[derive(Default)]
struct Till {
    sessions: Mutex<Vec<TillSession>>,
    every_call_opens: AtomicBool,
    down: AtomicBool,
    meet: Mutex<Option<Arc<Barrier>>>,
}

impl Till {
    fn open(&self) -> Vec<String> {
        let sessions = self.sessions.lock().unwrap();
        let open = sessions.iter().filter(|s| s.state == PaymentStatus::Open);
        open.map(|s| s.id.clone()).collect()
    }

    fn pay(&self, session: &str, fact: &VerifiedPayment) {
        let mut sessions = self.sessions.lock().unwrap();
        let s = sessions.iter_mut().find(|s| s.id == session).unwrap();
        assert_eq!(s.state, PaymentStatus::Open);
        s.state = PaymentStatus::Paid(fact.clone());
    }
}

#[async_trait]
impl PaymentProvider for Till {
    fn name(&self) -> &str {
        TILL
    }

    async fn create_checkout(&self, order: &CheckoutOrder, at: SystemTime) -> Result<ProviderSession, ProviderError> {
        let meet = self.meet.lock().unwrap().clone();
        if let Some(meet) = meet {
            meet.wait().await;
        }
        let secs = at.duration_since(UNIX_EPOCH).unwrap().as_secs();
        let key = format!("{}-{secs}", order.order_id);
        let mut sessions = self.sessions.lock().unwrap();
        let known = sessions.iter().find(|s| s.key == key).map(|s| s.id.clone());
        let id = match known {
            Some(id) if !self.every_call_opens.load(Ordering::SeqCst) => id,
            _ => {
                let id = unique("ts-");
                sessions.push(TillSession {
                    id: id.clone(),
                    key,
                    state: PaymentStatus::Open,
                });
                id
            }
        };
        Ok(ProviderSession {
            redirect_url: format!("http://till.test/{id}"),
            session_id: id,
        })
    }

    async fn expire_checkout(&self, session_id: &str) -> Result<(), ProviderError> {
        let mut sessions = self.sessions.lock().unwrap();
        for s in sessions.iter_mut() {
            if s.id == session_id && s.state == PaymentStatus::Open {
                s.state = PaymentStatus::Expired;
            }
        }
        Ok(())
    }

    fn verify_webhook(&self, _: &[(String, String)], _: &[u8]) -> Result<Option<VerifiedEvent>, ProviderError> {
        Err(ProviderError::Rejected("unsigned".into()))
    }

    async fn refund(&self, _: &RefundRequest) -> Result<String, ProviderError> {
        Err(ProviderError::Rejected("no refunds".into()))
    }

    async fn status(&self, _: &StatusQuery) -> Result<PaymentStatus, ProviderError> {
        Err(ProviderError::Unavailable("asked about no session".into()))
    }

    async fn session_status(&self, _: &str, session_id: &str) -> Result<PaymentStatus, ProviderError> {
        if self.down.load(Ordering::SeqCst) {
            return Err(ProviderError::Unavailable("down".into()));
        }
        let sessions = self.sessions.lock().unwrap();
        let held = sessions.iter().find(|s| s.id == session_id);
        Ok(held.map_or(PaymentStatus::Expired, |s| s.state.clone()))
    }
}

struct Desk {
    pool: PgPool,
    _wired: Wired,
    svc: Arc<Service>,
    fake: Arc<FakeProvider>,
    sent: Arc<Captured>,
    who: Identity,
    order_id: String,
}

impl Desk {
    async fn new(pool: &PgPool) -> Desk {
        let wired = wired(pool).await;
        let svc = wired.svc.clone();
        let fake = fake(&svc, pool);
        let sent = Arc::new(Captured::default());
        fake.set_sink(sent.clone());
        let (p, _) = fed_product(&svc, pool, &unique("f"), 5).await;
        let who = user();
        let o = svc
            .start_checkout(who.clone(), vec![line(&p, 1)], unique("k-"))
            .await
            .unwrap();
        Desk {
            pool: pool.clone(),
            _wired: wired,
            svc,
            fake,
            sent,
            who,
            order_id: o.id,
        }
    }

    async fn press(&self, provider: &str) -> Result<CheckoutSession, Error> {
        self.svc
            .begin_payment(self.who.clone(), self.order_id.clone(), provider.into(), None, None)
            .await
    }

    async fn open_at_fake(&self) -> String {
        session_id(&self.press("fake").await.unwrap().redirect_url)
    }

    /// The customer pays at the fake's page; the webhook is kept, not delivered.
    async fn pay(&self, session: &str, off_by: i64) -> SignedWebhook {
        sqlx::query("UPDATE store.fake_sessions SET amount = amount + $2 WHERE id = $1")
            .bind(session)
            .bind(off_by)
            .execute(&self.pool)
            .await
            .unwrap();
        self.fake.hosted_page(session, FakeAction::Pay).await.unwrap();
        self.sent.0.lock().unwrap().pop().expect("the paid webhook")
    }

    fn till(&self) -> Arc<Till> {
        let till = Arc::new(Till::default());
        self.svc.add_provider(till.clone()).unwrap();
        till
    }

    async fn open_at_till(&self) -> String {
        session_id(&self.press(TILL).await.unwrap().redirect_url)
    }

    async fn pay_wrong_at_till(&self, till: &Till, session: &str) {
        let o = order(&self.svc, &self.order_id).await;
        let wrong = VerifiedPayment {
            order_id: self.order_id.clone(),
            provider: TILL.into(),
            payment_ref: format!("tp-{session}"),
            amount: o.total - 1,
            currency: o.currency,
            method: None,
            session_id: None,
        };
        till.pay(session, &wrong);
        assert_eq!(self.svc.mark_paid(wrong).await.unwrap(), PaidOutcome::Mismatch);
    }

    async fn deliver(&self, hook: &SignedWebhook) -> WebhookOutcome {
        self.svc
            .ingest_webhook("fake", &hook.headers, &hook.body)
            .await
            .unwrap()
    }

    async fn at_provider(&self, session: &str) -> (String, i64) {
        sqlx::query_as("SELECT state, amount FROM store.fake_sessions WHERE id = $1")
            .bind(session)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn run_jobs(&self) {
        sqlx::query("UPDATE store.payment_jobs SET next_attempt_at = now() - interval '1 hour' WHERE order_id = $1")
            .bind(&self.order_id)
            .execute(&self.pool)
            .await
            .unwrap();
        self.svc.drain_payment_jobs(1_000).await.unwrap();
    }

    async fn ask_back(&self) {
        let answer = self
            .svc
            .choose_on_problem(
                self.who.user_id().unwrap(),
                &self.order_id,
                ProblemChoice::ReturnMismatched,
            )
            .await
            .unwrap();
        assert!(matches!(answer, ProblemAnswer::Accepted(_)), "{answer:?}");
        self.run_jobs().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_mismatched_payment_the_next_press_opens_a_new_session_for_the_full_amount() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    for asked_back in [false, true] {
        let d = Desk::new(&pool).await;
        let total = order(&d.svc, &d.order_id).await.total;
        let first = d.open_at_fake().await;
        assert_eq!(d.open_at_fake().await, first, "an open session is reused");
        let wrong = d.pay(&first, 1).await;
        d.deliver(&wrong).await;
        if asked_back {
            d.ask_back().await;
            assert_eq!(d.at_provider(&first).await.0, "refunded");
        }

        let second = d.open_at_fake().await;
        assert_ne!(second, first, "asked back: {asked_back}");
        assert_eq!(d.at_provider(&second).await, ("open".to_owned(), total));
        assert_eq!(d.open_at_fake().await, second, "the new session is reused");

        let right = d.pay(&second, 0).await;
        d.deliver(&right).await;
        let paid = order(&d.svc, &d.order_id).await;
        assert_eq!(paid.state, OrderState::Paid);
        assert_eq!(paid_events(&pool, &d.order_id).await, 1);
        if !asked_back {
            d.svc
                .request_refund_payment("fake", &format!("fp_{first}"))
                .await
                .unwrap();
            d.run_jobs().await;
            assert_eq!(
                d.at_provider(&first).await.0,
                "refunded",
                "the old payment is still found"
            );
            assert_eq!(d.at_provider(&second).await.0, "paid");
            assert_eq!(order(&d.svc, &d.order_id).await.state, OrderState::Paid);
        }
        cleanup(&pool, &d.order_id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_event_of_the_spent_session_touches_neither_the_order_nor_the_new_session() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let d = Desk::new(&pool).await;
    let first = d.open_at_fake().await;
    let wrong = d.pay(&first, 1).await;
    d.deliver(&wrong).await;
    let second = d.open_at_fake().await;

    assert_eq!(d.deliver(&wrong).await, WebhookOutcome::Duplicate);
    let mut again: serde_json::Value = serde_json::from_slice(&wrong.body).unwrap();
    again["event_id"] = unique("evt_").into();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let again = d.fake.sign(&serde_json::to_vec(&again).unwrap(), now).unwrap();
    assert_eq!(d.deliver(&again).await, WebhookOutcome::Applied);

    let o = order(&d.svc, &d.order_id).await;
    assert_eq!(o.state, OrderState::Pending);
    assert_eq!(o.mismatched_payments.len(), 1);
    assert_eq!(d.open_at_fake().await, second, "the new session is not spent");
    assert_eq!(d.at_provider(&second).await.0, "open");
    cleanup(&pool, &d.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_mismatch_spends_the_new_session_too() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let d = Desk::new(&pool).await;
    let first = d.open_at_fake().await;
    d.deliver(&d.pay(&first, 1).await).await;
    let second = d.open_at_fake().await;
    d.deliver(&d.pay(&second, -1).await).await;
    let third = d.open_at_fake().await;
    assert!(third != first && third != second);
    assert_eq!(order(&d.svc, &d.order_id).await.mismatched_payments.len(), 2);
    d.ask_back().await;
    for spent in [&first, &second] {
        assert_eq!(d.at_provider(spent).await.0, "refunded");
    }
    assert_eq!(d.open_at_fake().await, third);
    d.deliver(&d.pay(&third, 0).await).await;
    let o = order(&d.svc, &d.order_id).await;
    assert_eq!(o.state, OrderState::Paid);
    assert!(!reasons(&o).contains(&AttentionReason::PaymentMismatch));
    cleanup(&pool, &d.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_closes_the_new_session_beside_the_spent_one() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    for asked_back in [false, true] {
        let d = Desk::new(&pool).await;
        let first = d.open_at_fake().await;
        d.deliver(&d.pay(&first, 1).await).await;
        if asked_back {
            d.ask_back().await;
        }
        let second = d.open_at_fake().await;
        d.svc.cancel_order(d.who.clone(), d.order_id.clone()).await.unwrap();
        d.run_jobs().await;
        assert_eq!(d.at_provider(&second).await.0, "expired", "asked back: {asked_back}");
        assert_eq!(order(&d.svc, &d.order_id).await.state, OrderState::Cancelled);
        cleanup(&pool, &d.order_id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_of_the_new_session_with_its_webhook_lost_is_found_beside_the_mismatch() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let d = Desk::new(&pool).await;
    let first = d.open_at_fake().await;
    d.deliver(&d.pay(&first, 1).await).await;
    let second = d.open_at_fake().await;
    d.pay(&second, 0).await;
    assert_eq!(d.open_at_fake().await, second, "a paid session is not opened again");
    let mut conn = pool.acquire().await.unwrap();
    queue_reconcile_on(&mut conn, None).await.unwrap();
    drop(conn);
    d.svc.drain_payment_checks(100_000).await.unwrap();
    assert_eq!(order(&d.svc, &d.order_id).await.state, OrderState::Paid);
    cleanup(&pool, &d.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_session_never_repeats_the_key_of_the_spent_one() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let d = Desk::new(&pool).await;
    let till = d.till();
    let mut seen = Vec::new();
    for _ in 0..3 {
        let session = d.open_at_till().await;
        assert!(!seen.contains(&session), "within one second too");
        assert_eq!(till.open(), std::slice::from_ref(&session));
        d.pay_wrong_at_till(&till, &session).await;
        seen.push(session);
    }
    cleanup(&pool, &d.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_presses_at_once_after_a_mismatch_leave_one_session_open() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let d = Desk::new(&pool).await;
    let till = d.till();
    let first = d.open_at_till().await;
    d.pay_wrong_at_till(&till, &first).await;

    till.every_call_opens.store(true, Ordering::SeqCst);
    *till.meet.lock().unwrap() = Some(Arc::new(Barrier::new(2)));
    let (a, b) = tokio::join!(d.open_at_till(), d.open_at_till());
    assert_eq!(a, b, "both presses get the recorded session");
    assert_ne!(a, first);
    assert_eq!(till.open().len(), 2, "each press opened one");
    d.run_jobs().await;
    assert_eq!(
        till.open(),
        std::slice::from_ref(&a),
        "the one nobody was sent to is closed"
    );
    assert_eq!(d.open_at_till().await, a);
    cleanup(&pool, &d.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_cannot_be_asked_leaves_the_session_as_it_is() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let d = Desk::new(&pool).await;
    let till = d.till();
    let first = d.open_at_till().await;
    d.pay_wrong_at_till(&till, &first).await;
    till.down.store(true, Ordering::SeqCst);
    assert_eq!(d.press(TILL).await.unwrap_err().status, Status::Unavailable);
    assert!(till.open().is_empty());
    till.down.store(false, Ordering::SeqCst);
    assert_ne!(d.open_at_till().await, first);
    cleanup(&pool, &d.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spent_session_does_not_hold_the_order_at_its_provider() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let d = Desk::new(&pool).await;
    let till = d.till();
    let first = d.open_at_fake().await;
    assert_eq!(d.press(TILL).await.unwrap_err().status, Status::Conflict);
    d.deliver(&d.pay(&first, 1).await).await;
    let second = d.open_at_till().await;
    assert_eq!(till.open(), std::slice::from_ref(&second));
    assert_eq!(
        d.press("fake").await.unwrap_err().status,
        Status::Conflict,
        "the new session is open"
    );
    assert_eq!(d.open_at_till().await, second);
    cleanup(&pool, &d.order_id).await;
}
