use std::sync::Arc;
use std::time::Duration;

use opsapi::Status;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use storeapi::{
    Order, OrderState, Orders, PartialRefundAnswer, PartialRefundByKey, PartialRefundState, PartialRefunds,
    RefundPieces, RefundRefusal,
};
use testdb::test_pool;

use crate::delivery::tests::forget;
use crate::order_delivery::tests::{product_in, request, shop, Shop, PRICE, UNIT};
use crate::order_tests::{order, user};
use crate::partial_refund_tests::{ask, done_with, status, TOTAL};
use crate::partial_refund_worker::{lock_order_on, RefundAnswer};
use crate::partial_refund_worker_tests::{age, chargeback, claim, deliver_events, paid_at_fake, run, Withheld};
use crate::partial_refunds::{request_partial_refund_on, PartialRefund};
use crate::payment_tests::fake;
use crate::payments::{PaymentProvider, RefundQuery, RefundStanding};
use crate::refunds::MAX_JOB_ATTEMPTS;
use crate::returned_payments_tests::look;
use crate::tests::{unique, DB_LOCK};
use crate::{RefundAnswers, ReversalOutcome, VerifiedPayment, VerifiedReversal};

fn refunds(s: &Shop) -> Arc<dyn PartialRefunds> {
    s.svc().clone()
}

fn pieces(lines: &[(u32, i64)]) -> Vec<RefundPieces> {
    lines
        .iter()
        .map(|&(index, quantity)| RefundPieces { index, quantity })
        .collect()
}

/// Asks under a new key and checks that the key keeps the answer.
async fn answer(s: &Shop, order_id: &str, lines: &[(u32, i64)], amount: i64, delivery: i64) -> PartialRefundAnswer {
    let key = unique("rk-");
    let calls = refunds(s);
    let ask = || calls.ask_partial_refund(order_id.into(), key.clone(), pieces(lines), amount, delivery);
    let said = ask().await.unwrap();
    assert_eq!(ask().await.unwrap(), said, "a repeat gets the same answer");
    let kept = refunds(s).find_partial_refund_by_key(key.clone()).await.unwrap();
    match &said {
        PartialRefundAnswer::Accepted { refund_id, .. } => {
            let found = refunds(s).find_partial_refund(refund_id.clone()).await.unwrap();
            assert_eq!(kept, found.map(PartialRefundByKey::Accepted));
        }
        PartialRefundAnswer::UnknownOrder
        | PartialRefundAnswer::Refused(RefundRefusal::Malformed | RefundRefusal::NoSuchLine) => assert_eq!(kept, None),
        PartialRefundAnswer::Refused(reason) => assert_eq!(kept, Some(PartialRefundByKey::Refused(*reason))),
    }
    said
}

/// Asks for a refund the store takes; its id.
async fn accepted(s: &Shop, o: &Order, lines: &[(u32, i64)], amount: i64, delivery: i64) -> String {
    match answer(s, &o.id, lines, amount, delivery).await {
        PartialRefundAnswer::Accepted {
            refund_id,
            state: PartialRefundState::Asked,
        } => refund_id,
        other => panic!("not accepted: {other:?}"),
    }
}

async fn stands(s: &Shop, refund_id: &str) -> PartialRefundState {
    let found = refunds(s).find_partial_refund(refund_id.into()).await.unwrap().unwrap();
    let by_key = refunds(s).find_partial_refund_by_key(found.key.clone()).await.unwrap();
    assert_eq!(by_key, Some(PartialRefundByKey::Accepted(found.clone())));
    found.state
}

/// The payloads of the order's events under `topic`, in the order consumers get them.
pub(crate) async fn events(pool: &PgPool, topic: &str, order_id: &str) -> Vec<Value> {
    sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = $1 AND payload->>'order_id' = $2 \
          ORDER BY generation, producer_xid, tie_breaker",
    )
    .bind(topic)
    .bind(order_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// What the partial refund events of the order say, by refund id.
async fn outcomes(pool: &PgPool, order_id: &str) -> Vec<(String, String)> {
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    events(pool, "store.partial_refund_settled", order_id)
        .await
        .iter()
        .map(|e| (text(&e["refund_id"]), text(&e["outcome"])))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_is_accepted_once_or_refused_with_its_reason() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let (o, fact) = paid_at_fake(&s, &f).await;
    let ask = |key: &str, amount: i64| {
        let (calls, id, key) = (refunds(&s), o.id.clone(), key.to_owned());
        async move { calls.ask_partial_refund(id, key, pieces(&[(0, 1)]), amount, 0).await }
    };
    let key = unique("rk-");
    let first = ask(&key, UNIT).await.unwrap();
    let PartialRefundAnswer::Accepted { refund_id, state } = first.clone() else {
        panic!("not accepted: {first:?}");
    };
    assert_eq!(state, PartialRefundState::Asked);
    assert_eq!(ask(&key, UNIT).await.unwrap(), first, "the same key is the same refund");
    assert_eq!(
        ask(&key, UNIT - 1).await.unwrap(),
        PartialRefundAnswer::Refused(RefundRefusal::KeyUsed)
    );

    let left = TOTAL - UNIT;
    for (lines, amount, delivery, reason) in [
        (&[(9, 1)][..], 1, 0, RefundRefusal::NoSuchLine),
        (&[(u32::MAX, 1)], 1, 0, RefundRefusal::NoSuchLine),
        (&[(0, 2)], 1, 0, RefundRefusal::Quantity),
        (&[(0, 1)], UNIT + 1, 0, RefundRefusal::LinesAmount),
        (&[], 0, PRICE + 1, RefundRefusal::DeliveryAmount),
        (&[], left + 1, 0, RefundRefusal::Amount),
        (&[], 0, 0, RefundRefusal::Malformed),
        (&[(0, 0)], 1, 0, RefundRefusal::Malformed),
        (&[(0, 1), (0, 1)], 1, 0, RefundRefusal::Malformed),
        (&[(0, 1)], -1, 2, RefundRefusal::Malformed),
    ] {
        let said = answer(&s, &o.id, lines, amount, delivery).await;
        assert_eq!(
            said,
            PartialRefundAnswer::Refused(reason),
            "{lines:?} {amount} {delivery}"
        );
    }
    assert_eq!(
        answer(&s, "no-such-order", &[], 1, 0).await,
        PartialRefundAnswer::UnknownOrder
    );
    assert_eq!(refunds(&s).find_partial_refund("no-such".into()).await.unwrap(), None);
    assert_eq!(
        refunds(&s).find_partial_refund_by_key(unique("rk-")).await.unwrap(),
        None
    );

    s.svc().apply_reversal(&chargeback(&fact)).await.unwrap();
    assert_eq!(
        answer(&s, &o.id, &[], 1, 0).await,
        PartialRefundAnswer::Refused(RefundRefusal::ChargedBack)
    );
    assert_eq!(
        ask(&key, UNIT).await.unwrap(),
        PartialRefundAnswer::Accepted {
            refund_id,
            state: PartialRefundState::Failed
        },
        "a repeat tells what became of the refund"
    );
    done_with(&pool, &o.id).await;

    let unpaid = s
        .svc()
        .checkout(user(), request(&s.product, 1, Some(&s.courier), None))
        .await
        .unwrap();
    assert_eq!(
        answer(&s, &unpaid.id, &[], 1, 0).await,
        PartialRefundAnswer::Refused(RefundRefusal::NotPaid)
    );

    let (whole, _) = paid_at_fake(&s, &f).await;
    s.svc().request_refund(&whole.id).await.unwrap();
    for state in [OrderState::Paid, OrderState::Refunded] {
        assert_eq!(order(s.svc(), &whole.id).await.state, state);
        assert_eq!(
            answer(&s, &whole.id, &[], 1, 0).await,
            PartialRefundAnswer::Refused(RefundRefusal::WholeRefund),
            "{state:?}"
        );
        s.svc().drain_payment_jobs(1_000).await.unwrap();
    }
    assert_eq!(outcomes(&pool, &whole.id).await, []);
    done_with(&pool, &whole.id).await;
    forget(&pool).await;
}

/// The second attempt is refused while the first still waits for a connection; then the limit frees up.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_key_stays_refused_when_the_limit_is_free_again() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let (o, fact) = paid_at_fake(&s, &f).await;
    let all = accepted(&s, &o, &[(0, 2)], 2 * UNIT, 0).await;

    let narrow = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let only = narrow.acquire().await.unwrap();
    let stalled = crate::Service::new(narrow.clone(), s.svc().bus.clone(), None);
    let key = unique("rk-");
    let (id, k) = (o.id.clone(), key.clone());
    let first = tokio::spawn(async move { stalled.ask_partial_refund(id, k, pieces(&[(0, 1)]), UNIT, 0).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!first.is_finished(), "the first attempt is on its way");

    let calls = refunds(&s);
    let ask = |key: &str, amount: i64| calls.ask_partial_refund(o.id.clone(), key.into(), pieces(&[(0, 1)]), amount, 0);
    let refused = PartialRefundAnswer::Refused(RefundRefusal::Quantity);
    assert_eq!(ask(&key, UNIT).await.unwrap(), refused);
    run(&s, &pool, &o.id).await;
    deliver_events(&s, &f);
    f.fail_refund(&all, "the account is closed").await.unwrap();
    assert_eq!(stands(&s, &all).await, PartialRefundState::Failed);

    drop(only);
    assert_eq!(first.await.unwrap().unwrap(), refused, "the late first attempt");
    assert_eq!(ask(&key, UNIT).await.unwrap(), refused, "a repeat");
    assert_eq!(
        ask(&key, UNIT - 1).await.unwrap(),
        PartialRefundAnswer::Refused(RefundRefusal::KeyUsed)
    );
    accepted(&s, &o, &[(0, 1)], UNIT, 0).await;

    s.svc().apply_reversal(&chargeback(&fact)).await.unwrap();
    assert_eq!(
        ask(&key, UNIT).await.unwrap(),
        refused,
        "the reason stays the first one"
    );
    assert_eq!(
        refunds(&s).find_partial_refund_by_key(key).await.unwrap(),
        Some(PartialRefundByKey::Refused(RefundRefusal::Quantity))
    );
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

/// The order's lock does not hold back a request for another order.
#[tokio::test(flavor = "multi_thread")]
async fn one_key_at_one_moment_belongs_to_one_order_accepted_or_refused() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let (a, _) = paid_at_fake(&s, &f).await;
    let (b, _) = paid_at_fake(&s, &f).await;
    for (first_fits, second_fits) in [(true, true), (true, false), (false, true), (false, false)] {
        let quantity = |fits| if fits { 1 } else { 9 };
        let first = ask(&a, &[(0, quantity(first_fits))], 1, 0);
        let key = first.key.clone();
        let mut open = pool.begin().await.unwrap();
        let said = request_partial_refund_on(&mut *open, &first).await;
        assert_eq!(said.is_ok(), first_fits);

        let (calls, id, k) = (refunds(&s), b.id.clone(), key.clone());
        let lines = pieces(&[(0, quantity(second_fits))]);
        let second = tokio::spawn(async move { calls.ask_partial_refund(id, k, lines, 1, 0).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!second.is_finished(), "the second request waits for the key");
        open.commit().await.unwrap();
        assert_eq!(
            second.await.unwrap().unwrap(),
            PartialRefundAnswer::Refused(RefundRefusal::KeyUsed)
        );
        let kept = refunds(&s).find_partial_refund_by_key(key).await.unwrap().unwrap();
        match kept {
            PartialRefundByKey::Accepted(refund) => assert!(first_fits && refund.order_id == a.id),
            PartialRefundByKey::Refused(reason) => assert!(!first_fits && reason == RefundRefusal::Quantity),
        }
        sqlx::query("UPDATE store.partial_refunds SET state = 'failed' WHERE order_id = $1")
            .bind(&a.id)
            .execute(&pool)
            .await
            .unwrap();
    }
    done_with(&pool, &a.id).await;
    done_with(&pool, &b.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_without_its_database_gives_no_answer() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let closed = PgPool::connect_lazy_with((*pool.connect_options()).clone());
    closed.close().await;
    let svc = crate::Service::new(closed, s.svc().bus.clone(), None);
    let asked = svc.ask_partial_refund("o".into(), "k".into(), Vec::new(), 1, 0).await;
    assert_eq!(status(asked), Status::Internal);
    assert_eq!(status(svc.find_partial_refund("r").await), Status::Internal);
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_made_and_failed_later_is_told_twice_and_cancels_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let withheld = Arc::new(Withheld::default());
    f.set_sink(withheld.clone());
    let (o, _) = paid_at_fake(&s, &f).await;
    let paid = events(&pool, "store.order_paid", &o.id).await;
    let first = accepted(&s, &o, &[(1, 1), (0, 2)], 3 * UNIT - 5, 0).await;
    let second = accepted(&s, &o, &[], 5, PRICE).await;
    assert_eq!(outcomes(&pool, &o.id).await, [], "asking is no outcome");

    run(&s, &pool, &o.id).await;
    // The provider's own events say the same once more.
    withheld.release(&s).await;
    run(&s, &pool, &o.id).await;
    let made = |id: &String| (id.clone(), "made".to_owned());
    let told = outcomes(&pool, &o.id).await;
    assert_eq!(told.len(), 2, "once per refund: {told:?}");
    assert!(told.contains(&made(&first)) && told.contains(&made(&second)));
    assert_eq!(stands(&s, &first).await, PartialRefundState::Made);

    f.fail_refund(&first, "the account is closed").await.unwrap();
    withheld.release(&s).await;
    run(&s, &pool, &o.id).await;
    let told = outcomes(&pool, &o.id).await;
    assert_eq!(told.len(), 3, "{told:?}");
    assert_eq!(told[2], (first.clone(), "failed".to_owned()));
    assert_eq!(stands(&s, &first).await, PartialRefundState::Failed);

    let key = refunds(&s)
        .find_partial_refund(first.clone())
        .await
        .unwrap()
        .unwrap()
        .key;
    let log = events(&pool, "store.partial_refund_settled", &o.id).await;
    assert_eq!(
        log[2],
        json!({
            "refund_id": first, "key": key, "order_id": o.id, "user_id": o.user_id, "outcome": "failed",
            "currency": o.currency, "lines_amount": 3 * UNIT - 5, "delivery_amount": 0,
            "lines": [{"index": 0, "quantity": 2}, {"index": 1, "quantity": 1}]
        })
    );
    assert!(events(&pool, "store.order_refunded", &o.id).await.is_empty());
    assert_eq!(events(&pool, "store.order_paid", &o.id).await, paid);
    assert_eq!(order(s.svc(), &o.id).await.state, OrderState::Paid);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_that_never_went_out_or_waits_for_an_operator_is_told_as_it_stands() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let failed = |id: &String| vec![(id.clone(), "failed".to_owned())];

    let (o, fact) = paid_at_fake(&s, &f).await;
    let stopped = accepted(&s, &o, &[(0, 1)], UNIT, 0).await;
    s.svc().apply_reversal(&chargeback(&fact)).await.unwrap();
    run(&s, &pool, &o.id).await;
    assert_eq!(stands(&s, &stopped).await, PartialRefundState::Failed);
    assert_eq!(outcomes(&pool, &o.id).await, failed(&stopped));
    done_with(&pool, &o.id).await;

    let (o, _) = paid_at_fake(&s, &f).await;
    let barred = accepted(&s, &o, &[(0, 1)], UNIT, 0).await;
    sqlx::query("UPDATE store.orders SET state = 'refunded' WHERE id = $1")
        .bind(&o.id)
        .execute(&pool)
        .await
        .unwrap();
    run(&s, &pool, &o.id).await;
    assert_eq!(outcomes(&pool, &o.id).await, failed(&barred));
    done_with(&pool, &o.id).await;

    let (o, _) = paid_at_fake(&s, &f).await;
    let parked = accepted(&s, &o, &[(0, 1)], UNIT, 0).await;
    f.answer_refunds(RefundAnswers::LostBefore);
    f.lose_lookups(true);
    for _ in 0..MAX_JOB_ATTEMPTS {
        assert_eq!(stands(&s, &parked).await, PartialRefundState::Asked);
        run(&s, &pool, &o.id).await;
    }
    assert_eq!(stands(&s, &parked).await, PartialRefundState::WaitingForOperator);
    assert_eq!(outcomes(&pool, &o.id).await, [], "an unknown outcome is not told");
    f.lose_lookups(false);
    let refund = PartialRefund {
        id: parked.clone(),
        state: crate::partial_refunds::PartialRefundState::Parked,
    };
    age(&pool, &refund).await;
    s.svc().look_up_parked_refund(&parked).await.unwrap();
    assert_eq!(outcomes(&pool, &o.id).await, failed(&parked));
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

/// The provider's failure waits for the order behind a worker that records the refund as made.
#[tokio::test(flavor = "multi_thread")]
async fn the_events_of_one_refund_are_logged_in_the_order_of_its_states() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let (o, fact) = paid_at_fake(&s, &f).await;
    let id = accepted(&s, &o, &[(0, 1)], UNIT, 0).await;
    f.answer_refunds(RefundAnswers::Slow);
    run(&s, &pool, &o.id).await;
    let query = RefundQuery {
        refund_id: id.clone(),
        payment_ref: fact.payment_ref.clone(),
    };
    let mut held = f.find_refund(&query).await.unwrap().unwrap();
    held.standing = RefundStanding::Made;
    let refund = PartialRefund {
        id: id.clone(),
        state: crate::partial_refunds::PartialRefundState::Sent,
    };
    let claimed = claim(&s, &pool, &refund, &o.id).await;
    let hook = f.fail_refund(&id, "the account is closed").await.unwrap();

    let mut other = pool.begin().await.unwrap();
    lock_order_on(&mut other, &o.id).await.unwrap();
    let svc = s.svc().clone();
    let made = tokio::spawn(async move { svc.record_partial_refund(&claimed, RefundAnswer::Held(held)).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let svc = s.svc().clone();
    let failed = tokio::spawn(async move { svc.ingest_webhook("fake", &hook.headers, &hook.body).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!made.is_finished() && !failed.is_finished(), "both wait for the order");
    other.commit().await.unwrap();
    made.await.unwrap().unwrap();
    failed.await.unwrap().unwrap();

    assert_eq!(stands(&s, &id).await, PartialRefundState::Failed);
    let told: Vec<String> = outcomes(&pool, &o.id).await.into_iter().map(|(_, said)| said).collect();
    assert_eq!(told, ["made", "failed"]);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

/// The provider reports the whole payment of an order as returned; the store keeps the report for a lookup.
async fn report_returned(s: &Shop, fact: &VerifiedPayment) {
    let report = VerifiedReversal {
        order_id: fact.order_id.clone(),
        provider: fact.provider.clone(),
        payment_ref: fact.payment_ref.clone(),
        reversal_ref: unique("rev-"),
        reason: storeevents::RefundReason::Refund,
    };
    let outcome = s.svc().apply_reversal(&report).await.unwrap();
    assert_eq!(outcome, ReversalOutcome::InParts);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_refund_taken_back_is_told_again_only_once_it_is_made() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let (o, fact) = paid_at_fake(&s, &f).await;
    let id = accepted(&s, &o, &[(0, 1)], UNIT, 0).await;
    f.answer_refunds(RefundAnswers::Slow);
    run(&s, &pool, &o.id).await;
    let query = RefundQuery {
        refund_id: id.clone(),
        payment_ref: fact.payment_ref.clone(),
    };
    let mut held = f.find_refund(&query).await.unwrap().unwrap();
    held.standing = RefundStanding::Failed("the account is closed".into());
    let refund = PartialRefund {
        id: id.clone(),
        state: crate::partial_refunds::PartialRefundState::Sent,
    };
    let claimed = claim(&s, &pool, &refund, &o.id).await;
    s.svc()
        .record_partial_refund(&claimed, RefundAnswer::Held(held))
        .await
        .unwrap();
    f.confirm_refund(&id).await.unwrap();

    report_returned(&s, &fact).await;
    look(&s, &pool, &o.id).await;
    assert_eq!(stands(&s, &id).await, PartialRefundState::WaitingForOperator);
    let failed = (id.clone(), "failed".to_owned());
    assert_eq!(outcomes(&pool, &o.id).await, std::slice::from_ref(&failed));

    s.svc().look_up_parked_refund(&id).await.unwrap();
    assert_eq!(stands(&s, &id).await, PartialRefundState::Made);
    assert_eq!(outcomes(&pool, &o.id).await, [failed, (id, "made".to_owned())]);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

/// The lookup of the whole payment waits for a product while the provider's event arrives.
#[tokio::test(flavor = "multi_thread")]
async fn the_last_event_tells_where_a_refund_stands_after_a_lookup_of_the_whole_payment() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let (o, fact) = paid_at_fake(&s, &f).await;
    let second = product_in(s.svc(), &pool, &o.currency).await;
    sqlx::query("UPDATE store.order_lines SET product_id = $2 WHERE order_id = $1 AND idx = 1")
        .bind(&o.id)
        .bind(&second)
        .execute(&pool)
        .await
        .unwrap();
    let id = accepted(&s, &o, &[(0, 1)], UNIT, 0).await;
    f.answer_refunds(RefundAnswers::Slow);
    run(&s, &pool, &o.id).await;
    let query = RefundQuery {
        refund_id: id.clone(),
        payment_ref: fact.payment_ref.clone(),
    };
    let mut held = f.find_refund(&query).await.unwrap().unwrap();
    held.standing = RefundStanding::Failed("the account is closed".into());
    report_returned(&s, &fact).await;
    let returned = s.svc().claim_returned_payment().await.unwrap().unwrap();
    assert_eq!(returned.order_id, o.id);

    let mut other = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM store.products WHERE id IN ($1, $2) ORDER BY id DESC LIMIT 1 FOR UPDATE")
        .bind(&s.product)
        .bind(&second)
        .execute(&mut *other)
        .await
        .unwrap();
    let svc = s.svc().clone();
    let looked = tokio::spawn(async move { svc.record_returned_payment(&returned, Ok(vec![held])).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!looked.is_finished(), "the lookup waits for the product");
    let made = f.confirm_refund(&id).await.unwrap();
    s.svc().ingest_webhook("fake", &made.headers, &made.body).await.unwrap();
    other.commit().await.unwrap();
    looked.await.unwrap().unwrap();

    assert_eq!(stands(&s, &id).await, PartialRefundState::Failed);
    let told = outcomes(&pool, &o.id).await;
    assert_eq!(told.last(), Some(&(id, "failed".to_owned())), "{told:?}");
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_carries_the_sum_of_its_made_parts_in_every_read() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let (o, _) = paid_at_fake(&s, &f).await;
    let reads = || async {
        let who = opsapi::Identity::user(o.user_id.clone());
        let one = s.svc().get_my_order(who.clone(), o.id.clone()).await.unwrap();
        let listed = s.svc().my_orders(who, String::new(), 0).await.unwrap().items;
        let orders: Arc<dyn Orders> = s.svc().clone();
        assert_eq!(listed, std::slice::from_ref(&one));
        assert_eq!(orders.find_order(o.id.clone()).await.unwrap().as_ref(), Some(&one));
        one.refunded_in_parts
    };
    let first = accepted(&s, &o, &[(0, 1)], UNIT, PRICE).await;
    assert_eq!(reads().await, None, "asked for is not refunded");
    run(&s, &pool, &o.id).await;
    assert_eq!(reads().await, Some(UNIT + PRICE));
    accepted(&s, &o, &[(1, 1)], UNIT - 1, 0).await;
    assert_eq!(reads().await, Some(UNIT + PRICE));
    run(&s, &pool, &o.id).await;
    assert_eq!(reads().await, Some(2 * UNIT + PRICE - 1));
    deliver_events(&s, &f);
    f.fail_refund(&first, "the account is closed").await.unwrap();
    assert_eq!(reads().await, Some(UNIT - 1));
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}
