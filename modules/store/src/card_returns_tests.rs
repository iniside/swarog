use std::sync::Arc;
use std::time::Duration;

use giftcardsapi::{GiveBackAnswer, Holds, SpendAnswer};
use opsapi::Status;
use storeapi::{AttentionReason, MismatchState, OrderState, ProblemAnswer, ProblemChoice, RefundRefusal};
use storeevents::RefundReason;

use super::DisputedCard;
use crate::card_on_order::tests::{
    attempts, pass_when_due, put, run, take_off, with_card, Cards, Goes, CARD, OTHER, TOTAL,
};
use crate::card_payment::tests::{at_provider, pay};
use crate::order_tests::reasons;
use crate::partial_refunds::{NotAsked, PartialRefundRequest, RefundLine};
use crate::payment_methods::tests::{Kit, Placed};
use crate::refunds::{JobOutcome, MAX_JOB_ATTEMPTS};
use crate::tests::unique;
use crate::{PaidOutcome, ReversalOutcome, VerifiedPayment, VerifiedReversal};

pub(crate) const PART: i64 = 1_800;
pub(crate) const DUE: i64 = TOTAL - PART;

/// An order paid with `PART` of `CARD` and the rest at the fake provider, its card spent.
pub(crate) async fn mixed(k: &Kit) -> Placed {
    let p = k.placed().await;
    put(k, &p, CARD).await.unwrap();
    let session = k.press(&p, None).await.unwrap();
    let hook = k.pay(&session).await;
    k.deliver(&hook).await;
    k.svc().cards_pass(10).await.unwrap();
    assert_eq!(attempts(k, &p).await, ["spent"]);
    p
}

/// An order paid wholly by `OTHER`, its card spent.
pub(crate) async fn wholly(k: &Kit) -> Placed {
    let p = k.placed().await;
    put(k, &p, OTHER).await.unwrap();
    pay(k, &p).await.unwrap();
    k.svc().cards_pass(10).await.unwrap();
    assert_eq!(attempts(k, &p).await, ["spent"]);
    p
}

/// The return of the order's card beside a payment outside: state and amount.
pub(crate) async fn returns(k: &Kit, p: &Placed) -> Vec<(String, i64)> {
    sqlx::query_as("SELECT state, amount FROM store.card_returns WHERE order_id = $1 ORDER BY created_at")
        .bind(&p.id)
        .fetch_all(&k.pool)
        .await
        .unwrap()
}

/// The refund jobs of the order: provider, state and amount.
pub(crate) async fn jobs(k: &Kit, p: &Placed) -> Vec<(String, String, i64)> {
    sqlx::query_as(
        "SELECT provider, state, amount FROM store.payment_jobs WHERE order_id = $1 AND kind = 'refund' ORDER BY created_at",
    )
    .bind(&p.id)
    .fetch_all(&k.pool)
    .await
    .unwrap()
}

pub(crate) async fn refunds_told(k: &Kit, p: &Placed) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM asyncevents.events WHERE topic = 'store.order_refunded' AND payload->>'order_id' = $1",
    )
    .bind(&p.id)
    .fetch_one(&k.pool)
    .await
    .unwrap()
}

pub(crate) async fn problems(k: &Kit, p: &Placed) -> Vec<(String, Option<i64>)> {
    let open = k.svc().open_refund_problems(&p.id).await.unwrap().problems;
    open.into_iter().map(|o| (o.kind, o.amount)).collect()
}

pub(crate) async fn settle(k: &Kit, p: &Placed) {
    let open = k.svc().open_refund_problems(&p.id).await.unwrap();
    k.svc()
        .settle_refund_problems(&p.id, &open.seen, "op", "paid in cash")
        .await
        .unwrap();
    assert_eq!(reasons(&k.order(p).await), []);
}

/// A pass over the returns once everything of the order is due.
pub(crate) async fn give_back(k: &Kit, p: &Placed) {
    for due in [
        "UPDATE store.card_returns SET next_attempt_at = now() WHERE order_id = $1 AND next_attempt_at IS NOT NULL",
        "UPDATE store.payment_jobs SET next_attempt_at = now() WHERE order_id = $1",
        "UPDATE store.partial_refunds SET next_attempt_at = now() WHERE order_id = $1",
    ] {
        run(k, due, p).await;
    }
    k.svc().card_returns_pass(10).await.unwrap();
}

async fn paid_by(k: &Kit, p: &Placed) -> (String, String) {
    sqlx::query_as("SELECT paid_provider, payment_ref FROM store.orders WHERE id = $1")
        .bind(&p.id)
        .fetch_one(&k.pool)
        .await
        .unwrap()
}

pub(crate) async fn reversed(k: &Kit, p: &Placed, reason: RefundReason) -> ReversalOutcome {
    let (provider, payment_ref) = paid_by(k, p).await;
    let fact = VerifiedReversal {
        order_id: p.id.clone(),
        provider,
        payment_ref,
        reversal_ref: unique("re-"),
        reason,
    };
    k.svc().apply_reversal(&fact).await.unwrap()
}

async fn short(k: &Kit, p: &Placed) {
    let flag = "INSERT INTO store.order_attention (order_id, reason) VALUES ($1, 'out_of_stock')";
    run(k, flag, p).await;
}

fn returned(amount: i64) -> Vec<(String, i64)> {
    vec![("returned".into(), amount)]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mixed_order_goes_back_in_two_parts_and_is_told_once() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed(&k).await;
    for _ in 0..2 {
        k.svc().request_refund(&p.id).await.unwrap();
    }
    give_back(&k, &p).await;
    assert_eq!(
        (returns(&k, &p).await, cards.left(CARD)),
        (vec![], 0),
        "the provider's part comes first"
    );
    k.svc().drain_payment_jobs(10).await.unwrap();
    assert_eq!(jobs(&k, &p).await, [("fake".into(), "done".into(), DUE)]);
    let back = k.order(&p).await;
    assert_eq!((back.state, reasons(&back)), (OrderState::Refunded, vec![]));
    assert_eq!(returns(&k, &p).await, [("pending".into(), PART)]);

    cards.asked();
    cards.go(Goes::AnswerLost);
    give_back(&k, &p).await;
    cards.go(Goes::Well);
    for _ in 0..2 {
        give_back(&k, &p).await;
    }
    assert_eq!(
        cards.asked(),
        ["give back"; 2],
        "a return that landed is not asked again"
    );
    assert_eq!((returns(&k, &p).await, cards.left(CARD)), (returned(PART), PART));
    assert_eq!(reversed(&k, &p, RefundReason::Refund).await, ReversalOutcome::Unchanged);
    assert_eq!((refunds_told(&k, &p).await, returns(&k, &p).await), (1, returned(PART)));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_wholly_by_card_goes_back_once_also_when_its_refund_is_asked_again() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = wholly(&k).await;
    k.svc().request_refund(&p.id).await.unwrap();
    k.svc().drain_payment_jobs(10).await.unwrap();
    assert_eq!(jobs(&k, &p).await, [("giftcards".into(), "pending".into(), TOTAL)]);

    // The first return lands and every answer is lost, until the job is given up.
    cards.go(Goes::AnswerLost);
    for _ in 0..MAX_JOB_ATTEMPTS {
        give_back(&k, &p).await;
    }
    assert_eq!(cards.left(OTHER), 100_000);
    assert_eq!(problems(&k, &p).await, [("whole_parked".into(), Some(TOTAL))]);
    assert_eq!(k.order(&p).await.state, OrderState::Paid);

    cards.go(Goes::Well);
    k.svc().request_refund(&p.id).await.unwrap();
    give_back(&k, &p).await;
    let back = k.order(&p).await;
    assert_eq!((back.state, reasons(&back)), (OrderState::Refunded, vec![]));
    assert_eq!((cards.left(OTHER), refunds_told(&k, &p).await), (100_000, 1));
    assert_eq!(jobs(&k, &p).await, [("giftcards".into(), "done".into(), TOTAL)]);
    assert_eq!(k.rows("card_returns").await, 0, "there is no second return");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_card_waits_for_a_provider_that_refunds_later_or_refuses() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed(&k).await;
    k.svc().request_refund(&p.id).await.unwrap();
    for (outcome, open) in [
        (JobOutcome::InFlight("not yet".into()), vec![]),
        (
            JobOutcome::Park("refused".into()),
            vec![("whole_parked".into(), Some(DUE))],
        ),
    ] {
        run(
            &k,
            "UPDATE store.payment_jobs SET next_attempt_at = now() WHERE order_id = $1",
            &p,
        )
        .await;
        let job = k.svc().claim_job().await.unwrap().unwrap();
        k.svc().record_job(&job, outcome).await.unwrap();
        k.svc().card_returns_pass(10).await.unwrap();
        assert_eq!(
            (k.order(&p).await.state, problems(&k, &p).await),
            (OrderState::Paid, open)
        );
        assert_eq!((returns(&k, &p).await, cards.left(CARD)), (vec![], 0));
    }
    k.svc().request_refund(&p.id).await.unwrap();
    k.svc().drain_payment_jobs(10).await.unwrap();
    give_back(&k, &p).await;
    assert_eq!((returns(&k, &p).await, cards.left(CARD)), (returned(PART), PART));
    assert_eq!((problems(&k, &p).await, refunds_told(&k, &p).await), (vec![], 1));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn gift_cards_that_are_away_delay_no_other_refund_and_are_shown_after_a_while() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let (part, whole) = (mixed(&k).await, wholly(&k).await);
    let other = k.placed().await;
    let session = k.press(&other, None).await.unwrap();
    k.deliver(&k.pay(&session).await).await;
    cards.go(Goes::Away);
    cards.asked();
    for p in [&whole, &part, &other] {
        k.svc().request_refund(&p.id).await.unwrap();
    }
    k.svc().drain_payment_jobs(10).await.unwrap();
    assert_eq!(cards.asked(), [""; 0], "the lane of the providers asks no gift cards");
    for p in [&part, &other] {
        assert_eq!(k.order(p).await.state, OrderState::Refunded);
    }
    for attempt in 1..=MAX_JOB_ATTEMPTS {
        give_back(&k, &part).await;
        let shown = (attempt == MAX_JOB_ATTEMPTS).then(|| ("card_return_unclear".to_owned(), Some(PART)));
        assert_eq!(problems(&k, &part).await, Vec::from_iter(shown), "{attempt}");
    }
    cards.go(Goes::Well);
    for p in [&part, &whole] {
        k.svc().request_refund(&whole.id).await.unwrap();
        give_back(&k, p).await;
        let back = k.order(p).await;
        assert_eq!((back.state, reasons(&back)), (OrderState::Refunded, vec![]));
    }
    assert_eq!((cards.left(CARD), cards.left(OTHER)), (PART, 100_000));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dispute_leaves_the_card_to_the_operator_and_a_refund_beside_it_returns_it_once() {
    let Some((k, cards)) = with_card(3 * PART).await else {
        return;
    };
    let p = mixed_of(&k, &cards).await;
    let give = |p: &Placed| {
        let (svc, id) = (k.svc().clone(), p.id.clone());
        async move { svc.return_card_of_dispute(&id, "op", "the bank kept its part").await }
    };
    assert_eq!(give(&p).await.unwrap(), DisputedCard::NotDisputed);
    reversed(&k, &p, RefundReason::Chargeback).await;
    give_back(&k, &p).await;
    assert_eq!((returns(&k, &p).await, problems(&k, &p).await), (vec![], vec![]));
    assert_eq!(give(&p).await.unwrap(), DisputedCard::Queued);
    assert_eq!(give(&p).await.unwrap(), DisputedCard::Standing);
    let before = cards.left(CARD);
    give_back(&k, &p).await;
    reversed(&k, &p, RefundReason::Refund).await;
    give_back(&k, &p).await;
    assert_eq!(
        (returns(&k, &p).await, cards.left(CARD)),
        (returned(PART), before + PART)
    );
    assert_eq!(k.order(&p).await.state, OrderState::Chargeback);
    let by: (Option<String>, Option<String>) =
        sqlx::query_as("SELECT asked_by, note FROM store.card_returns WHERE order_id = $1")
            .bind(&p.id)
            .fetch_one(&k.pool)
            .await
            .unwrap();
    assert_eq!(by, (Some("op".into()), Some("the bank kept its part".into())));

    // The other way round the refund returned it already.
    let p = mixed_of(&k, &cards).await;
    reversed(&k, &p, RefundReason::Refund).await;
    reversed(&k, &p, RefundReason::Chargeback).await;
    assert_eq!(give(&p).await.unwrap(), DisputedCard::Standing);

    let plain = k.placed().await;
    let fact = at_provider(&k, &plain, TOTAL).await;
    k.svc().mark_paid(fact).await.unwrap();
    reversed(&k, &plain, RefundReason::Chargeback).await;
    assert_eq!(give(&plain).await.unwrap(), DisputedCard::NoCard);
    let nameless = k.svc().return_card_of_dispute(&p.id, "op", "").await;
    assert_eq!(nameless.unwrap_err().status, Status::Invalid);
    k.close().await;
}

/// A mixed order whose card pays `PART` though more is left on it.
pub(crate) async fn mixed_of(k: &Kit, cards: &Arc<Cards>) -> Placed {
    let p = k.placed().await;
    cards.go(Goes::Well);
    put(k, &p, CARD).await.unwrap();
    run(k, "UPDATE store.order_cards SET amount = 1800 WHERE order_id = $1", &p).await;
    let fact = at_provider(k, &p, DUE).await;
    assert_eq!(k.svc().mark_paid(fact).await.unwrap(), PaidOutcome::Paid);
    p
}

#[tokio::test(flavor = "multi_thread")]
async fn a_return_the_operator_settled_is_not_asked_any_more() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed(&k).await;
    k.svc().request_refund(&p.id).await.unwrap();
    k.svc().drain_payment_jobs(10).await.unwrap();
    cards.go(Goes::Away);
    for _ in 1..MAX_JOB_ATTEMPTS {
        give_back(&k, &p).await;
    }
    // Nothing is shown yet, so there is nothing to settle and it goes on.
    settle(&k, &p).await;
    give_back(&k, &p).await;
    assert_eq!(problems(&k, &p).await, [("card_return_unclear".into(), Some(PART))]);
    settle(&k, &p).await;
    cards.go(Goes::Well);
    cards.asked();
    give_back(&k, &p).await;
    assert_eq!((cards.asked(), cards.left(CARD)), (vec![], 0), "it was paid in cash");
    assert_eq!(returns(&k, &p).await, [("unclear".into(), PART)]);
    assert_eq!(problems(&k, &p).await, []);
    k.close().await;
}

/// Only `payments` tells of a whole refund that fails later, and a card is on no order it charges yet: the word is given here.
#[tokio::test(flavor = "multi_thread")]
async fn a_whole_refund_that_fails_after_the_card_got_its_part_is_made_again_without_the_card() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed(&k).await;
    k.svc().request_refund(&p.id).await.unwrap();
    k.svc().drain_payment_jobs(10).await.unwrap();
    give_back(&k, &p).await;
    let (provider, payment_ref) = paid_by(&k, &p).await;
    let mut tx = k.pool.begin().await.unwrap();
    sqlx::query("SELECT store.whole_refund_failed($1, $2, $3, $4, 'PLN', 'the account is closed')")
        .bind(&p.id)
        .bind(&provider)
        .bind(&payment_ref)
        .bind(DUE)
        .execute(&mut *tx)
        .await
        .unwrap();
    crate::refund_problems::settle_attention_on(&mut tx, &p.id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(problems(&k, &p).await, [("whole_parked".into(), Some(DUE))]);
    k.svc().request_refund_payment(&provider, &payment_ref).await.unwrap();
    assert_eq!(jobs(&k, &p).await, [("fake".into(), "pending".into(), DUE)]);
    cards.asked();
    k.svc().drain_payment_jobs(10).await.unwrap();
    give_back(&k, &p).await;
    assert_eq!(jobs(&k, &p).await, [("fake".into(), "done".into(), DUE)]);
    assert_eq!((cards.asked(), cards.left(CARD)), (vec![], PART));
    assert_eq!(
        (returns(&k, &p).await, problems(&k, &p).await),
        (returned(PART), vec![])
    );
    assert_eq!(refunds_told(&k, &p).await, 1);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_card_that_can_take_nothing_back_is_the_operator_s() {
    let Some((k, cards)) = with_card(100 * PART).await else {
        return;
    };
    for (answer, why) in [
        (GiveBackAnswer::CardClosed, "closed"),
        (GiveBackAnswer::OtherContents, "another amount"),
        (GiveBackAnswer::TooMuch { left: 7 }, "only 7"),
        (GiveBackAnswer::Released, "released"),
        (GiveBackAnswer::NoSuchHold, "does not know"),
    ] {
        let p = mixed_of(&k, &cards).await;
        reversed(&k, &p, RefundReason::Refund).await;
        cards.go(Goes::GivesBack(answer));
        give_back(&k, &p).await;
        assert_eq!(
            (k.order(&p).await.state, refunds_told(&k, &p).await),
            (OrderState::Refunded, 1)
        );
        assert_eq!(problems(&k, &p).await, [("card_return_refused".into(), Some(PART))]);
        let open = k.svc().open_refund_problems(&p.id).await.unwrap().problems;
        assert!(open[0].detail.as_ref().unwrap().contains(why), "{open:?}");
        settle(&k, &p).await;
        cards.asked();
        give_back(&k, &p).await;
        assert_eq!(cards.asked(), [""; 0], "it is for good");
    }

    // Wholly by card the order stays paid until the operator deals with it.
    cards.go(Goes::Well);
    let p = wholly(&k).await;
    cards.go(Goes::GivesBack(GiveBackAnswer::CardClosed));
    k.svc().request_refund(&p.id).await.unwrap();
    give_back(&k, &p).await;
    assert_eq!(problems(&k, &p).await, [("whole_parked".into(), Some(TOTAL))]);
    assert_eq!(
        (k.order(&p).await.state, refunds_told(&k, &p).await),
        (OrderState::Paid, 0)
    );
    settle(&k, &p).await;
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_card_that_was_never_spent_gets_nothing_and_giftcards_is_not_asked() {
    let Some((k, cards)) = with_card(3 * PART).await else {
        return;
    };
    let p = mixed_of(&k, &cards).await;
    cards.forget();
    pass_when_due(&k, &p).await;
    assert_eq!(attempts(&k, &p).await, ["refused"]);
    settle(&k, &p).await;
    cards.asked();
    reversed(&k, &p, RefundReason::Refund).await;
    give_back(&k, &p).await;
    assert_eq!(cards.asked(), [""; 0]);
    assert_eq!(problems(&k, &p).await, [("card_return_refused".into(), Some(PART))]);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_an_older_store_refunded_gets_its_card_back_unless_the_operator_did_it() {
    let Some((k, cards)) = with_card(3 * PART).await else {
        return;
    };
    let (left, by_hand) = (mixed_of(&k, &cards).await, mixed_of(&k, &cards).await);
    for p in [&left, &by_hand] {
        run(&k, "UPDATE store.orders SET state = 'refunded' WHERE id = $1", p).await;
        run(&k, "SELECT store.settle_refund_attention($1)", p).await;
        assert_eq!(problems(&k, p).await, [("card_kept".into(), Some(PART))]);
    }
    settle(&k, &by_hand).await;
    give_back(&k, &left).await;
    assert_eq!(
        (returns(&k, &left).await, returns(&k, &by_hand).await),
        (returned(PART), vec![])
    );
    assert_eq!(reasons(&k.order(&left).await), []);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_release_of_a_card_that_is_spent_is_shown_and_not_asked_again() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = k.placed().await;
    put(&k, &p, CARD).await.unwrap();
    let key: String = sqlx::query_scalar("SELECT id FROM store.order_cards WHERE order_id = $1")
        .bind(&p.id)
        .fetch_one(&k.pool)
        .await
        .unwrap();
    assert_eq!(cards.spend(key).await.unwrap(), SpendAnswer::Spent { amount: PART });
    take_off(&k, &p).await.unwrap();
    assert_eq!(reasons(&k.order(&p).await), [AttentionReason::RefundFailed]);
    assert_eq!(problems(&k, &p).await, [("card_not_released".into(), Some(PART))]);
    cards.asked();
    pass_when_due(&k, &p).await;
    assert_eq!(cards.asked(), [""; 0]);
    settle(&k, &p).await;
    k.press(&p, None).await.unwrap();
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_payment_beside_an_order_paid_by_card_goes_back_by_itself() {
    let Some((k, _)) = with_card(PART).await else { return };
    let p = k.placed().await;
    let session = k.press(&p, None).await.unwrap();
    let hook = k.pay(&session).await;
    // The session was lost: the store does not know that it can be paid.
    run(&k, "DELETE FROM store.payment_sessions WHERE order_id = $1", &p).await;
    put(&k, &p, OTHER).await.unwrap();
    pay(&k, &p).await.unwrap();
    k.deliver(&hook).await;
    assert_eq!(reasons(&k.order(&p).await), [AttentionReason::PaymentMismatch]);
    k.svc().drain_payment_jobs(10).await.unwrap();
    let shown = k.order(&p).await;
    assert_eq!((shown.state, reasons(&shown)), (OrderState::Paid, vec![]));
    assert_eq!(shown.mismatched_payments[0].state, MismatchState::Returned);
    assert_eq!(jobs(&k, &p).await, [("fake".into(), "done".into(), TOTAL)]);

    // Beside an order paid outside it still waits for a word.
    let p = k.placed().await;
    let first = at_provider(&k, &p, TOTAL).await;
    let second = VerifiedPayment {
        payment_ref: unique("pay-"),
        ..first.clone()
    };
    k.svc().mark_paid(first).await.unwrap();
    assert_eq!(k.svc().mark_paid(second).await.unwrap(), PaidOutcome::Mismatch);
    assert_eq!(jobs(&k, &p).await, []);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_short_of_stock_is_refunded_with_its_card() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let (chosen, left_alone) = (mixed(&k).await, wholly(&k).await);
    for p in [&chosen, &left_alone] {
        short(&k, p).await;
    }
    let shipping = PartialRefundRequest {
        order_id: chosen.id.clone(),
        key: unique("return-"),
        lines: vec![RefundLine { idx: 0, quantity: 1 }],
        lines_amount: TOTAL,
        delivery_amount: 0,
        extras_amount: None,
    };
    let user_id = chosen.who.user_id().unwrap();
    let answer = k
        .svc()
        .choose_on_problem(user_id, &chosen.id, ProblemChoice::Refund)
        .await
        .unwrap();
    assert!(matches!(answer, ProblemAnswer::Accepted(_)), "{answer:?}");
    let after = Some(Duration::ZERO);
    assert_eq!(k.svc().request_auto_refunds_after(after).await.unwrap(), 1, "the other");
    k.svc().drain_payment_jobs(10).await.unwrap();
    k.svc().card_returns_pass(10).await.unwrap();
    for p in [&chosen, &left_alone] {
        let back = k.order(p).await;
        assert_eq!((back.state, reasons(&back)), (OrderState::Refunded, vec![]));
    }
    assert_eq!((cards.left(CARD), cards.left(OTHER)), (PART, 100_000));
    let ends = k.svc().request_partial_refund(&shipping).await;
    let whole = matches!(
        ends,
        Err(NotAsked::Refused {
            reason: RefundRefusal::WholeRefund,
            ..
        })
    );
    assert!(whole, "{ends:?}");
    k.close().await;
}
