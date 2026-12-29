use std::sync::Arc;

use controlplane::form_spec_errors;
use serde_json::json;
use storeevents::RefundReason;

use super::*;
use crate::admin::refunds::FIELD_SUM;
use crate::admin::tests::{admin, call, prepare_call, query, table};
use crate::card_on_order::tests::{pass_when_due, with_card, CARD};
use crate::card_returns::tests::{give_back, mixed, mixed_of, problems, reversed, wholly, PART};
use crate::payment_methods::tests::{Kit, Placed};
use crate::webhooks::InProcessSink;
use crate::RefundAnswers;

/// The row of the order, and the words of its payment.
async fn listed(a: &StoreAdmin, p: &Placed) -> (QueueItem, Vec<String>) {
    let body = a.panel(query(ORDERS, Some(&p.id), None)).await.unwrap();
    let Primitive::WorkQueue(queue) = body.primitive else {
        panic!("a work queue");
    };
    let item = queue.items.into_iter().find(|i| i.id == p.id).expect("listed");
    let payment = &item.cells[6];
    let words = std::iter::once(payment).chain(&payment.more);
    let words = words.map(|c| c.value.clone()).collect();
    (item, words)
}

async fn parts(a: &StoreAdmin, p: &Placed) -> Vec<Row> {
    table(a.panel(query(PARTIALS, Some(&p.id), None)).await.unwrap()).rows
}

/// Refunds an amount through the form on the newest partial refund of the order.
async fn refund_amount(a: &StoreAdmin, p: &Placed, amount: &str) {
    let newest = parts(a, p).await[0].item.clone();
    let sum = json!({ "amount": amount, "currency": "PLN" }).to_string();
    let asked = InvokeCall {
        request_id: Some(format!("form-{amount}")),
        ..call(REFUND_AMOUNT, newest.as_deref(), &[(FIELD_SUM, &sum)])
    };
    let outcome = a.invoke(asked).await.unwrap();
    assert!(matches!(outcome, InvokeOutcome::Ok { .. }), "{outcome:?}");
}

async fn amount_help(a: &StoreAdmin, p: &Placed) -> String {
    let newest = parts(a, p).await[0].item.clone().unwrap();
    let Then::Form(form) = a.prepare(prepare_call(REFUND_AMOUNT, &newest)).await.unwrap() else {
        panic!("a form");
    };
    form.fields[0].help.clone().unwrap()
}

async fn back_to_card(a: &StoreAdmin, p: &Placed) -> Option<String> {
    let Then::Confirm(ask) = a.prepare(prepare_call(REFUND, &p.id)).await.unwrap() else {
        panic!("a question");
    };
    let mut impact = ask.impact.into_iter();
    impact
        .find(|(label, _)| label == "Back to the gift card")
        .map(|(_, cell)| cell.value)
}

async fn providers(k: &Kit) {
    k.svc().drain_partial_refunds(10).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_card_s_part_is_shown_with_the_order_and_in_the_refund_dialogs() {
    let Some((k, _)) = with_card(PART).await else { return };
    let a = admin(k.svc(), &k.pool, None);
    let p = mixed(&k).await;
    k.fake.set_sink(Arc::new(InProcessSink(Arc::downgrade(k.svc()))));
    let (item, words) = listed(&a, &p).await;
    assert!(words.contains(&"18.00 PLN from a gift card".to_owned()), "{words:?}");
    let to_card = Link::Entity(EntityRef {
        kind: "gift_card".into(),
        id: CARD.into(),
    });
    assert!(item.cells[6].more.iter().any(|c| c.link.as_ref() == Some(&to_card)));
    assert_eq!(back_to_card(&a, &p).await.as_deref(), Some("18.00 PLN"));

    let first = crate::partial_refunds::PartialRefundRequest {
        order_id: p.id.clone(),
        key: "a return".into(),
        lines: Vec::new(),
        lines_amount: 2_000,
        delivery_amount: 0,
        extras_amount: None,
    };
    k.svc().request_partial_refund(&first).await.unwrap();
    providers(&k).await;
    let help = amount_help(&a, &p).await;
    assert!(
        help.contains("the first 12.00 PLN") && help.contains("up to 18.00 PLN"),
        "{help}"
    );
    refund_amount(&a, &p, "20").await;
    let share = async || parts(&a, &p).await[0].cells[1].more[0].value.clone();
    let waits = "8.00 PLN of it is the gift card's and goes back to it once the payment provider returned its part";
    assert_eq!(share().await, waits);
    providers(&k).await;
    give_back(&k, &p).await;
    assert_eq!(share().await, "8.00 PLN of it is the gift card's and is back on it");
    assert!(listed(&a, &p).await.1.contains(&"8.00 PLN is back on it".to_owned()));
    assert_eq!(back_to_card(&a, &p).await.as_deref(), Some("10.00 PLN"));
    let help = amount_help(&a, &p).await;
    assert!(help.ends_with("It goes to the gift card, up to 10.00 PLN."), "{help}");
    k.close().await;

    let Some((k, _)) = with_card(PART).await else { return };
    let a = admin(k.svc(), &k.pool, None);
    let p = wholly(&k).await;
    let words = listed(&a, &p).await.1;
    assert_eq!(words[..2], ["paid wholly by gift card", "50.00 PLN from a gift card"]);
    assert_eq!(back_to_card(&a, &p).await, None, "the card is the payment itself");
    k.close().await;
}

/// The provider did not make its part, so nothing of the refund reached the card.
#[tokio::test(flavor = "multi_thread")]
async fn the_share_of_a_refund_that_failed_is_not_shown_as_on_its_way() {
    let Some((k, _)) = with_card(PART).await else { return };
    let a = admin(k.svc(), &k.pool, None);
    let p = mixed(&k).await;
    k.fake.set_sink(Arc::new(InProcessSink(Arc::downgrade(k.svc()))));
    k.fake.answer_refunds(RefundAnswers::Slow);
    let whole = crate::partial_refunds::PartialRefundRequest {
        order_id: p.id.clone(),
        key: "a return".into(),
        lines: Vec::new(),
        lines_amount: 4_000,
        delivery_amount: 0,
        extras_amount: None,
    };
    let refund = k.svc().request_partial_refund(&whole).await.unwrap();
    providers(&k).await;
    let waits = "8.00 PLN goes back to it once the payment provider returned its part".to_owned();
    assert!(listed(&a, &p).await.1.contains(&waits));
    k.fake.fail_refund(&refund.id, "no such account").await.unwrap();
    assert!(!listed(&a, &p).await.1.contains(&waits));
    let share = &parts(&a, &p).await[0].cells[1].more[0].value;
    assert_eq!(share, "8.00 PLN of it was for the gift card and did not go back");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_button_beside_a_dispute_returns_the_card_s_part_once() {
    let Some((k, cards)) = with_card(PART).await else {
        return;
    };
    let a = admin(k.svc(), &k.pool, None);
    let p = mixed(&k).await;
    let press = |why: Option<&str>| InvokeCall {
        reason: why.map(Into::into),
        ..call(RETURN_CARD, Some(&p.id), &[])
    };
    let early = a.invoke(press(Some("early"))).await.unwrap();
    assert!(matches!(early, InvokeOutcome::NoOp { .. }), "{early:?}");
    assert!(!listed(&a, &p).await.0.actions.contains(&RETURN_CARD.to_owned()));

    reversed(&k, &p, RefundReason::Chargeback).await;
    let (item, words) = listed(&a, &p).await;
    assert!(item.actions.contains(&RETURN_CARD.to_owned()), "{:?}", item.actions);
    assert_eq!(item.entity.unwrap().id, p.id, "the audit names the order");
    assert_eq!(
        words.last().unwrap(),
        "18.00 PLN of it was not given back after the dispute"
    );
    let Then::Form(form) = a.prepare(prepare_call(RETURN_CARD, &p.id)).await.unwrap() else {
        panic!("a form");
    };
    assert_eq!(form_spec_errors(&form), [""; 0]);
    assert!(form.note.unwrap().starts_with("18.00 PLN"));
    assert_eq!(a.invoke(press(None)).await.unwrap_err().status, Status::Invalid);

    let why = press(Some("the bank kept its part"));
    let (one, other) = tokio::join!(a.invoke(why.clone()), a.invoke(why));
    let ok = |o: &InvokeOutcome| matches!(o, InvokeOutcome::Ok { .. });
    let (one, other) = (one.unwrap(), other.unwrap());
    assert!(ok(&one) != ok(&other), "{one:?} {other:?}");
    let (item, words) = listed(&a, &p).await;
    assert!(!item.actions.contains(&RETURN_CARD.to_owned()));
    assert_eq!(words.last().unwrap(), "18.00 PLN is on its way back to it");
    assert_eq!(
        a.prepare(prepare_call(RETURN_CARD, &p.id)).await.unwrap_err().status,
        Status::Conflict
    );
    give_back(&k, &p).await;
    assert_eq!(cards.left(CARD), PART);
    assert_eq!(listed(&a, &p).await.1.last().unwrap(), "18.00 PLN is back on it");
    k.close().await;
}

/// The payment was never confirmed, so the return ends refused in the moment it is asked for.
#[tokio::test(flavor = "multi_thread")]
async fn the_button_says_when_the_card_s_part_is_refused_at_once() {
    let Some((k, cards)) = with_card(3 * PART).await else {
        return;
    };
    let a = admin(k.svc(), &k.pool, None);
    let p = mixed_of(&k, &cards).await;
    cards.forget();
    pass_when_due(&k, &p).await;
    reversed(&k, &p, RefundReason::Chargeback).await;
    let press = InvokeCall {
        reason: Some("the bank kept its part".into()),
        ..call(RETURN_CARD, Some(&p.id), &[])
    };
    let told = a.invoke(press).await.unwrap();
    assert!(
        matches!(&told, InvokeOutcome::NoOp { message } if message.starts_with("Refused")),
        "{told:?}"
    );
    let open = problems(&k, &p).await;
    assert!(open.contains(&("card_return_refused".into(), Some(PART))), "{open:?}");
    k.close().await;
}
