use std::sync::Arc;

use giftcardsapi::GiveBackAnswer;
use serde_json::{json, Value};
use storeapi::{AttentionReason, OrderState, RefundRefusal};
use storeevents::RefundReason;

use crate::card_on_order::tests::{run, with_card, Goes, CARD, OTHER, TOTAL};
use crate::card_returns::tests::{
    give_back, jobs, mixed, problems, refunds_told, returns, reversed, wholly, DUE, PART,
};
use crate::order_tests::reasons;
use crate::partial_refund_call_tests::events;
use crate::partial_refunds::{NotAsked, PartialRefund, PartialRefundRequest, PARTIAL_REFUND_FUNCTIONS_DDL};
use crate::payment_methods::tests::{Kit, Placed};
use crate::payments::RefundRequest;
use crate::refunds::MAX_JOB_ATTEMPTS;
use crate::tests::unique;
use crate::webhooks::InProcessSink;
use crate::RefundAnswers;

/// A mixed order beside a provider whose events arrive.
async fn mixed_heard(k: &Kit) -> Placed {
    let p = mixed(k).await;
    k.fake.set_sink(Arc::new(InProcessSink(Arc::downgrade(k.svc()))));
    p
}

fn part(p: &Placed, lines_amount: i64, delivery_amount: i64) -> PartialRefundRequest {
    PartialRefundRequest {
        order_id: p.id.clone(),
        key: unique("rk-"),
        lines: Vec::new(),
        lines_amount,
        delivery_amount,
        extras_amount: None,
    }
}

async fn ask(k: &Kit, p: &Placed, amount: i64) -> PartialRefund {
    k.svc().request_partial_refund(&part(p, amount, 0)).await.unwrap()
}

async fn above_the_rest(k: &Kit, p: &Placed, amount: i64) {
    let answer = k.svc().request_partial_refund(&part(p, amount, 0)).await;
    let refused = matches!(
        answer,
        Err(NotAsked::Refused {
            reason: RefundRefusal::Amount,
            ..
        })
    );
    assert!(refused, "{amount}: {answer:?}");
}

/// A pass of the lane of the providers once everything of the order is due.
async fn providers(k: &Kit, p: &Placed) {
    for due in [
        "UPDATE store.partial_refunds SET next_attempt_at = now() WHERE order_id = $1",
        "UPDATE store.returned_payments SET next_attempt_at = now() WHERE order_id = $1",
        "UPDATE store.payment_jobs SET next_attempt_at = now() WHERE order_id = $1",
    ] {
        run(k, due, p).await;
    }
    k.svc().drain_partial_refunds(10).await.unwrap();
    k.svc().drain_payment_jobs(10).await.unwrap();
    k.svc().drain_returned_payments(10).await.unwrap();
}

/// What the provider was asked to give back, by amount and state.
async fn at_provider(k: &Kit) -> Vec<(i64, String)> {
    sqlx::query_as("SELECT amount, state FROM store.fake_partial_refunds ORDER BY created_at")
        .fetch_all(&k.pool)
        .await
        .unwrap()
}

/// The outcomes told of the order's refunds with the share on the card, in the order they were told.
async fn told(k: &Kit, p: &Placed) -> Vec<(String, Value)> {
    let log = events(&k.pool, "store.partial_refund_settled", &p.id).await;
    log.iter()
        .map(|e| (e["outcome"].as_str().unwrap().to_owned(), e["card_share"].clone()))
        .collect()
}

fn share(lines_amount: i64) -> Value {
    json!({"lines_amount": lines_amount, "delivery_amount": 0})
}

fn row(state: &str, amount: i64) -> (String, i64) {
    (state.into(), amount)
}

#[tokio::test(flavor = "multi_thread")]
async fn parts_take_the_provider_s_payment_first_and_then_the_card() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed_heard(&k).await;
    // Before, across and beyond what the provider was paid, asked at once: whichever comes first, the card gives the last.
    let asks = [1_000, 3_000, 900].map(|amount| part(&p, amount, 0));
    let (a, b, c) = tokio::join!(
        k.svc().request_partial_refund(&asks[0]),
        k.svc().request_partial_refund(&asks[1]),
        k.svc().request_partial_refund(&asks[2]),
    );
    for asked in [a, b, c] {
        asked.unwrap();
    }
    above_the_rest(&k, &p, 101).await;
    ask(&k, &p, 100).await;
    let shares = returns(&k, &p).await;
    assert!(shares.iter().all(|(state, _)| state == "waiting"), "{shares:?}");
    assert_eq!(shares.iter().map(|(_, amount)| amount).sum::<i64>(), PART);
    give_back(&k, &p).await;
    assert_eq!(cards.left(CARD), 0, "the provider's part comes first");

    providers(&k, &p).await;
    let asked = at_provider(&k).await;
    assert_eq!(asked.iter().map(|(amount, _)| amount).sum::<i64>(), DUE, "{asked:?}");
    for _ in 0..2 {
        give_back(&k, &p).await;
        providers(&k, &p).await;
    }
    assert_eq!(cards.left(CARD), PART);
    let shown = k.order(&p).await;
    assert_eq!(
        (shown.state, shown.refunded_in_parts, reasons(&shown)),
        (OrderState::Paid, Some(TOTAL), vec![])
    );
    assert_eq!(shown.card.unwrap().refunded_in_parts, Some(PART));
    let told = told(&k, &p).await;
    assert_eq!(told.len(), 4, "{told:?}");
    let on_card = told.iter().filter_map(|(_, share)| share["lines_amount"].as_i64());
    assert_eq!(on_card.sum::<i64>(), PART);
    above_the_rest(&k, &p, 1).await;
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_that_fails_after_it_was_made_leaves_its_share_on_the_card() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed_heard(&k).await;
    let first = ask(&k, &p, DUE + 800).await;
    providers(&k, &p).await;
    give_back(&k, &p).await;
    assert_eq!(
        (returns(&k, &p).await, cards.left(CARD)),
        (vec![row("returned", 800)], 800)
    );
    k.fake.fail_refund(&first.id, "the account is closed").await.unwrap();
    assert_eq!(
        told(&k, &p).await,
        [("made".into(), share(800)), ("failed".into(), share(800))]
    );
    assert_eq!(problems(&k, &p).await, [("part_failed".into(), Some(DUE))]);
    let shown = k.order(&p).await;
    assert_eq!(
        (shown.refunded_in_parts, shown.card.unwrap().refunded_in_parts),
        (Some(800), Some(800))
    );

    above_the_rest(&k, &p, TOTAL - 800 + 1).await;
    ask(&k, &p, TOTAL - 800).await;
    providers(&k, &p).await;
    give_back(&k, &p).await;
    assert_eq!(cards.left(CARD), PART);
    assert_eq!(at_provider(&k).await, [(DUE, "failed".into()), (DUE, "made".into())]);
    assert_eq!(told(&k, &p).await[2], ("made".into(), share(1_000)));
    let shown = k.order(&p).await;
    assert_eq!((shown.refunded_in_parts, reasons(&shown)), (Some(TOTAL), vec![]));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_the_provider_never_made_gives_the_card_nothing_and_frees_its_share() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed_heard(&k).await;
    k.fake.answer_refunds(RefundAnswers::Slow);
    let first = ask(&k, &p, TOTAL).await;
    providers(&k, &p).await;
    give_back(&k, &p).await;
    assert_eq!(
        (returns(&k, &p).await, cards.left(CARD)),
        (vec![row("waiting", PART)], 0)
    );
    above_the_rest(&k, &p, 1).await;
    k.fake.fail_refund(&first.id, "no such account").await.unwrap();
    give_back(&k, &p).await;
    assert_eq!(told(&k, &p).await, [("failed".into(), Value::Null)]);
    assert_eq!(
        (problems(&k, &p).await, cards.left(CARD)),
        (vec![("part_failed".into(), Some(TOTAL))], 0)
    );
    let shown = k.order(&p).await;
    assert_eq!(
        (shown.refunded_in_parts, shown.card.unwrap().refunded_in_parts),
        (None, None)
    );

    k.fake.answer_refunds(RefundAnswers::Prompt);
    ask(&k, &p, TOTAL).await;
    providers(&k, &p).await;
    give_back(&k, &p).await;
    assert_eq!(returns(&k, &p).await, [row("waiting", PART), row("returned", PART)]);
    assert_eq!((cards.left(CARD), problems(&k, &p).await), (PART, vec![]));
    k.close().await;
}

async fn never_made(k: &Kit, refund: &PartialRefund) {
    let failed = "UPDATE store.partial_refunds SET state = 'failed' WHERE id = $1";
    sqlx::query(failed).bind(&refund.id).execute(&k.pool).await.unwrap();
}

/// The provider made its part of a refund that was taken as failed.
async fn found_made(k: &Kit, p: &Placed, refund: &PartialRefund, amount: i64) {
    let made = RefundRequest {
        order_id: p.id.clone(),
        payment_ref: sqlx::query_scalar("SELECT payment_ref FROM store.orders WHERE id = $1")
            .bind(&p.id)
            .fetch_one(&k.pool)
            .await
            .unwrap(),
        amount,
        currency: "PLN".into(),
        idempotency_key: refund.id.clone(),
    };
    k.fake.make_part(&made).await.unwrap();
    k.svc().look_up_parked_refund(&refund.id).await.unwrap();
}

/// The newer refund gave the card all of it, so giftcards refuses the share of the older one.
#[tokio::test(flavor = "multi_thread")]
async fn a_share_a_newer_refund_took_does_not_count_twice() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed_heard(&k).await;
    ask(&k, &p, DUE - 1_000).await;
    providers(&k, &p).await;
    let older = ask(&k, &p, 1_800).await;
    never_made(&k, &older).await;
    let newer = ask(&k, &p, 1_000 + PART).await;
    providers(&k, &p).await;
    give_back(&k, &p).await;
    assert_eq!(cards.left(CARD), PART);
    k.fake.fail_refund(&newer.id, "the account is closed").await.unwrap();
    assert_eq!(k.order(&p).await.refunded_in_parts, Some(DUE - 1_000 + PART));

    found_made(&k, &p, &older, 1_000).await;
    cards.go(Goes::GivesBack(GiveBackAnswer::TooMuch { left: 0 }));
    give_back(&k, &p).await;
    assert_eq!(returns(&k, &p).await, [row("refused", 800), row("returned", PART)]);
    assert_eq!(k.order(&p).await.refunded_in_parts, Some(TOTAL));
    above_the_rest(&k, &p, 1).await;
    k.close().await;
}

/// The whole takes what the part left, though the share of the part is still under way.
#[tokio::test(flavor = "multi_thread")]
async fn a_whole_refund_after_a_part_gives_the_card_only_the_rest() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed_heard(&k).await;
    let first = ask(&k, &p, DUE + 800).await;
    providers(&k, &p).await;
    k.fake.fail_refund(&first.id, "the account is closed").await.unwrap();
    assert_eq!(returns(&k, &p).await, [row("pending", 800)], "it is still under way");
    k.svc().request_refund(&p.id).await.unwrap();
    for _ in 0..3 {
        providers(&k, &p).await;
    }
    assert_eq!(jobs(&k, &p).await, [("fake".into(), "done".into(), DUE)]);
    assert_eq!(
        (k.order(&p).await.state, refunds_told(&k, &p).await),
        (OrderState::Refunded, 1)
    );
    assert_eq!(returns(&k, &p).await, [row("pending", 800), row("pending", PART - 800)]);
    give_back(&k, &p).await;
    assert_eq!(
        returns(&k, &p).await,
        [row("returned", 800), row("returned", PART - 800)]
    );
    assert_eq!((cards.left(CARD), problems(&k, &p).await), (PART, vec![]));

    // The card had all of it back before: nothing is left for the whole.
    let Some((k2, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed_heard(&k2).await;
    let first = ask(&k2, &p, TOTAL).await;
    providers(&k2, &p).await;
    give_back(&k2, &p).await;
    k2.fake.fail_refund(&first.id, "the account is closed").await.unwrap();
    k2.svc().request_refund(&p.id).await.unwrap();
    for _ in 0..3 {
        providers(&k2, &p).await;
    }
    give_back(&k2, &p).await;
    assert_eq!(
        (returns(&k2, &p).await, cards.left(CARD)),
        (vec![row("returned", PART)], PART)
    );
    let shown = k2.order(&p).await;
    assert_eq!((shown.state, reasons(&shown)), (OrderState::Refunded, vec![]));
    k2.close().await;
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_under_way_beside_a_dispute_returns_the_card_once() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed_heard(&k).await;
    k.fake.answer_refunds(RefundAnswers::Slow);
    let sent = ask(&k, &p, DUE + 500).await;
    providers(&k, &p).await;
    let by_card = ask(&k, &p, 300).await;
    reversed(&k, &p, RefundReason::Chargeback).await;
    let given = k
        .svc()
        .return_card_of_dispute(&p.id, "op", "the bank kept its part")
        .await;
    given.unwrap();
    k.fake.confirm_refund(&sent.id).await.unwrap();
    providers(&k, &p).await;
    give_back(&k, &p).await;
    assert_eq!(cards.left(CARD), PART);
    let mut shares = returns(&k, &p).await;
    shares.sort();
    assert_eq!(
        shares,
        [row("returned", PART), row("waiting", 300), row("waiting", 500)]
    );
    let state: String = sqlx::query_scalar("SELECT state FROM store.partial_refunds WHERE id = $1")
        .bind(&by_card.id)
        .fetch_one(&k.pool)
        .await
        .unwrap();
    assert_eq!(
        state, "failed",
        "after a dispute only the operator gives the card's part back"
    );
    assert_eq!(
        told(&k, &p).await,
        [("failed".into(), Value::Null), ("made".into(), Value::Null)]
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_provider_returned_on_its_page_is_not_asked_of_it_again() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed_heard(&k).await;
    ask(&k, &p, 200).await;
    providers(&k, &p).await;
    let payment_ref: String = sqlx::query_scalar("SELECT payment_ref FROM store.orders WHERE id = $1")
        .bind(&p.id)
        .fetch_one(&k.pool)
        .await
        .unwrap();
    k.fake.refund_outside(&payment_ref, DUE - 200, "PLN").await.unwrap();
    providers(&k, &p).await;
    assert_eq!(problems(&k, &p).await, [("outside".into(), Some(DUE - 200))]);
    ask(&k, &p, PART).await;
    providers(&k, &p).await;
    give_back(&k, &p).await;
    assert_eq!(
        (returns(&k, &p).await, cards.left(CARD)),
        (vec![row("returned", PART)], PART)
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_of_an_order_wholly_by_card_goes_back_once_whatever_answer_is_lost() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = wholly(&k).await;
    let before = cards.left(OTHER);
    ask(&k, &p, 1_200).await;
    providers(&k, &p).await;
    assert_eq!(cards.left(OTHER), before, "it has a lane of its own");
    cards.go(Goes::AnswerLost);
    for _ in 0..MAX_JOB_ATTEMPTS {
        give_back(&k, &p).await;
    }
    assert_eq!(problems(&k, &p).await, [("part_unclear".into(), Some(1_200))]);
    cards.go(Goes::Well);
    let parked: String = sqlx::query_scalar("SELECT id FROM store.partial_refunds WHERE order_id = $1")
        .bind(&p.id)
        .fetch_one(&k.pool)
        .await
        .unwrap();
    k.svc().look_up_parked_refund(&parked).await.unwrap();
    assert_eq!((cards.left(OTHER), problems(&k, &p).await), (before + 1_200, vec![]));
    assert_eq!(told(&k, &p).await, [("made".into(), share(1_200))]);

    // Lost once, and then refused: what was not made is failed and stays the customer's.
    cards.go(Goes::Away);
    ask(&k, &p, 1_000).await;
    give_back(&k, &p).await;
    cards.go(Goes::GivesBack(GiveBackAnswer::CardClosed));
    give_back(&k, &p).await;
    assert_eq!(problems(&k, &p).await, [("part_failed".into(), Some(1_000))]);
    assert_eq!(told(&k, &p).await[1], ("failed".into(), Value::Null));
    let shown = k.order(&p).await;
    assert_eq!(
        (shown.refunded_in_parts, reasons(&shown)),
        (Some(1_200), vec![AttentionReason::RefundFailed])
    );
    assert_eq!(shown.card.unwrap().refunded_in_parts, Some(1_200));
    cards.go(Goes::Well);
    ask(&k, &p, TOTAL - 1_200).await;
    give_back(&k, &p).await;
    assert_eq!((cards.left(OTHER), problems(&k, &p).await), (before + TOTAL, vec![]));
    k.close().await;
}

/// A return of `shipping` asks under one key until it has an answer. An older store had none for an order with a card.
#[tokio::test(flavor = "multi_thread")]
async fn a_refund_an_older_store_put_off_is_taken_under_the_same_key() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed_heard(&k).await;
    run(&k, "INSERT INTO store.order_deliveries (order_id, method_key, name_pl, name_en, price) VALUES ($1, 'c', 'K', 'C', 1500)", &p).await;
    let older = "CREATE OR REPLACE FUNCTION store.request_partial_refund_with_extras(p_order text, p_key text, p_idx integer[], \
                 p_quantity bigint[], p_lines_amount bigint, p_delivery_amount bigint, p_extras_amount bigint, OUT outcome text, OUT refund_id text, \
                 OUT refund_state text) LANGUAGE sql AS $fn$ SELECT 'gift_card', NULL::text, NULL::text $fn$";
    sqlx::query(older).execute(&k.pool).await.unwrap();
    let returned = part(&p, TOTAL - 1_500, 1_500);
    let put_off = k.svc().request_partial_refund(&returned).await;
    assert!(matches!(put_off, Err(NotAsked::Unclear(_))), "no refusal: {put_off:?}");
    let newer = lifecycle::Ddl::new(&k.pool).sql(PARTIAL_REFUND_FUNCTIONS_DDL);
    newer.run().await.unwrap();
    for _ in 0..2 {
        k.svc().request_partial_refund(&returned).await.unwrap();
        providers(&k, &p).await;
        give_back(&k, &p).await;
    }
    assert_eq!(
        (at_provider(&k).await, cards.left(CARD)),
        (vec![(DUE, "made".into())], PART)
    );
    assert_eq!(
        told(&k, &p).await,
        [("made".into(), share(PART))],
        "the lines before the delivery"
    );
    k.close().await;

    // More on the card than the lines: the rest of the share is of the delivery.
    let Some((k, _)) = with_card(PART).await else { return };
    let p = mixed_heard(&k).await;
    run(&k, "INSERT INTO store.order_deliveries (order_id, method_key, name_pl, name_en, price) VALUES ($1, 'c', 'K', 'C', 1500)", &p).await;
    ask(&k, &p, DUE).await;
    k.svc().request_partial_refund(&part(&p, 300, 1_500)).await.unwrap();
    providers(&k, &p).await;
    let split = json!({"lines_amount": 300, "delivery_amount": 1_500});
    assert_eq!(
        told(&k, &p).await,
        [("made".into(), Value::Null), ("made".into(), split)]
    );
    k.close().await;
}

/// Makes the order one of a piece for 500 with a wrap for 4 500.
async fn dressed(k: &Kit, p: &Placed) {
    let piece = "UPDATE store.order_lines SET unit_price = 500 WHERE order_id = $1";
    let wrap = "INSERT INTO store.order_line_extras (order_id, idx, extra_key, name_pl, name_en, price, vat_rate_bp, no_return) \
                SELECT order_id, idx, 'wrap', 'P', 'W', 4500, 2300, false FROM store.order_lines WHERE order_id = $1";
    run(k, piece, p).await;
    run(k, wrap, p).await;
}

fn for_extras(p: &Placed, amount: i64) -> PartialRefundRequest {
    PartialRefundRequest {
        extras_amount: Some(amount),
        ..part(p, amount, 0)
    }
}

async fn above_the_extras(k: &Kit, p: &Placed, amount: i64) {
    let answer = k.svc().request_partial_refund(&for_extras(p, amount)).await;
    let reason = RefundRefusal::LinesAmount;
    assert!(
        matches!(answer, Err(NotAsked::Refused { reason: r, .. }) if r == reason),
        "{amount}: {answer:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_share_on_the_card_is_goods_first_and_then_extras_whatever_becomes_of_the_rest() {
    let Some((k, _)) = with_card(PART).await else { return };
    let p = mixed_heard(&k).await;
    dressed(&k, &p).await;

    let first = ask(&k, &p, DUE + 800).await;
    above_the_extras(&k, &p, 1_001).await;
    providers(&k, &p).await;
    give_back(&k, &p).await;
    k.fake.fail_refund(&first.id, "the account is closed").await.unwrap();
    // 300 of the extras stay on the card.
    above_the_extras(&k, &p, 4_201).await;
    // The provider holds it after all.
    for sql in [
        "UPDATE store.fake_partial_refunds SET state = 'made' WHERE refund_id IN (SELECT id FROM store.partial_refunds WHERE order_id = $1)",
        "UPDATE store.partial_refunds SET state = 'parked' WHERE order_id = $1",
    ] {
        run(&k, sql, &p).await;
    }
    k.svc().look_up_parked_refund(&first.id).await.unwrap();
    above_the_extras(&k, &p, 1_001).await;
    k.svc().request_partial_refund(&for_extras(&p, 1_000)).await.unwrap();

    let log = events(&k.pool, "store.partial_refund_settled", &p.id).await;
    let said: Vec<_> = log
        .iter()
        .map(|e| (&e["outcome"], &e["extras_amount"], &e["card_share"]))
        .collect();
    let share = json!({"lines_amount": 800, "delivery_amount": 0, "extras_amount": 300});
    let extras = json!(3_500);
    let [made, failed] = [json!("made"), json!("failed")];
    assert_eq!(
        said,
        [
            (&made, &extras, &share),
            (&failed, &extras, &share),
            (&made, &extras, &share)
        ]
    );
    k.close().await;
}

/// Two failed, one of them with all of the card, and an older one is found made: giftcards refuses its share.
#[tokio::test(flavor = "multi_thread")]
async fn the_extras_of_a_share_a_newer_refund_took_do_not_count_twice() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let p = mixed_heard(&k).await;
    dressed(&k, &p).await;
    let ask_extras = async |amount| k.svc().request_partial_refund(&for_extras(&p, amount)).await.unwrap();
    let first = ask_extras(1_200).await;
    providers(&k, &p).await;
    let older = ask_extras(DUE - 1_200 + 800).await;
    never_made(&k, &older).await;
    k.fake.fail_refund(&first.id, "the account is closed").await.unwrap();
    // 500 for the goods and 1 300 for extras go to the card.
    let newer = ask(&k, &p, TOTAL).await;
    providers(&k, &p).await;
    give_back(&k, &p).await;
    assert_eq!(cards.left(CARD), PART);
    k.fake.fail_refund(&newer.id, "the account is closed").await.unwrap();
    found_made(&k, &p, &older, DUE - 1_200).await;
    assert_eq!(k.order(&p).await.refunded_in_parts, Some(TOTAL - 1_200));
    above_the_extras(&k, &p, 1_201).await;
    ask_extras(1_200).await;
    above_the_rest(&k, &p, 1).await;
    k.close().await;
}
