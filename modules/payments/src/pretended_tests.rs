use testdb::test_pool;

use super::*;
use crate::test_support::{migrated, unique};

const SECRET: &str = "sixteen-letters!";

async fn provider(pool: &PgPool) -> Pretended {
    migrated(pool).await;
    Pretended::new(pool.clone(), SECRET)
}

async fn saving(p: &Pretended, customer_ref: Option<String>) -> SavingRequest {
    SavingRequest {
        saving_id: unique(&p.pool).await,
        customer_ref,
        email: "ann@example.test".into(),
        return_url: "https://shop.test/account?a=1&b=2".into(),
        language: "pl".into(),
    }
}

async fn finish(p: &Pretended, saving_ref: &str, end: &str, card: Option<Card>) {
    sqlx::query("SELECT payments.fake_finish_saving($1, $2, $3)")
        .bind(saving_ref)
        .bind(end)
        .bind(card.map(Card::word))
        .execute(&p.pool)
        .await
        .unwrap();
}

async fn saved(p: &Pretended, card: Card) -> SavedMethod {
    let page = p.start_saving(&saving(p, None).await).await.unwrap();
    finish(p, &page.saving_ref, "saved", Some(card)).await;
    match p.saving_state(&page.saving_ref).await.unwrap() {
        SavingState::Saved(method) => method,
        other => panic!("{other:?}"),
    }
}

async fn charge_of(p: &Pretended, method: &SavedMethod) -> ChargeRequest {
    ChargeRequest {
        charge_id: unique(&p.pool).await,
        customer_ref: method.customer_ref.clone(),
        method_ref: method.method_ref.clone(),
        amount: 1000,
        currency: "PLN".into(),
        statement: "BOX".into(),
    }
}

async fn paid(p: &Pretended) -> (SavedMethod, HeldCharge) {
    paid_by(p, Card::Good).await
}

async fn paid_by(p: &Pretended, card: Card) -> (SavedMethod, HeldCharge) {
    let method = saved(p, card).await;
    let held = p.charge(&charge_of(p, &method).await).await.unwrap();
    (method, held)
}

async fn refund_of(p: &Pretended, payment_ref: &str, amount: i64) -> RefundRequest {
    RefundRequest {
        refund_id: unique(&p.pool).await,
        payment_ref: payment_ref.into(),
        amount,
        currency: "PLN".into(),
    }
}

fn by_mark(charge: &ChargeRequest) -> ChargeQuery {
    ChargeQuery::Mark {
        charge_id: charge.charge_id.clone(),
        customer_ref: charge.customer_ref.clone(),
    }
}

fn by_ref(payment_ref: &str) -> ChargeQuery {
    ChargeQuery::Payment {
        payment_ref: payment_ref.into(),
    }
}

fn refused<T: std::fmt::Debug>(answer: Result<T, ProviderError>) -> bool {
    matches!(answer, Err(ProviderError::Refused(_)))
}

fn lost<T: std::fmt::Debug>(answer: Result<T, ProviderError>) -> bool {
    matches!(answer, Err(ProviderError::Unclear(_)))
}

/// What the webhooks about the object `about` tell, oldest first, as they are read after the signature is checked.
async fn told(p: &Pretended, about: &str) -> Vec<WebhookFact> {
    let bodies: Vec<String> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id', id, 'kind', kind, 'data', data)::text FROM payments.fake_events \
          WHERE data ->> 'ref' = $1 ORDER BY seq",
    )
    .bind(about)
    .fetch_all(&p.pool)
    .await
    .unwrap();
    let read = |body: String| {
        let hook = p.sign(String::new(), body.into_bytes(), now_secs());
        p.read_webhook(&hook.headers, &hook.body).unwrap().unwrap().fact
    };
    bodies.into_iter().map(read).collect()
}

#[tokio::test]
async fn a_saving_ends_once_as_saved_declined_given_up_or_expired() {
    let Some(pool) = test_pool().await else { return };
    let p = provider(&pool).await;
    for (end, card) in [("saved", Some(Card::Declined)), ("declined", None), ("ended", None)] {
        let request = saving(&p, None).await;
        let page = p.start_saving(&request).await.unwrap();
        assert_eq!(page.url, format!("/payments/pretended/{}", page.saving_ref));
        assert_eq!(p.start_saving(&request).await.unwrap(), page, "the same page");
        assert_eq!(p.saving_state(&page.saving_ref).await.unwrap(), SavingState::Open);
        finish(&p, &page.saving_ref, end, card).await;
        finish(&p, &page.saving_ref, "saved", Some(Card::Good)).await;
        match (end, p.saving_state(&page.saving_ref).await.unwrap()) {
            ("saved", SavingState::Saved(m)) => {
                assert_eq!((m.customer_ref, m.last_four.as_str()), (page.customer_ref, "0002"));
            }
            ("declined", SavingState::Declined) | ("ended", SavingState::Ended) => {}
            other => panic!("{other:?}"),
        }
        let saving_ref = page.saving_ref.clone();
        assert_eq!(told(&p, &page.saving_ref).await, [WebhookFact::Saving { saving_ref }]);
    }

    let page = p.start_saving(&saving(&p, None).await).await.unwrap();
    sqlx::query("UPDATE payments.fake_savings SET expires_at = now() WHERE ref = $1")
        .bind(&page.saving_ref)
        .execute(&pool)
        .await
        .unwrap();
    finish(&p, &page.saving_ref, "saved", Some(Card::Good)).await;
    assert_eq!(p.saving_state(&page.saving_ref).await.unwrap(), SavingState::Ended);
    assert!(refused(p.saving_state("psav_unknown").await));
}

#[tokio::test]
async fn a_saving_needs_an_address_to_return_to_and_a_customer_that_exists() {
    let Some(pool) = test_pool().await else { return };
    let p = provider(&pool).await;
    for url in [
        "",
        "/account",
        "javascript:alert(1)",
        "https://",
        "https:///x",
        "https://a.test/\"x",
        "https://a.test/\r\nx",
    ] {
        let request = SavingRequest {
            return_url: url.into(),
            ..saving(&p, None).await
        };
        assert!(refused(p.start_saving(&request).await), "{url}");
    }
    assert!(refused(
        p.start_saving(&saving(&p, Some("pcus_unknown".into())).await).await
    ));
    let first = p.start_saving(&saving(&p, None).await).await.unwrap();
    let request = saving(&p, Some(first.customer_ref.clone())).await;
    assert_eq!(p.start_saving(&request).await.unwrap().customer_ref, first.customer_ref);
}

#[tokio::test]
async fn each_card_answers_a_charge_in_its_own_way() {
    let Some(pool) = test_pool().await else { return };
    let p = provider(&pool).await;
    for (card, state) in [
        (Card::Good, ChargeState::Succeeded),
        (Card::Declined, ChargeState::Declined(DeclineReason::NoFunds)),
        (Card::NeedsCustomer, ChargeState::NeedsCustomer),
    ] {
        let request = charge_of(&p, &saved(&p, card).await).await;
        let held = p.charge(&request).await.unwrap();
        assert_eq!(held.state, state);
        assert_eq!((held.charge_id.as_ref(), held.amount), (Some(&request.charge_id), 1000));
        assert_eq!(p.charge(&request).await.unwrap(), held, "{card:?}: the same key");
        assert_eq!(p.find_charge(&by_mark(&request)).await.unwrap(), Some(held.clone()));
        assert_eq!(
            p.find_charge(&by_ref(&held.payment_ref)).await.unwrap(),
            Some(held.clone())
        );
        assert_eq!(told(&p, &held.payment_ref).await, [WebhookFact::Charge(held)]);
    }

    let request = charge_of(&p, &saved(&p, Card::LostMade).await).await;
    assert!(lost(p.charge(&request).await));
    let held = p.find_charge(&by_mark(&request)).await.unwrap().expect("it was made");
    assert_eq!(held.state, ChargeState::Succeeded);
    assert_eq!(p.charge(&request).await.unwrap(), held, "a repeat makes no second one");
    let refund = refund_of(&p, &held.payment_ref, 400).await;
    assert!(lost(p.refund(&refund).await));
    let refunds = p.refunds_of(&held.payment_ref).await.unwrap();
    assert_eq!(refunds.len(), 1);
    assert_eq!(p.refund(&refund).await.unwrap(), refunds[0]);

    let method = saved(&p, Card::LostUnmade).await;
    let request = charge_of(&p, &method).await;
    for _ in 0..2 {
        assert!(lost(p.charge(&request).await));
        assert_eq!(p.find_charge(&by_mark(&request)).await.unwrap(), None);
    }
    p.change_card(&method.method_ref, Card::Good).await;
    let held = p.charge(&request).await.unwrap();
    assert_eq!(held.state, ChargeState::Succeeded, "the lost request left no trace");
    p.change_card(&method.method_ref, Card::LostUnmade).await;
    assert!(lost(p.refund(&refund_of(&p, &held.payment_ref, 1).await).await));
    assert_eq!(p.refunds_of(&held.payment_ref).await.unwrap(), []);
}

#[tokio::test]
async fn a_key_answers_the_same_for_a_day_and_is_forgotten_then() {
    let Some(pool) = test_pool().await else { return };
    let p = provider(&pool).await;
    let method = saved(&p, Card::Good).await;
    let request = charge_of(&p, &method).await;
    let (one, two) = tokio::join!(p.charge(&request), p.charge(&request));
    let held = one.unwrap();
    assert_eq!(two.unwrap(), held, "two at once make one payment");
    let other = ChargeRequest {
        amount: 1001,
        ..request.clone()
    };
    assert!(refused(p.charge(&other).await));
    p.age_key(&request.charge_id, 23).await;
    assert_eq!(p.charge(&request).await.unwrap(), held);
    p.age_key(&request.charge_id, 25).await;
    let again = p.charge(&request).await.unwrap();
    assert_ne!(again.payment_ref, held.payment_ref, "the money is taken twice");

    let foreign = ChargeRequest {
        method_ref: saved(&p, Card::Good).await.method_ref,
        ..charge_of(&p, &method).await
    };
    assert!(refused(p.charge(&foreign).await), "the method of another customer");
}

#[tokio::test]
async fn a_payment_can_be_paid_until_it_is_cancelled() {
    let Some(pool) = test_pool().await else { return };
    let p = provider(&pool).await;
    for card in [Card::Declined, Card::NeedsCustomer] {
        let method = saved(&p, card).await;
        let request = charge_of(&p, &method).await;
        let first = p.charge(&request).await.unwrap();
        for _ in 0..2 {
            let held = p.cancel_charge(&first.payment_ref).await.unwrap();
            assert_eq!(held.state, ChargeState::Cancelled);
            assert_eq!(told(&p, &first.payment_ref).await.len(), 2, "told once");
        }
        assert_eq!(p.charge(&request).await.unwrap(), first, "the answer of that time");

        let second = p.charge(&charge_of(&p, &method).await).await.unwrap();
        let held = p.move_payment(&second.payment_ref, ChargeState::Succeeded).await;
        assert_eq!(held.state, ChargeState::Succeeded);
        assert_eq!(p.cancel_charge(&second.payment_ref).await.unwrap(), held);
    }
    assert!(refused(p.cancel_charge("ppay_unknown").await));
}

#[tokio::test]
async fn an_undecided_payment_is_told_as_such_until_it_is_decided() {
    let Some(pool) = test_pool().await else { return };
    let p = provider(&pool).await;
    let request = charge_of(&p, &saved(&p, Card::PendingFirst).await).await;
    let held = p.charge(&request).await.unwrap();
    let payment = &held.payment_ref.clone();
    assert_eq!(held.state, ChargeState::Pending);
    assert_eq!(p.find_charge(&by_mark(&request)).await.unwrap(), Some(held.clone()));
    assert_eq!(p.cancel_charge(payment).await.unwrap(), held, "it cannot be cancelled");
    assert!(refused(p.refund(&refund_of(&p, payment, 1).await).await));
    p.age_payment(payment).await;
    let paid = p.find_charge(&by_ref(payment)).await.unwrap().unwrap();
    assert_eq!(paid.state, ChargeState::Succeeded);
    assert_eq!(p.cancel_charge(payment).await.unwrap(), paid);
    assert_eq!(p.charge(&request).await.unwrap(), held, "the answer of that time");
    assert_eq!(
        told(&p, payment).await,
        [held, paid].map(WebhookFact::Charge),
        "told once"
    );

    for unasked in ["webhooks", "a cancel"] {
        let request = charge_of(&p, &saved(&p, Card::PendingFirst).await).await;
        let payment = p.charge(&request).await.unwrap().payment_ref;
        p.age_payment(&payment).await;
        match unasked {
            "webhooks" => drop(p.unsent(1).await.unwrap()),
            _ => assert_eq!(p.cancel_charge(&payment).await.unwrap().state, ChargeState::Succeeded),
        }
        assert_eq!(told(&p, &payment).await.len(), 2, "{unasked}");
    }

    let (_, held) = paid_by(&p, Card::Declined).await;
    for state in [
        ChargeState::Pending,
        ChargeState::Declined(DeclineReason::NoFunds),
        ChargeState::Pending,
        ChargeState::Cancelled,
    ] {
        let moved = p.move_payment(&held.payment_ref, state.clone()).await;
        assert_eq!(moved.state, state);
        p.age_payment(&held.payment_ref).await;
        let found = p.find_charge(&by_ref(&held.payment_ref)).await.unwrap();
        assert_eq!(found, Some(moved), "only the card for it decides by itself");
    }
}

#[tokio::test]
async fn a_cancellation_can_lose_its_answer_or_itself() {
    let Some(pool) = test_pool().await else { return };
    let p = provider(&pool).await;
    for (card, state) in [
        (Card::LostUnmade, ChargeState::NeedsCustomer),
        (Card::LostMade, ChargeState::Cancelled),
    ] {
        let (method, held) = paid_by(&p, Card::NeedsCustomer).await;
        p.change_card(&method.method_ref, card).await;
        assert!(lost(p.cancel_charge(&held.payment_ref).await));
        let found = p.find_charge(&by_ref(&held.payment_ref)).await.unwrap();
        assert_eq!(found.unwrap().state, state, "{card:?}");
    }
}

#[tokio::test]
async fn a_word_this_version_does_not_know_is_an_error_and_pays_nothing() {
    let Some(pool) = test_pool().await else { return };
    let p = provider(&pool).await;
    let page = p.start_saving(&saving(&p, None).await).await.unwrap();
    finish(&p, &page.saving_ref, "saved", Some(Card::Good)).await;
    let SavingState::Saved(method) = p.saving_state(&page.saving_ref).await.unwrap() else {
        panic!("it was saved");
    };
    let set = async |statement: &'static str, about: &str| {
        let done = sqlx::query(statement).bind(about).execute(&pool).await.unwrap();
        assert_eq!(done.rows_affected(), 1);
    };
    let held = p.charge(&charge_of(&p, &method).await).await.unwrap();
    let query = "UPDATE payments.fake_payments SET state = 'later' WHERE ref = $1";
    set(query, &held.payment_ref).await;
    assert!(lost(p.find_charge(&by_ref(&held.payment_ref)).await));

    set(
        "UPDATE payments.fake_methods SET card = 'later' WHERE ref = $1",
        &method.method_ref,
    )
    .await;
    assert!(lost(p.saving_state(&page.saving_ref).await));
    let request = charge_of(&p, &method).await;
    assert!(lost(p.charge(&request).await));
    assert_eq!(p.find_charge(&by_mark(&request)).await.unwrap(), None);
    set(
        "UPDATE payments.fake_savings SET state = 'later' WHERE ref = $1",
        &page.saving_ref,
    )
    .await;
    assert!(lost(p.saving_state(&page.saving_ref).await));
}

#[tokio::test]
async fn refunds_never_go_over_what_was_paid_and_can_fail_later() {
    let Some(pool) = test_pool().await else { return };
    let p = provider(&pool).await;
    let (_, held) = paid(&p).await;
    let payment = &held.payment_ref.clone();
    let first = refund_of(&p, payment, 600).await;
    let made = p.refund(&first).await.unwrap();
    assert_eq!(
        (made.state, made.refund_id.as_ref()),
        (RefundState::Made, Some(&first.refund_id))
    );
    assert_eq!(p.refund(&first).await.unwrap(), made, "the same key");
    let over = refund_of(&p, payment, 401).await;
    assert!(refused(p.refund(&over).await));
    let outside = p.refund_outside(payment, 400, "PLN").await;
    assert_eq!(outside.refund_id, None);
    assert_eq!(p.refunds_of(payment).await.unwrap(), [made.clone(), outside]);
    assert!(refused(p.refund(&refund_of(&p, payment, 1).await).await));

    let failed = p.move_refund(&made.refund_ref, RefundState::Failed).await;
    assert_eq!(failed.state, RefundState::Failed);
    let facts = [WebhookFact::Refund(made), WebhookFact::Refund(failed)];
    assert_eq!(
        told(&p, &p.refunds_of(payment).await.unwrap()[0].refund_ref).await,
        facts
    );
    assert!(refused(p.refund(&over).await), "the answer of that time");
    let (a, b) = (refund_of(&p, payment, 600).await, refund_of(&p, payment, 600).await);
    let (a, b) = tokio::join!(p.refund(&a), p.refund(&b));
    assert!(a.is_ok() != b.is_ok(), "one of two at once: {a:?} {b:?}");
    assert_eq!(p.find_charge(&by_ref(payment)).await.unwrap(), Some(held));

    let unpaid = charge_of(&p, &saved(&p, Card::Declined).await).await;
    let unpaid = p.charge(&unpaid).await.unwrap().payment_ref;
    let mut euro = refund_of(&p, payment, 1).await;
    euro.currency = "EUR".into();
    for request in [
        refund_of(&p, &unpaid, 1).await,
        refund_of(&p, "ppay_unknown", 1).await,
        euro,
    ] {
        assert!(refused(p.refund(&request).await), "{request:?}");
    }
}

#[tokio::test]
async fn an_open_dispute_stops_refunds_and_a_lost_one_takes_its_part() {
    let Some(pool) = test_pool().await else { return };
    let p = provider(&pool).await;
    let (_, held) = paid(&p).await;
    let payment = held.payment_ref.as_str();
    let opened = p.open_dispute(payment, 700).await;
    assert_eq!((opened.state, opened.amount), (DisputeState::Opened, 700));
    assert_eq!(p.disputes_of(payment).await.unwrap(), std::slice::from_ref(&opened));
    assert!(refused(p.refund(&refund_of(&p, payment, 100).await).await));
    let won = p.move_dispute(&opened.dispute_ref, DisputeState::Won).await;
    p.refund(&refund_of(&p, payment, 100).await).await.unwrap();
    let lost = p.move_dispute(&opened.dispute_ref, DisputeState::Lost).await;
    assert!(refused(p.refund(&refund_of(&p, payment, 201).await).await));
    p.refund(&refund_of(&p, payment, 200).await).await.unwrap();
    assert_eq!(
        told(&p, &opened.dispute_ref).await,
        [opened, won, lost].map(WebhookFact::Dispute)
    );
}

#[tokio::test]
async fn a_removed_customer_takes_the_cards_and_open_pages_along_and_leaves_the_payments() {
    let Some(pool) = test_pool().await else { return };
    let p = provider(&pool).await;
    let (method, held) = paid(&p).await;
    let customer = method.customer_ref.clone();
    let start = saving(&p, Some(customer.clone())).await;
    let open = p.start_saving(&start).await.unwrap();
    for _ in 0..2 {
        p.remove_customer(&customer).await.unwrap();
    }
    finish(&p, &open.saving_ref, "saved", Some(Card::Good)).await;
    assert_eq!(p.saving_state(&open.saving_ref).await.unwrap(), SavingState::Ended);
    let kept: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM payments.fake_customers WHERE ref = $1) \
              + (SELECT count(*) FROM payments.fake_methods WHERE customer_ref = $1) \
              + (SELECT count(*) FROM payments.fake_savings WHERE customer_ref = $1 AND return_url IS NOT NULL)",
    )
    .bind(&customer)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, 0);
    let method_ref = method.method_ref.clone();
    assert_eq!(
        told(&p, &method.method_ref).await,
        [WebhookFact::MethodRemoved { method_ref }]
    );
    assert!(refused(p.charge(&charge_of(&p, &method).await).await));
    assert!(refused(p.start_saving(&saving(&p, Some(customer)).await).await));
    p.refund(&refund_of(&p, &held.payment_ref, 1000).await).await.unwrap();

    let other = saved(&p, Card::Good).await;
    for _ in 0..2 {
        p.remove_method(&other.method_ref).await.unwrap();
    }
    assert_eq!(told(&p, &other.method_ref).await.len(), 1);
    assert!(refused(p.charge(&charge_of(&p, &other).await).await));
}

#[tokio::test]
async fn a_webhook_comes_until_it_is_taken_and_only_with_its_signature() {
    let Some(pool) = test_pool().await else { return };
    let p = provider(&pool).await;
    let (_, held) = paid(&p).await;
    let id: String = sqlx::query_scalar("SELECT id FROM payments.fake_events WHERE data ->> 'ref' = $1")
        .bind(&held.payment_ref)
        .fetch_one(&pool)
        .await
        .unwrap();
    let mine = async || {
        p.unsent(i64::MAX)
            .await
            .unwrap()
            .into_iter()
            .find(|hook| hook.event_id == id)
    };
    let hook = mine().await.expect("not taken yet");
    let event = p.read_webhook(&hook.headers, &hook.body).unwrap().unwrap();
    assert_eq!((&event.event_id, event.fact), (&id, WebhookFact::Charge(held)));
    p.taken(std::slice::from_ref(&id)).await.unwrap();
    assert!(mine().await.is_none());

    let mut changed = hook.body.clone();
    changed.push(b' ');
    let old = p.sign(id.clone(), hook.body.clone(), now_secs() - 3600);
    let stranger = Pretended::new(pool.clone(), "another-secret-1");
    assert!(refused(p.read_webhook(&hook.headers, &changed)));
    assert!(refused(p.read_webhook(&[], &hook.body)));
    assert!(refused(p.read_webhook(&old.headers, &old.body)));
    assert!(refused(stranger.read_webhook(&hook.headers, &hook.body)));
    let read = |body: &str| {
        let hook = p.sign(id.clone(), body.into(), now_secs());
        p.read_webhook(&hook.headers, &hook.body)
    };
    assert_eq!(read(r#"{"id":"1","kind":"something_later","data":{}}"#), Ok(None));
    assert!(refused(read(r#"{"id":"1","kind":"charge","data":{}}"#)));
}
