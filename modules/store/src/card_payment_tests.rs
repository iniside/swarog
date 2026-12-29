use std::time::Duration;

use opsapi::{Error, Status};
use serde_json::Value;
use storeapi::{
    AttentionReason, MismatchState, Order, OrderCardState, OrderState, ProblemChoice, StockDecision, Storefront,
    GIFT_CARD_CHANGING, GIFT_CARD_NOT_ENOUGH, GIFT_CARD_ORDER_NOT_OPEN, METHOD_CHANGE_STILL_OPEN,
};
use storeevents::RefundReason;
use tokio::task::JoinHandle;

use crate::card_on_order::tests::{
    assert_refused, attempts, card_of, open_at_fake, pass_when_due, put, run, take_off, with_card, Goes, CARD, OTHER,
    TOTAL,
};
use crate::order_cards::BY_CARD;
use crate::order_tests::{available, fed_product, line, own_product, paid_events, payment, reasons, user};
use crate::partial_refunds::{PartialRefundRequest, RefundLine};
use crate::payment_methods::tests::{Kit, Placed};
use crate::tests::unique;
use crate::{PaidOutcome, VerifiedPayment, VerifiedReversal, FAKE};

const PART: i64 = 1_800;
const DUE: i64 = TOTAL - PART;

async fn pay(k: &Kit, p: &Placed) -> Result<Order, Error> {
    Storefront::pay_order_with_card(k.svc().as_ref(), p.who.clone(), p.id.clone()).await
}

fn paying(k: &Kit, p: &Placed) -> JoinHandle<Result<Order, Error>> {
    let (svc, who, id) = (k.svc().clone(), p.who.clone(), p.id.clone());
    tokio::spawn(async move { svc.pay_order_with_card(who, id).await })
}

async fn order_of(k: &Kit, products: &[&str]) -> Placed {
    let who = user();
    let lines = products.iter().map(|id| line(id, 1)).collect();
    let made = k.svc().start_checkout(who.clone(), lines, unique("k-")).await.unwrap();
    Placed { who, id: made.id }
}

async fn at_provider(k: &Kit, p: &Placed, amount: i64) -> VerifiedPayment {
    VerifiedPayment {
        amount,
        ..payment(&k.order(p).await)
    }
}

/// How the order was paid: provider, reference and whether the reference is the row of its card.
async fn paid_by(k: &Kit, p: &Placed) -> (Option<String>, bool) {
    sqlx::query_as(
        "SELECT o.paid_provider, COALESCE(o.payment_ref = c.id, false) FROM store.orders o \
           JOIN store.order_cards c ON c.order_id = o.id AND c.state <> 'released' WHERE o.id = $1",
    )
    .bind(&p.id)
    .fetch_one(&k.pool)
    .await
    .unwrap()
}

/// What the event of the paid order says, without the names of the order and its buyer.
async fn told(k: &Kit, p: &Placed) -> Value {
    sqlx::query_scalar(
        "SELECT payload::jsonb - 'order_id' - 'user_id' FROM asyncevents.events \
          WHERE topic = 'store.order_paid' AND payload->>'order_id' = $1",
    )
    .bind(&p.id)
    .fetch_one(&k.pool)
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_wholly_by_card_is_paid_once_from_two_sides() {
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    let p = k.placed().await;
    k.press(&p, None).await.unwrap();
    put(&k, &p, OTHER).await.unwrap();
    cards.asked();
    let sides = [paying(&k, &p), paying(&k, &p)];
    for side in sides {
        let paid = side.await.unwrap().unwrap();
        assert_eq!(
            (paid.state, paid.total, paid.paid_provider.as_deref()),
            (OrderState::Paid, TOTAL, None)
        );
        assert_eq!(card_of(&paid), Some((OrderCardState::On, Some(TOTAL), Some("GC-1"), 0)));
    }
    assert_eq!(cards.asked(), [""; 0], "no other module is asked");
    assert_eq!(paid_events(&k.pool, &p.id).await, 1);
    assert_eq!(paid_by(&k, &p).await, (Some(BY_CARD.into()), true));
    assert_eq!(attempts(&k, &p).await, ["spending"]);
    assert_refused(take_off(&k, &p).await, GIFT_CARD_ORDER_NOT_OPEN);

    k.svc().cards_pass(10).await.unwrap();
    k.svc().drain_payment_jobs(10).await.unwrap();
    assert_eq!(
        (attempts(&k, &p).await, cards.left(OTHER)),
        (vec!["spent".into()], 95_000)
    );
    assert_eq!(pay(&k, &p).await.unwrap().state, OrderState::Paid, "a repeat");
    assert_eq!(
        (paid_events(&k.pool, &p.id).await, k.rows("payment_mismatches").await),
        (1, 0)
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mixed_order_is_paid_once_by_a_webhook_beside_a_check() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = k.placed().await;
    put(&k, &p, CARD).await.unwrap();
    let rest = at_provider(&k, &p, DUE).await;
    let (a, b) = tokio::join!(k.svc().mark_paid(rest.clone()), k.svc().mark_paid(rest));
    let mut both = [a.unwrap(), b.unwrap()];
    both.sort_by_key(|o| *o != PaidOutcome::Paid);
    assert_eq!(both, [PaidOutcome::Paid, PaidOutcome::Unchanged]);
    assert_eq!(
        (paid_events(&k.pool, &p.id).await, attempts(&k, &p).await),
        (1, vec!["spending".into()])
    );
    assert_eq!(paid_by(&k, &p).await, (Some(FAKE.into()), false));
    let paid = k.order(&p).await;
    assert_eq!((paid.total, card_of(&paid).unwrap().3), (TOTAL, DUE));
    k.svc().cards_pass(10).await.unwrap();
    assert_eq!((attempts(&k, &p).await, cards.left(CARD)), (vec!["spent".into()], 0));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_card_cannot_pay_is_refused() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = k.placed().await;
    assert_refused(pay(&k, &p).await, GIFT_CARD_NOT_ENOUGH);
    put(&k, &p, CARD).await.unwrap();
    assert_refused(pay(&k, &p).await, GIFT_CARD_NOT_ENOUGH);
    take_off(&k, &p).await.unwrap();
    cards.go(Goes::AnswerLost);
    assert!(put(&k, &p, OTHER).await.is_err());
    assert_refused(pay(&k, &p).await, GIFT_CARD_CHANGING);
    cards.go(Goes::Well);
    put(&k, &p, OTHER).await.unwrap();
    for state in ["removing", "releasing"] {
        sqlx::query("UPDATE store.order_cards SET state = $2 WHERE order_id = $1 AND state <> 'released'")
            .bind(&p.id)
            .bind(state)
            .execute(&k.pool)
            .await
            .unwrap();
        assert_refused(pay(&k, &p).await, GIFT_CARD_CHANGING);
    }
    run(
        &k,
        "UPDATE store.order_cards SET state = 'held' WHERE order_id = $1 AND state <> 'released'",
        &p,
    )
    .await;
    for (who, id) in [
        (user(), p.id.clone()),
        (p.who.clone(), CARD.into()),
        (user(), "no\0order".into()),
    ] {
        let not_theirs = Placed { who, id };
        assert_eq!(pay(&k, &not_theirs).await.unwrap_err().status, Status::NotFound);
    }

    run(&k, "UPDATE store.orders SET expires_at = now() WHERE id = $1", &p).await;
    assert_refused(pay(&k, &p).await, GIFT_CARD_ORDER_NOT_OPEN);
    k.svc().cancel_order(p.who.clone(), p.id.clone()).await.unwrap();
    assert_refused(pay(&k, &p).await, GIFT_CARD_ORDER_NOT_OPEN);
    assert_eq!(paid_events(&k.pool, &p.id).await, 0);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_is_not_surely_closed_stops_the_card_and_a_lost_one_is_looked_for() {
    let Some((k, _)) = with_card(PART).await else { return };
    let p = k.placed().await;
    put(&k, &p, OTHER).await.unwrap();
    run(
        &k,
        "INSERT INTO store.payment_sessions (order_id, provider, session_id, redirect_url) \
         VALUES ($1, 'fake', 'later', 'http://x')",
        &p,
    )
    .await;
    assert_refused(pay(&k, &p).await, METHOD_CHANGE_STILL_OPEN);
    run(&k, "DELETE FROM store.payment_sessions WHERE order_id = $1", &p).await;
    run(
        &k,
        "INSERT INTO store.payment_jobs (kind, order_id, provider, ref) VALUES ('expire_checkout', $1, 'fake', 'late')",
        &p,
    )
    .await;
    assert_refused(pay(&k, &p).await, METHOD_CHANGE_STILL_OPEN);
    k.svc().drain_payment_jobs(10).await.unwrap();

    run(
        &k,
        "INSERT INTO store.payment_sessions (order_id, provider) VALUES ($1, 'fake')",
        &p,
    )
    .await;
    assert_eq!(pay(&k, &p).await.unwrap().state, OrderState::Paid);
    assert_eq!(k.rows("session_takeovers").await, 1);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stock_and_the_event_are_those_of_any_order() {
    let Some((k, _)) = with_card(PART).await else { return };
    let (own, _) = own_product(k.svc(), &k.pool, 5).await;
    let (fed, _) = fed_product(k.svc(), &k.pool, &unique("f"), 5).await;
    for product in [&own, &fed] {
        let plain = order_of(&k, &[product]).await;
        let total = k.order(&plain).await.total;
        let fact = at_provider(&k, &plain, total).await;
        assert_eq!(k.svc().mark_paid(fact).await.unwrap(), PaidOutcome::Paid);
        assert_eq!(available(k.svc(), product).await, 4);

        let by_card = order_of(&k, &[product]).await;
        put(&k, &by_card, OTHER).await.unwrap();
        let paid = pay(&k, &by_card).await.unwrap();
        assert_eq!(available(k.svc(), product).await, 3);
        assert_eq!(told(&k, &by_card).await, told(&k, &plain).await);
        assert_eq!((paid.attention, paid.paid_at.is_some()), (vec![], true));
    }
    let kept = "SELECT (SELECT sum(level) FROM store.stock_levels)::bigint, \
                       (SELECT count(*) FROM store.order_lines WHERE committed), \
                       (SELECT count(*) FROM store.reservations)";
    let kept: (i64, i64, i64) = sqlx::query_as(kept).fetch_one(&k.pool).await.unwrap();
    assert_eq!(kept, (8, 2, 0), "the feeder's level stays until it tells");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_and_a_checkout_of_the_same_products_do_not_stop_a_payment_by_card() {
    let Some((k, _)) = with_card(PART).await else { return };
    let (a, _) = own_product(k.svc(), &k.pool, 50).await;
    let (b, _) = own_product(k.svc(), &k.pool, 50).await;
    for _ in 0..8 {
        let by_card = order_of(&k, &[&a, &b]).await;
        put(&k, &by_card, OTHER).await.unwrap();
        let at_fake = order_of(&k, &[&b, &a]).await;
        let total = k.order(&at_fake).await.total;
        let fact = at_provider(&k, &at_fake, total).await;
        let (one, other) = ([b.as_str(), a.as_str()], [a.as_str(), b.as_str()]);
        let all = async {
            tokio::join!(
                pay(&k, &by_card),
                k.svc().mark_paid(fact),
                order_of(&k, &one),
                order_of(&k, &other),
            )
        };
        let (card, fake, ..) = tokio::time::timeout(Duration::from_secs(20), all).await.unwrap();
        assert_eq!(
            (card.unwrap().state, fake.unwrap()),
            (OrderState::Paid, PaidOutcome::Paid)
        );
    }
    for product in [&a, &b] {
        assert_eq!(available(k.svc(), product).await, 50 - 8 * 4);
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_between_marking_and_spending_ends_in_one_spending() {
    for goes in [Goes::Away, Goes::AnswerLost] {
        let Some((k, cards)) = with_card(PART).await else {
            return;
        };
        let p = k.placed().await;
        put(&k, &p, CARD).await.unwrap();
        let rest = at_provider(&k, &p, DUE).await;
        k.svc().mark_paid(rest).await.unwrap();
        cards.asked();
        cards.go(goes);
        for _ in 0..2 {
            pass_when_due(&k, &p).await;
            assert_eq!(attempts(&k, &p).await, ["spending"]);
        }
        cards.go(Goes::Well);
        pass_when_due(&k, &p).await;
        assert_eq!((attempts(&k, &p).await, cards.left(CARD)), (vec!["spent".into()], 0));
        pass_when_due(&k, &p).await;
        assert_eq!(cards.asked(), ["spend"; 3], "a card that is spent is not told again");
        assert_eq!(reasons(&k.order(&p).await), []);
        k.close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hold_that_is_not_there_when_it_is_to_be_spent_is_shown_to_the_operator() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let (gone, away) = (k.placed().await, k.placed().await);
    for p in [&gone, &away] {
        put(&k, p, OTHER).await.unwrap();
        pay(&k, p).await.unwrap();
    }
    // The first order's hold is released behind the store's back, the second's is not known at all.
    let key: String = sqlx::query_scalar("SELECT id FROM store.order_cards WHERE order_id = $1")
        .bind(&gone.id)
        .fetch_one(&k.pool)
        .await
        .unwrap();
    let _ = giftcardsapi::Holds::release(cards.as_ref(), key).await.unwrap();
    pass_when_due(&k, &gone).await;
    for (p, why) in [(&gone, "released"), (&away, "does not know")] {
        if p.id == away.id {
            sqlx::query("UPDATE store.order_cards SET state = 'spending', next_attempt_at = now() WHERE order_id = $1")
                .bind(&p.id)
                .execute(&k.pool)
                .await
                .unwrap();
            cards.forget();
            pass_when_due(&k, p).await;
        }
        let shown = k.order(p).await;
        assert_eq!(
            (shown.state, reasons(&shown)),
            (OrderState::Paid, vec![AttentionReason::RefundFailed])
        );
        assert_eq!(attempts(&k, p).await, ["refused"]);
        let open = k.svc().open_refund_problems(&p.id).await.unwrap();
        let [problem] = &open.problems[..] else {
            panic!("{open:?}")
        };
        assert_eq!((problem.kind.as_str(), problem.amount), ("card_refused", Some(TOTAL)));
        assert!(problem.detail.as_ref().unwrap().contains(why), "{problem:?}");
        k.svc()
            .settle_refund_problems(&p.id, &open.seen, "op", "paid in cash")
            .await
            .unwrap();
        assert_eq!(reasons(&k.order(p).await), []);
    }
    cards.asked();
    k.svc().cards_pass(10).await.unwrap();
    assert_eq!(cards.asked(), [""; 0], "it is for good");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_after_the_release_goes_back_by_itself() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = k.placed().await;
    put(&k, &p, CARD).await.unwrap();
    let session = k.press(&p, None).await.unwrap();
    let hook = k.pay(&session).await;
    // The provider's word is late: the order is cancelled and its card released before.
    k.svc().cancel_order(p.who.clone(), p.id.clone()).await.unwrap();
    run(&k, "DELETE FROM store.payment_jobs WHERE order_id = $1", &p).await;
    run(
        &k,
        "UPDATE store.order_cards SET state = 'releasing', next_attempt_at = now() WHERE order_id = $1",
        &p,
    )
    .await;
    k.svc().cards_pass(10).await.unwrap();
    assert_eq!(
        (attempts(&k, &p).await, cards.left(CARD)),
        (vec!["released".into()], PART)
    );

    k.deliver(&hook).await;
    let kept = k.order(&p).await;
    assert_eq!(
        (kept.state, reasons(&kept)),
        (OrderState::Cancelled, vec![AttentionReason::PaymentMismatch])
    );
    k.svc().drain_payment_jobs(10).await.unwrap();
    let back = k.order(&p).await;
    let [returned] = &back.mismatched_payments[..] else {
        panic!("{back:?}")
    };
    assert_eq!((returned.amount, returned.state), (DUE, MismatchState::Returned));
    assert_eq!(
        (back.state, reasons(&back), back.paid_at),
        (OrderState::Cancelled, vec![], None)
    );
    assert_eq!(paid_events(&k.pool, &p.id).await, 0);

    // Beside a card that still holds, what is due pays the order; without any card a mismatch waits as before.
    let p = k.placed().await;
    put(&k, &p, CARD).await.unwrap();
    let rest = at_provider(&k, &p, DUE).await;
    k.svc().cancel_order(p.who.clone(), p.id.clone()).await.unwrap();
    assert_eq!(k.svc().mark_paid(rest).await.unwrap(), PaidOutcome::PaidAfterCancel);
    assert_eq!(attempts(&k, &p).await, ["spending"]);
    let p = k.placed().await;
    let other = at_provider(&k, &p, DUE).await;
    k.svc().cancel_order(p.who.clone(), p.id.clone()).await.unwrap();
    assert_eq!(k.svc().mark_paid(other).await.unwrap(), PaidOutcome::Mismatch);
    assert_eq!(k.order(&p).await.mismatched_payments[0].state, MismatchState::Held);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_cancelled_while_its_card_is_taken_off_keeps_the_hold_until_the_worker_looks() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = k.placed().await;
    put(&k, &p, CARD).await.unwrap();
    k.press(&p, None).await.unwrap();
    let barrier = k.watched.hold("session state");
    let (svc, who, id) = (k.svc().clone(), p.who.clone(), p.id.clone());
    let taking = tokio::spawn(async move { svc.take_card_off_order(who, id).await });
    k.watched.reached().await;
    k.svc().cancel_order(p.who.clone(), p.id.clone()).await.unwrap();
    barrier.wait().await;
    assert_refused(taking.await.unwrap(), GIFT_CARD_ORDER_NOT_OPEN);
    assert_eq!((attempts(&k, &p).await, cards.left(CARD)), (vec!["held".into()], 0));
    k.svc().drain_payment_jobs(10).await.unwrap();
    pass_when_due(&k, &p).await;
    assert_eq!(
        (attempts(&k, &p).await, cards.left(CARD)),
        (vec!["released".into()], PART)
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_session_nobody_can_look_for_keeps_the_hold_until_it_ended() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = k.placed().await;
    put(&k, &p, CARD).await.unwrap();
    run(
        &k,
        "INSERT INTO store.session_takeovers (order_id, provider, attempts, next_attempt_at) \
         VALUES ($1, 'gone', 7, now())",
        &p,
    )
    .await;
    k.svc().cancel_order(p.who.clone(), p.id.clone()).await.unwrap();
    assert_eq!(k.svc().drain_takeovers(10).await.unwrap(), 1, "it is given up");
    assert_eq!(k.svc().drain_takeovers(10).await.unwrap(), 0);
    pass_when_due(&k, &p).await;
    assert_eq!((attempts(&k, &p).await, cards.left(CARD)), (vec!["held".into()], 0));

    for (ended, state) in [("1 minute", "held"), ("3 minutes", "released")] {
        sqlx::query("UPDATE store.orders SET expires_at = now() - $2::text::interval WHERE id = $1")
            .bind(&p.id)
            .bind(ended)
            .execute(&k.pool)
            .await
            .unwrap();
        run(
            &k,
            "UPDATE store.session_takeovers SET next_attempt_at = now() WHERE order_id = $1",
            &p,
        )
        .await;
        assert_eq!(k.svc().drain_takeovers(10).await.unwrap(), 1);
        pass_when_due(&k, &p).await;
        assert_eq!(attempts(&k, &p).await, [state], "{ended}");
    }
    assert_eq!((k.rows("session_takeovers").await, cards.left(CARD)), (0, PART));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_refund_of_an_order_with_a_card_is_begun_yet() {
    let Some((k, _)) = with_card(PART).await else { return };
    let (mixed, whole) = (k.placed().await, k.placed().await);
    put(&k, &mixed, CARD).await.unwrap();
    let rest = at_provider(&k, &mixed, DUE).await;
    k.svc().mark_paid(rest.clone()).await.unwrap();
    put(&k, &whole, OTHER).await.unwrap();
    pay(&k, &whole).await.unwrap();
    for p in [&mixed, &whole] {
        let e = k.svc().request_refund(&p.id).await.unwrap_err();
        assert!(e.status == Status::Conflict && e.msg.contains("gift card"), "{}", e.msg);
        let part = PartialRefundRequest {
            order_id: p.id.clone(),
            key: unique("r-"),
            lines: vec![RefundLine { idx: 0, quantity: 1 }],
            lines_amount: 100,
            delivery_amount: 0,
        };
        for _ in 0..2 {
            let e: Error = k.svc().request_partial_refund(&part).await.unwrap_err().into();
            assert!(e.status == Status::Conflict && e.msg.contains("gift card"), "{}", e.msg);
        }
        run(
            &k,
            "INSERT INTO store.order_attention (order_id, reason) VALUES ($1, 'out_of_stock')",
            p,
        )
        .await;
        assert_eq!(k.order(p).await.open_stock_choices, Some(vec![StockDecision::Wait]));
        let user_id = p.who.user_id().unwrap();
        let asked = k.svc().choose_on_problem(user_id, &p.id, ProblemChoice::Refund).await;
        assert_eq!(asked.unwrap_err().status, Status::Conflict);
    }
    assert_eq!(
        k.svc().request_auto_refunds_after(Some(Duration::ZERO)).await.unwrap(),
        0
    );
    for table in ["partial_refunds", "partial_refund_refusals"] {
        assert_eq!(k.rows(table).await, 0, "{table}: the same request may be taken later");
    }
    let refunds = "SELECT count(*) FROM store.payment_jobs WHERE kind = 'refund'";
    assert_eq!(
        sqlx::query_scalar::<_, i64>(refunds).fetch_one(&k.pool).await.unwrap(),
        0
    );

    // The provider returned its part without being asked.
    let returned = VerifiedReversal {
        order_id: mixed.id.clone(),
        provider: rest.provider,
        payment_ref: rest.payment_ref,
        reversal_ref: "re".into(),
        reason: RefundReason::Refund,
    };
    k.svc().apply_reversal(&returned).await.unwrap();
    let shown = k.order(&mixed).await;
    assert_eq!(
        (shown.state, reasons(&shown)),
        (OrderState::Refunded, vec![AttentionReason::RefundFailed])
    );
    let open = k.svc().open_refund_problems(&mixed.id).await.unwrap().problems;
    let open: Vec<_> = open.iter().map(|o| (o.kind.as_str(), o.amount)).collect();
    assert_eq!(open, [("card_kept", Some(PART))]);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_that_is_starting_beside_a_card_that_covers_all_gives_out_no_page() {
    let Some((k, _)) = with_card(PART).await else { return };
    let p = k.placed().await;
    let barrier = k.watched.hold("create None");
    let (svc, who, id) = (k.svc().clone(), p.who.clone(), p.id.clone());
    let starting = tokio::spawn(async move { svc.begin_payment(who, id, FAKE.into(), None, None).await });
    k.watched.reached().await;
    put(&k, &p, OTHER).await.unwrap();
    assert_eq!(pay(&k, &p).await.unwrap().state, OrderState::Paid);
    barrier.wait().await;
    assert_eq!(starting.await.unwrap().unwrap_err().status, Status::Conflict);
    k.svc().drain_payment_jobs(10).await.unwrap();
    assert_eq!(open_at_fake(&k, &p).await, [0_i64; 0]);
    assert_eq!(paid_events(&k.pool, &p.id).await, 1);
    k.close().await;
}
