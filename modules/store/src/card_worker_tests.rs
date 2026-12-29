use std::sync::atomic::Ordering;

use storeapi::{OrderCardState, OrderState};

use crate::card_on_order::tests::{
    assert_refused, attempts, card_of, pass_when_due, put, run, take_off, with_card, Goes, CARD, OTHER,
};
use crate::order_tests::payment;
use crate::payment_methods::tests::{Kit, Placed};
use crate::{PaidOutcome, VerifiedPayment};

async fn cancel(k: &Kit, p: &Placed) {
    k.svc().cancel_order(p.who.clone(), p.id.clone()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_attempt_nobody_goes_on_with_is_given_up_after_some_minutes() {
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    let p = k.placed().await;
    cards.go(Goes::AnswerLost);
    assert_refused(put(&k, &p, CARD).await, storeapi::GIFT_CARD_NO_ANSWER);
    cards.go(Goes::Well);
    k.svc().cards_pass(10).await.unwrap();
    assert_eq!(attempts(&k, &p).await, ["asking"], "not yet");
    pass_when_due(&k, &p).await;
    assert_eq!(
        (attempts(&k, &p).await, cards.left(CARD)),
        (vec!["released".into()], 1_800)
    );
    k.press(&p, None).await.unwrap();
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hold_stands_until_no_session_of_the_cancelled_order_can_be_paid() {
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    let p = k.placed().await;
    put(&k, &p, CARD).await.unwrap();
    k.press(&p, None).await.unwrap();
    pass_when_due(&k, &p).await;
    assert_eq!(attempts(&k, &p).await, ["held"], "the order can be paid");

    cancel(&k, &p).await;
    // As when the cancel did not see the session, which was recorded at the same moment.
    run(&k, "DELETE FROM store.payment_jobs WHERE order_id = $1", &p).await;
    k.watched.refuses_expiry.store(true, Ordering::SeqCst);
    for _ in 0..2 {
        pass_when_due(&k, &p).await;
        k.svc().drain_payment_jobs(10).await.unwrap();
        assert_eq!((attempts(&k, &p).await, cards.left(CARD)), (vec!["held".into()], 0));
    }
    let shown = k.order(&p).await;
    assert_eq!(
        (shown.state, card_of(&shown).unwrap().0),
        (OrderState::Cancelled, OrderCardState::On)
    );
    assert_refused(take_off(&k, &p).await, storeapi::GIFT_CARD_ORDER_NOT_OPEN);
    k.watched.refuses_expiry.store(false, Ordering::SeqCst);
    run(
        &k,
        "UPDATE store.payment_jobs SET next_attempt_at = now() WHERE order_id = $1",
        &p,
    )
    .await;
    k.svc().drain_payment_jobs(10).await.unwrap();
    pass_when_due(&k, &p).await;
    assert_eq!(
        (attempts(&k, &p).await, cards.left(CARD)),
        (vec!["released".into()], 1_800)
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_being_opened_or_looked_for_keeps_the_hold_too() {
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    let p = k.placed().await;
    put(&k, &p, CARD).await.unwrap();
    run(
        &k,
        "INSERT INTO store.payment_sessions (order_id, provider) VALUES ($1, 'fake')",
        &p,
    )
    .await;
    run(
        &k,
        "INSERT INTO store.session_takeovers (order_id, provider, next_attempt_at) VALUES ($1, 'plain', now())",
        &p,
    )
    .await;
    cancel(&k, &p).await;
    pass_when_due(&k, &p).await;
    assert_eq!(attempts(&k, &p).await, ["held"]);
    run(&k, "DELETE FROM store.session_takeovers WHERE order_id = $1", &p).await;
    for ended in ["1 minute", "3 minutes"] {
        assert_eq!(
            (attempts(&k, &p).await, cards.left(CARD)),
            (vec!["held".into()], 0),
            "{ended}"
        );
        sqlx::query("UPDATE store.orders SET expires_at = now() - $2::text::interval WHERE id = $1")
            .bind(&p.id)
            .bind(ended)
            .execute(&k.pool)
            .await
            .unwrap();
        pass_when_due(&k, &p).await;
    }
    assert_eq!(
        (attempts(&k, &p).await, cards.left(CARD)),
        (vec!["released".into()], 1_800)
    );

    // Without any session nothing is waited for.
    let p = k.placed().await;
    put(&k, &p, CARD).await.unwrap();
    cancel(&k, &p).await;
    pass_when_due(&k, &p).await;
    assert_eq!(attempts(&k, &p).await, ["released"]);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_card_an_older_store_left_on_a_paid_order_is_spent() {
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    let p = k.placed().await;
    put(&k, &p, CARD).await.unwrap();
    let rest = VerifiedPayment {
        amount: 3_200,
        ..payment(&k.order(&p).await)
    };
    assert_eq!(k.svc().mark_paid(rest).await.unwrap(), PaidOutcome::Paid);
    for left_so in [
        "UPDATE store.order_cards SET state = 'held', next_attempt_at = NULL WHERE order_id = $1",
        "UPDATE store.order_cards SET state = 'held', next_attempt_at = now() WHERE order_id = $1",
        "UPDATE store.order_cards SET state = 'removing', next_attempt_at = now() WHERE order_id = $1",
    ] {
        run(&k, left_so, &p).await;
        k.svc().cards_pass(10).await.unwrap();
        assert_eq!(
            (attempts(&k, &p).await, cards.left(CARD)),
            (vec!["spent".into()], 0),
            "{left_so}"
        );
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn while_the_gift_cards_are_away_one_release_a_pass_is_tried() {
    let Some((k, cards)) = with_card(1_800).await else {
        return;
    };
    let (a, b) = (k.placed().await, k.placed().await);
    put(&k, &a, CARD).await.unwrap();
    put(&k, &b, OTHER).await.unwrap();
    cards.go(Goes::Away);
    take_off(&k, &a).await.unwrap();
    take_off(&k, &b).await.unwrap();
    cards.asked();
    for p in [&a, &b] {
        run(
            &k,
            "UPDATE store.order_cards SET next_attempt_at = now() WHERE order_id = $1",
            p,
        )
        .await;
    }
    k.svc().cards_pass(10).await.unwrap();
    assert_eq!(cards.asked(), ["release"]);
    let told: i64 =
        sqlx::query_scalar("SELECT count(*) FROM store.order_cards WHERE last_error = 'away' AND attempts > 0")
            .fetch_one(&k.pool)
            .await
            .unwrap();
    assert_eq!(told, 2, "what stands in the way can be read");
    cards.go(Goes::Well);
    pass_when_due(&k, &a).await;
    pass_when_due(&k, &b).await;
    assert_eq!((cards.left(CARD), cards.left(OTHER)), (1_800, 100_000));
    k.close().await;
}
