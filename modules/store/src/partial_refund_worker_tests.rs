use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use opsapi::{Error, Status};
use sqlx::PgPool;
use storeapi::{AttentionReason, Order, OrderState};
use storeevents::RefundReason;
use testdb::test_pool;

use crate::delivery::tests::forget;
use crate::order_delivery::tests::{request, shop, Shop, PRICE, UNIT};
use crate::order_tests::{line, order, payment, reasons, user};
use crate::partial_refund_tests::{ask, asked, done_with, state_of, status, TOTAL};
use crate::partial_refund_worker::{start_sending_on, ClaimedRefund, RefundAnswer, Sending};
use crate::partial_refunds::{PartialRefund, PartialRefundState};
use crate::payment_tests::{fake, job_state, session_id};
use crate::payments::{
    CheckoutOrder, PartRefusal, PaymentProvider, PaymentStatus, ProviderError, ProviderRefund, ProviderSession,
    RefundQuery, RefundRequest, RefundStanding, SignedWebhook, StatusQuery, VerifiedEvent, WebhookSink,
};
use crate::refunds::{JobOutcome, MAX_JOB_ATTEMPTS};
use crate::tests::DB_LOCK;
use crate::webhooks::InProcessSink;
use crate::{
    FakeAction, FakeProvider, PaidOutcome, RefundAnswers, ReversalOutcome, StripeProvider, VerifiedPayment,
    VerifiedReversal,
};

/// Keeps the provider's events for a later delivery.
#[derive(Default)]
pub(crate) struct Withheld(Mutex<Vec<SignedWebhook>>);

#[async_trait]
impl WebhookSink for Withheld {
    async fn deliver(&self, _: &str, hook: &SignedWebhook) -> Result<(), Error> {
        self.0.lock().unwrap().push(hook.clone());
        Ok(())
    }
}

impl Withheld {
    pub(crate) async fn release(&self, s: &Shop) {
        let hooks = std::mem::take(&mut *self.0.lock().unwrap());
        for hook in hooks {
            s.svc().ingest_webhook("fake", &hook.headers, &hook.body).await.unwrap();
        }
    }
}

pub(crate) fn deliver_events(s: &Shop, f: &FakeProvider) {
    f.set_sink(Arc::new(InProcessSink(Arc::downgrade(s.svc()))));
}

/// An order of `TOTAL`, two pieces and one, paid at the fake provider, whose events go nowhere.
pub(crate) async fn paid_at_fake(s: &Shop, f: &FakeProvider) -> (Order, VerifiedPayment) {
    let mut r = request(&s.product, 2, Some(&s.courier), Some(TOTAL));
    r.lines.push(line(&s.product, 1));
    let who = user();
    let o = s.svc().checkout(who.clone(), r).await.unwrap();
    let opened = s.svc().begin_payment(who, o.id.clone(), "fake".into(), None).await;
    f.hosted_page(&session_id(&opened.unwrap().redirect_url), FakeAction::Pay)
        .await
        .unwrap();
    let query = StatusQuery {
        order_id: o.id.clone(),
        payment_ref: None,
    };
    let PaymentStatus::Paid(fact) = f.status(&query).await.unwrap() else {
        panic!("the fake reports the session paid");
    };
    s.svc().mark_paid(fact.clone()).await.unwrap();
    (o, fact)
}

async fn make_due(pool: &PgPool, order_id: &str) {
    sqlx::query("UPDATE store.partial_refunds SET next_attempt_at = now() - interval '1 hour' WHERE order_id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .unwrap();
}

/// One worker run over everything of the order that is not finished.
pub(crate) async fn run(s: &Shop, pool: &PgPool, order_id: &str) {
    make_due(pool, order_id).await;
    s.svc().drain_partial_refunds(1_000).await.unwrap();
}

async fn claim(s: &Shop, pool: &PgPool, refund: &PartialRefund, order_id: &str) -> ClaimedRefund {
    make_due(pool, order_id).await;
    let claimed = s.svc().claim_partial_refund().await.unwrap().expect("a due refund");
    assert_eq!(claimed.id, refund.id);
    claimed
}

/// The states of the refunds the fake holds for the order.
async fn held(pool: &PgPool, order_id: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT r.state FROM store.fake_partial_refunds r JOIN store.fake_sessions s ON s.id = r.session_id \
          WHERE s.order_id = $1 ORDER BY r.created_at",
    )
    .bind(order_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn last_error(pool: &PgPool, refund: &PartialRefund) -> String {
    sqlx::query_scalar::<_, Option<String>>("SELECT last_error FROM store.partial_refunds WHERE id = $1")
        .bind(&refund.id)
        .fetch_one(pool)
        .await
        .unwrap()
        .unwrap_or_default()
}

pub(crate) async fn flagged(s: &Shop, order_id: &str) -> bool {
    reasons(&order(s.svc(), order_id).await).contains(&AttentionReason::RefundFailed)
}

fn chargeback(fact: &VerifiedPayment) -> VerifiedReversal {
    VerifiedReversal {
        order_id: fact.order_id.clone(),
        provider: fact.provider.clone(),
        payment_ref: fact.payment_ref.clone(),
        reversal_ref: "dp_test".into(),
        reason: RefundReason::Chargeback,
    }
}

/// Puts the refund's last request so far back that it can no longer arrive.
async fn age(pool: &PgPool, refund: &PartialRefund) {
    let sql = "UPDATE store.partial_refund_sends SET last_sent_at = now() - interval '10 minutes' WHERE refund_id = $1";
    let done = sqlx::query(sql).bind(&refund.id).execute(pool).await.unwrap();
    assert_eq!(done.rows_affected(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_at_any_point_makes_the_refund_once() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    for point in ["claimed", "sent", "called"] {
        let (o, _) = paid_at_fake(&s, &f).await;
        let before = order(s.svc(), &o.id).await;
        let refund = asked(&s, &ask(&o, &[(0, 1)], UNIT, PRICE)).await;
        let claimed = claim(&s, &pool, &refund, &o.id).await;
        match point {
            "claimed" => assert_eq!(state_of(&pool, &refund).await, "pending"),
            "sent" => {
                assert_eq!(s.svc().start_sending(&claimed).await.unwrap(), Sending::First);
                assert_eq!(state_of(&pool, &refund).await, "sent");
            }
            _ => {
                let answer = s.svc().attempt_partial_refund(&claimed).await.unwrap();
                assert!(matches!(answer, RefundAnswer::Held(_)));
                assert_eq!(state_of(&pool, &refund).await, "sent", "nothing was recorded");
            }
        }
        run(&s, &pool, &o.id).await;
        assert_eq!(state_of(&pool, &refund).await, "done", "{point}");
        assert_eq!(held(&pool, &o.id).await, ["made"], "{point}");
        assert_eq!(order(s.svc(), &o.id).await, before, "the order reads as it did");
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_is_looked_up_before_anything_is_sent_again() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    for (answers, moved) in [(RefundAnswers::LostAfter, 1), (RefundAnswers::LostBefore, 0)] {
        let (o, _) = paid_at_fake(&s, &f).await;
        let refund = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
        f.answer_refunds(answers);
        run(&s, &pool, &o.id).await;
        assert_eq!(state_of(&pool, &refund).await, "sent", "{answers:?} is not a failure");
        assert_eq!(held(&pool, &o.id).await.len(), moved);

        f.answer_refunds(RefundAnswers::Prompt);
        f.lose_lookups(true);
        run(&s, &pool, &o.id).await;
        assert_eq!(
            held(&pool, &o.id).await.len(),
            moved,
            "nothing is sent without a lookup"
        );
        f.lose_lookups(false);
        run(&s, &pool, &o.id).await;
        assert_eq!(state_of(&pool, &refund).await, "done", "{answers:?}");
        assert_eq!(held(&pool, &o.id).await, ["made"], "{answers:?}");
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chargeback_at_the_moment_of_sending_sees_the_refund_or_stops_it() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);

    let (o, fact) = paid_at_fake(&s, &f).await;
    let refund = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    let claimed = claim(&s, &pool, &refund, &o.id).await;
    let mut sending = pool.begin().await.unwrap();
    assert_eq!(start_sending_on(&mut sending, &claimed).await.unwrap(), Sending::First);
    let (svc, reversal) = (s.svc().clone(), chargeback(&fact));
    let back = tokio::spawn(async move { svc.apply_reversal(&reversal).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!back.is_finished(), "the chargeback waits for the order");
    sending.commit().await.unwrap();
    assert_eq!(back.await.unwrap().unwrap(), ReversalOutcome::Reversed);
    assert_eq!(state_of(&pool, &refund).await, "sent");
    assert!(flagged(&s, &o.id).await, "a refund that may be out is shown");
    for _ in 0..MAX_JOB_ATTEMPTS + 2 {
        run(&s, &pool, &o.id).await;
        assert_eq!(state_of(&pool, &refund).await, "sent", "its request may still arrive");
        assert!(flagged(&s, &o.id).await);
    }
    age(&pool, &refund).await;
    run(&s, &pool, &o.id).await;
    assert_eq!(
        state_of(&pool, &refund).await,
        "failed",
        "it never went out and is not sent now"
    );
    assert!(held(&pool, &o.id).await.is_empty());
    assert!(!flagged(&s, &o.id).await, "its outcome is known");
    done_with(&pool, &o.id).await;

    let (o, fact) = paid_at_fake(&s, &f).await;
    let refund = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    let claimed = claim(&s, &pool, &refund, &o.id).await;
    let mut back = pool.begin().await.unwrap();
    s.svc().apply_reversal_on(&mut back, &chargeback(&fact)).await.unwrap();
    let svc = s.svc().clone();
    let attempt = tokio::spawn(async move { svc.attempt_partial_refund(&claimed).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!attempt.is_finished(), "the worker waits for the order");
    back.commit().await.unwrap();
    assert_eq!(attempt.await.unwrap().unwrap(), RefundAnswer::Settled);
    assert_eq!(state_of(&pool, &refund).await, "failed");
    assert!(held(&pool, &o.id).await.is_empty());
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeat_waits_for_a_chargeback_and_is_not_sent_after_it() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let (o, fact) = paid_at_fake(&s, &f).await;
    let refund = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    let claimed = claim(&s, &pool, &refund, &o.id).await;
    assert_eq!(s.svc().start_sending(&claimed).await.unwrap(), Sending::First);
    let again = claim(&s, &pool, &refund, &o.id).await;
    let mut back = pool.begin().await.unwrap();
    s.svc().apply_reversal_on(&mut back, &chargeback(&fact)).await.unwrap();
    let svc = s.svc().clone();
    let attempt = tokio::spawn(async move { svc.attempt_partial_refund(&again).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!attempt.is_finished(), "the repeat waits for the order");
    back.commit().await.unwrap();
    assert!(matches!(attempt.await.unwrap().unwrap(), RefundAnswer::Waiting(_)));
    assert_eq!(state_of(&pool, &refund).await, "sent");
    assert!(held(&pool, &o.id).await.is_empty());
    age(&pool, &refund).await;
    run(&s, &pool, &o.id).await;
    assert_eq!(state_of(&pool, &refund).await, "failed");
    assert!(held(&pool, &o.id).await.is_empty());
    assert!(!flagged(&s, &o.id).await);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_flag_of_a_chargeback_stays_until_the_last_sent_refund_is_known() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let (o, fact) = paid_at_fake(&s, &f).await;
    f.answer_refunds(RefundAnswers::Slow);
    let first = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    let second = asked(&s, &ask(&o, &[(1, 1)], UNIT, 0)).await;
    run(&s, &pool, &o.id).await;
    s.svc().apply_reversal(&chargeback(&fact)).await.unwrap();
    assert!(flagged(&s, &o.id).await);
    deliver_events(&s, &f);
    f.confirm_refund(&first.id).await.unwrap();
    assert_eq!(state_of(&pool, &first).await, "done");
    assert!(flagged(&s, &o.id).await, "the second one is still out");
    f.fail_refund(&second.id, "no such card").await.unwrap();
    assert_eq!(state_of(&pool, &second).await, "failed");
    assert!(!flagged(&s, &o.id).await);
    assert_eq!(order(s.svc(), &o.id).await.state, OrderState::Chargeback);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_that_may_no_longer_be_sent_fails_with_its_reason() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    for (change, sent) in [
        ("whole pending", false),
        ("whole parked", false),
        ("whole done", true),
        ("order refunded", false),
        ("order fulfilled", true),
    ] {
        let s = shop(&pool).await;
        let f = fake(s.svc(), &pool);
        let (o, fact) = paid_at_fake(&s, &f).await;
        let refund = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
        let (what, state) = change.split_once(' ').unwrap();
        let sql = if what == "whole" {
            "INSERT INTO store.payment_jobs (kind, order_id, provider, ref, amount, currency, state) \
             SELECT 'refund', id, paid_provider, $3, total, currency, $2 FROM store.orders WHERE id = $1"
        } else {
            "UPDATE store.orders SET state = $2 WHERE id = $1 AND payment_ref = $3"
        };
        let done = sqlx::query(sql)
            .bind(&o.id)
            .bind(state)
            .bind(&fact.payment_ref)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(done.rows_affected(), 1);
        run(&s, &pool, &o.id).await;
        let (after, parts) = if sent { ("done", 1) } else { ("failed", 0) };
        assert_eq!(state_of(&pool, &refund).await, after, "{change}");
        assert_eq!(held(&pool, &o.id).await.len(), parts, "{change}");
        assert_eq!(
            last_error(&pool, &refund).await.contains("was not made"),
            !sent,
            "{change}"
        );
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unclear_refund_parks_and_is_only_looked_up_from_then_on() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    for answers in [RefundAnswers::LostAfter, RefundAnswers::LostBefore] {
        let (o, _) = paid_at_fake(&s, &f).await;
        let r = ask(&o, &[(0, 2)], 2 * UNIT, 0);
        let refund = asked(&s, &r).await;
        f.answer_refunds(answers);
        f.lose_lookups(true);
        for attempt in 1..=MAX_JOB_ATTEMPTS {
            assert_ne!(state_of(&pool, &refund).await, "parked", "attempt {attempt}");
            run(&s, &pool, &o.id).await;
        }
        assert_eq!(state_of(&pool, &refund).await, "parked");
        assert!(flagged(&s, &o.id).await);
        let again = s.svc().request_partial_refund(&ask(&o, &[(0, 1)], UNIT, 0)).await;
        assert_eq!(status(again), Status::Conflict, "a parked refund keeps its part");

        let parts = held(&pool, &o.id).await;
        f.answer_refunds(RefundAnswers::Prompt);
        run(&s, &pool, &o.id).await;
        let look = || s.svc().look_up_parked_refund(&refund.id);
        assert_eq!(look().await.unwrap().state, PartialRefundState::Parked);
        f.lose_lookups(false);
        if answers == RefundAnswers::LostAfter {
            assert_eq!(look().await.unwrap().state, PartialRefundState::Done);
        } else {
            assert_eq!(
                look().await.unwrap().state,
                PartialRefundState::Parked,
                "the last request may still arrive"
            );
            age(&pool, &refund).await;
            assert_eq!(look().await.unwrap().state, PartialRefundState::Failed);
            asked(&s, &ask(&o, &[(0, 2)], 2 * UNIT, 0)).await;
        }
        assert_eq!(held(&pool, &o.id).await, parts, "a lookup sends nothing");
        assert_eq!(status(look().await), Status::Conflict);
        assert_eq!(flagged(&s, &o.id).await, answers == RefundAnswers::LostBefore);
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_after_made_frees_the_part_and_is_shown_until_it_was_made_again() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    deliver_events(&s, &f);
    let (o, _) = paid_at_fake(&s, &f).await;
    let all = asked(&s, &ask(&o, &[(0, 2)], 2 * UNIT, PRICE)).await;
    run(&s, &pool, &o.id).await;
    assert_eq!(state_of(&pool, &all).await, "done");
    assert!(!flagged(&s, &o.id).await);

    f.fail_refund(&all.id, "the account is closed").await.unwrap();
    assert_eq!(state_of(&pool, &all).await, "failed");
    assert!(last_error(&pool, &all).await.contains("the account is closed"));
    assert!(flagged(&s, &o.id).await);
    assert_eq!(order(s.svc(), &o.id).await.state, OrderState::Paid);

    asked(&s, &ask(&o, &[(1, 1)], UNIT, 0)).await;
    run(&s, &pool, &o.id).await;
    assert!(flagged(&s, &o.id).await, "a refund of another line does not settle it");
    let again = asked(&s, &ask(&o, &[(0, 2)], 2 * UNIT, PRICE)).await;
    run(&s, &pool, &o.id).await;
    assert_eq!(state_of(&pool, &again).await, "done");
    assert!(!flagged(&s, &o.id).await);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_refund_is_done_only_when_the_provider_confirms_it() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    f.answer_refunds(RefundAnswers::Slow);
    for by_event in [true, false] {
        let (o, _) = paid_at_fake(&s, &f).await;
        let refund = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
        for _ in 0..MAX_JOB_ATTEMPTS + 2 {
            run(&s, &pool, &o.id).await;
        }
        assert_eq!(
            state_of(&pool, &refund).await,
            "sent",
            "an accepted refund does not park"
        );
        assert_eq!(held(&pool, &o.id).await, ["pending"]);
        let withheld = Arc::new(Withheld::default());
        f.set_sink(withheld.clone());
        f.confirm_refund(&refund.id).await.unwrap();
        if by_event {
            withheld.release(&s).await;
        } else {
            run(&s, &pool, &o.id).await;
        }
        assert_eq!(state_of(&pool, &refund).await, "done", "by event: {by_event}");
        withheld.release(&s).await;
        assert_eq!(state_of(&pool, &refund).await, "done");
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

/// Refuses every refund; its lookup answers what `found` holds, one entry a call.
struct Scripted {
    found: Mutex<Vec<Option<ProviderRefund>>>,
}

#[async_trait]
impl PaymentProvider for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }

    async fn create_checkout(&self, _: &CheckoutOrder, _: SystemTime) -> Result<ProviderSession, ProviderError> {
        Err(ProviderError::Rejected("no checkouts".into()))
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

    async fn refund_part(&self, _: &RefundRequest) -> Result<ProviderRefund, PartRefusal> {
        Err(PartRefusal::Refused("nothing is left of the payment".into()))
    }

    async fn find_refund(&self, _: &RefundQuery) -> Result<Option<ProviderRefund>, ProviderError> {
        self.found
            .lock()
            .unwrap()
            .pop()
            .ok_or_else(|| ProviderError::Unavailable("no answer".into()))
    }
}

/// An order paid at `provider`, without a session of its own.
async fn paid_by(s: &Shop, provider: &str) -> (Order, VerifiedPayment) {
    let r = request(&s.product, 1, Some(&s.courier), Some(UNIT + PRICE));
    let o = s.svc().checkout(user(), r).await.unwrap();
    let fact = VerifiedPayment {
        provider: provider.into(),
        ..payment(&o)
    };
    assert_eq!(s.svc().mark_paid(fact.clone()).await.unwrap(), PaidOutcome::Paid);
    (o, fact)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_of_a_repeat_never_fails_the_refund_by_itself() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let scripted = Arc::new(Scripted {
        found: Mutex::default(),
    });
    s.svc().add_provider(scripted.clone()).unwrap();
    for (case, after) in [
        ("landed", "done"),
        ("none", "sent"),
        ("unknown", "sent"),
        ("other amount", "parked"),
    ] {
        let (o, fact) = paid_by(&s, "scripted").await;
        let refund = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
        let claimed = claim(&s, &pool, &refund, &o.id).await;
        s.svc().start_sending(&claimed).await.unwrap();
        let landed = ProviderRefund {
            refund_id: Some(refund.id.clone()),
            provider_ref: "re_1".into(),
            payment_ref: fact.payment_ref.clone(),
            amount: if case == "landed" { UNIT } else { UNIT - 1 },
            currency: o.currency.clone(),
            standing: RefundStanding::Made,
        };
        *scripted.found.lock().unwrap() = match case {
            "none" => vec![None, None],
            "unknown" => vec![None],
            _ => vec![Some(landed), None],
        };
        run(&s, &pool, &o.id).await;
        assert_eq!(state_of(&pool, &refund).await, after, "{case}");
        assert_eq!(flagged(&s, &o.id).await, after == "parked", "{case}");
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_request_that_lands_after_the_second_lookup_is_the_same_refund() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    for case in ["refused repeat", "chargeback", "whole refund open"] {
        let (o, fact) = paid_at_fake(&s, &f).await;
        let refund = asked(&s, &ask(&o, &[(0, 2)], 2 * UNIT, 0)).await;
        f.answer_refunds(RefundAnswers::LostBefore);
        run(&s, &pool, &o.id).await;
        f.answer_refunds(RefundAnswers::Prompt);
        let amount = "UPDATE store.fake_sessions SET amount = amount + $2 WHERE order_id = $1";
        match case {
            "refused repeat" => {
                sqlx::query(amount)
                    .bind(&o.id)
                    .bind(-TOTAL)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "chargeback" => {
                s.svc().apply_reversal(&chargeback(&fact)).await.unwrap();
            }
            _ => {
                sqlx::query(
                    "INSERT INTO store.payment_jobs (kind, order_id, provider, ref, amount, currency, state) \
                     VALUES ('refund', $1, 'fake', $2, $3, $4, 'parked')",
                )
                .bind(&o.id)
                .bind(&fact.payment_ref)
                .bind(fact.amount)
                .bind(&fact.currency)
                .execute(&pool)
                .await
                .unwrap();
            }
        }
        run(&s, &pool, &o.id).await;
        assert!(held(&pool, &o.id).await.is_empty(), "{case}");
        assert_eq!(state_of(&pool, &refund).await, "sent", "{case}");
        let again = s.svc().request_partial_refund(&ask(&o, &[(0, 2)], 2 * UNIT, 0)).await;
        assert_eq!(status(again), Status::Conflict, "{case}: nothing new is asked for");

        if case == "refused repeat" {
            sqlx::query(amount)
                .bind(&o.id)
                .bind(TOTAL)
                .execute(&pool)
                .await
                .unwrap();
        }
        let first = RefundRequest {
            order_id: o.id.clone(),
            payment_ref: fact.payment_ref.clone(),
            amount: 2 * UNIT,
            currency: o.currency.clone(),
            idempotency_key: refund.id.clone(),
        };
        f.refund_part(&first).await.unwrap();
        run(&s, &pool, &o.id).await;
        assert_eq!(state_of(&pool, &refund).await, "done", "{case}");
        assert_eq!(held(&pool, &o.id).await, ["made"], "{case}");
        done_with(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_fake_gives_back_a_whole_payment_only_while_no_part_of_it_was() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let (o, fact) = paid_at_fake(&s, &f).await;
    let whole = |key: &str| RefundRequest {
        order_id: o.id.clone(),
        payment_ref: fact.payment_ref.clone(),
        amount: TOTAL,
        currency: o.currency.clone(),
        idempotency_key: format!("{key}-{}", o.id),
    };
    let part = RefundRequest {
        amount: UNIT,
        ..whole("part")
    };
    f.refund_part(&part).await.unwrap();
    let refused = f.refund(&whole("first")).await;
    assert!(matches!(refused, Err(ProviderError::Rejected(_))));
    f.fail_refund(&part.idempotency_key, "the account is closed")
        .await
        .unwrap();
    f.refund(&whole("second")).await.unwrap();
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_taken_as_never_made_counts_again_when_the_provider_holds_it() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let withheld = Arc::new(Withheld::default());
    f.set_sink(withheld.clone());
    let (o, _) = paid_at_fake(&s, &f).await;
    let refund = asked(&s, &ask(&o, &[(0, 2)], 2 * UNIT, 0)).await;
    run(&s, &pool, &o.id).await;
    sqlx::query("UPDATE store.partial_refunds SET state = 'failed', provider_ref = NULL WHERE id = $1")
        .bind(&refund.id)
        .execute(&pool)
        .await
        .unwrap();
    withheld.release(&s).await;
    assert_eq!(state_of(&pool, &refund).await, "parked");
    assert!(flagged(&s, &o.id).await);
    let more = s.svc().request_partial_refund(&ask(&o, &[(0, 1)], UNIT, 0)).await;
    assert_eq!(status(more), Status::Conflict);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stripe_refuses_a_partial_refund_before_anything_goes_out() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    // Without a key every call to Stripe would answer `Unavailable`, which is unclear and not a refusal.
    s.svc().add_provider(Arc::new(StripeProvider::new())).unwrap();
    let (o, _) = paid_by(&s, "stripe").await;
    let refund = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    run(&s, &pool, &o.id).await;
    assert_eq!(state_of(&pool, &refund).await, "failed");
    assert_eq!(
        last_error(&pool, &refund).await,
        "stripe: partial refunds are not supported yet"
    );
    let query = RefundQuery {
        refund_id: refund.id.clone(),
        payment_ref: "pi_1".into(),
    };
    let looked = StripeProvider::new().find_refund(&query).await;
    assert!(matches!(looked, Err(ProviderError::Rejected(m)) if m.contains("not supported yet")));
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_whose_provider_is_not_registered_waits_and_then_fails() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let (o, _) = paid_by(&s, "gone").await;
    let refund = asked(&s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    for _ in 1..MAX_JOB_ATTEMPTS {
        run(&s, &pool, &o.id).await;
        assert_eq!(state_of(&pool, &refund).await, "pending");
    }
    run(&s, &pool, &o.id).await;
    assert_eq!(state_of(&pool, &refund).await, "failed", "it surely never went out");
    assert!(flagged(&s, &o.id).await);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn parking_a_whole_refund_waits_for_the_order_so_its_flag_is_not_lost() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let (o, _) = paid_by(&s, "gone").await;
    s.svc().request_refund(&o.id).await.unwrap();
    sqlx::query("UPDATE store.payment_jobs SET next_attempt_at = now() - interval '1 hour' WHERE order_id = $1")
        .bind(&o.id)
        .execute(&pool)
        .await
        .unwrap();
    let job = s.svc().claim_job().await.unwrap().expect("the refund job is due first");
    let mut settling = pool.begin().await.unwrap();
    crate::partial_refund_worker::lock_order_on(&mut settling, &o.id)
        .await
        .unwrap();
    let svc = s.svc().clone();
    let parking = tokio::spawn(async move { svc.record_job(&job, JobOutcome::Park("refused".into())).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!parking.is_finished(), "the parking waits for the order");
    crate::partial_refunds::settle_attention_on(&mut settling, &o.id)
        .await
        .unwrap();
    settling.commit().await.unwrap();
    parking.await.unwrap().unwrap();
    assert_eq!(job_state(&pool, "refund", &o.id).await.as_deref(), Some("parked"));
    assert!(flagged(&s, &o.id).await);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}
