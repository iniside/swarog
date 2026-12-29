use std::time::{Duration, SystemTime};

use opsapi::{Error, Status};
use storeapi::{CheckoutSession, OrderState, METHOD_CHANGE_PAID, METHOD_CHANGE_STILL_OPEN};
use storeevents::RefundReason;
use tokio::task::JoinHandle;

use super::BY_CARD;
use crate::order_tests::payment;
use crate::payment_methods::tests::{watch, Kit, Placed, PLAIN};
use crate::payments::{CheckoutOrder, PaymentProvider};
use crate::returned_payments::in_parts_on;
use crate::{PaidOutcome, VerifiedPayment, VerifiedReversal, FAKE};

/// What an order of `Kit::placed` costs, and what a card pays of it here.
const TOTAL: i64 = 5_000;
const PART: i64 = 1_800;
const DUE: i64 = TOTAL - PART;

const PUT_SQL: &str =
    "INSERT INTO store.order_cards (order_id, user_id, card_id, currency, state, at_most, least_left, amount) \
     VALUES ($1, 'u', 'c', 'PLN', $2, 5000, 200, $3)";

/// A card in `state` on the order. Its row is the only one that is not released, unless `state` is.
pub(crate) async fn put_card(k: &Kit, p: &Placed, state: &str, amount: Option<i64>) {
    let put = sqlx::query(PUT_SQL).bind(&p.id).bind(state).bind(amount);
    put.execute(&k.pool).await.unwrap();
}

/// The standing card of the order goes to `state`.
async fn turn(k: &Kit, p: &Placed, state: &str) {
    sqlx::query("UPDATE store.order_cards SET state = $2 WHERE order_id = $1 AND state <> 'released'")
        .bind(&p.id)
        .bind(state)
        .execute(&k.pool)
        .await
        .unwrap();
}

/// What is asked of a provider, what a payment there was worth, and what the card's own was.
async fn amounts(k: &Kit, p: &Placed) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT store.provider_due($1), store.payment_amount($1, 'fake'), store.payment_amount($1, 'giftcards')",
    )
    .bind(&p.id)
    .fetch_one(&k.pool)
    .await
    .unwrap()
}

/// The order's sessions at the fake, oldest first: state and amount.
async fn at_fake(k: &Kit, p: &Placed) -> Vec<(String, i64)> {
    sqlx::query_as("SELECT state, amount FROM store.fake_sessions WHERE order_id = $1 ORDER BY created_at, id")
        .bind(&p.id)
        .fetch_all(&k.pool)
        .await
        .unwrap()
}

fn sessions(all: &[(&str, i64)]) -> Vec<(String, i64)> {
    all.iter()
        .map(|(state, amount)| ((*state).to_owned(), *amount))
        .collect()
}

async fn press_at(k: &Kit, p: &Placed, provider: &str) -> Result<CheckoutSession, Error> {
    k.svc()
        .begin_payment(p.who.clone(), p.id.clone(), provider.into(), None, None)
        .await
}

fn spawned(k: &Kit, p: &Placed) -> JoinHandle<Result<CheckoutSession, Error>> {
    let (svc, who, id) = (k.svc().clone(), p.who.clone(), p.id.clone());
    tokio::spawn(async move { svc.begin_payment(who, id, FAKE.into(), None, None).await })
}

async fn paid_with(k: &Kit, p: &Placed, amount: i64) -> VerifiedPayment {
    VerifiedPayment {
        amount,
        ..payment(&k.order(p).await)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_card_that_pays_takes_its_part_off_what_is_due() {
    let Some(k) = Kit::new().await else { return };
    let p = k.placed().await;
    assert_eq!(amounts(&k, &p).await, (TOTAL, TOTAL, TOTAL), "no card");
    put_card(&k, &p, "released", Some(PART)).await;
    put_card(&k, &p, "released", None).await;
    assert_eq!(amounts(&k, &p).await, (TOTAL, TOTAL, TOTAL), "released ones");
    put_card(&k, &p, "asking", None).await;
    assert_eq!(amounts(&k, &p).await, (TOTAL, TOTAL, TOTAL), "asking");
    let second = sqlx::query(PUT_SQL).bind(&p.id).bind("asking").bind(None::<i64>);
    let e = second.execute(&k.pool).await.unwrap_err();
    assert_eq!(
        e.as_database_error().and_then(|e| e.constraint()),
        Some("order_cards_standing_key")
    );

    sqlx::query("UPDATE store.order_cards SET state = 'held', amount = $2 WHERE order_id = $1 AND state = 'asking'")
        .bind(&p.id)
        .bind(PART)
        .execute(&k.pool)
        .await
        .unwrap();
    for state in ["held", "removing", "spending", "spent", "a later word"] {
        turn(&k, &p, state).await;
        assert_eq!(amounts(&k, &p).await, (DUE, DUE, PART), "{state}");
    }
    for state in ["releasing", "released"] {
        turn(&k, &p, state).await;
        assert_eq!(amounts(&k, &p).await, (TOTAL, TOTAL, TOTAL), "{state}");
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_for_another_amount_is_replaced_and_never_given_out() {
    let Some(k) = Kit::new().await else { return };
    let p = k.placed().await;
    let whole = k.press(&p, None).await.unwrap();
    assert_eq!(k.press(&p, None).await.unwrap(), whole);
    // As an older store records one: without its amount, which then is the total.
    sqlx::query("DELETE FROM store.payment_session_amounts")
        .execute(&k.pool)
        .await
        .unwrap();
    assert_eq!(k.press(&p, None).await.unwrap(), whole);

    put_card(&k, &p, "held", Some(PART)).await;
    let rest = k.press(&p, None).await.unwrap();
    assert_ne!(rest.redirect_url, whole.redirect_url);
    assert_eq!(at_fake(&k, &p).await, sessions(&[("expired", TOTAL), ("open", DUE)]));
    assert_eq!(k.press(&p, None).await.unwrap(), rest, "it is for what is due");

    turn(&k, &p, "released").await;
    let again = k.press(&p, None).await.unwrap();
    let three = [("expired", TOTAL), ("expired", DUE), ("open", TOTAL)];
    assert_eq!(at_fake(&k, &p).await, sessions(&three), "the card is off again");
    assert_eq!(k.press(&p, None).await.unwrap(), again);
    assert_eq!(k.rows("payment_session_closings").await, 0);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_for_another_amount_stays_until_its_provider_calls_it_expired() {
    let Some(k) = Kit::new().await else { return };
    watch(k.svc(), &k.fake, PLAIN);
    let p = k.placed().await;
    let whole = k.press(&p, None).await.unwrap();
    assert_eq!(press_at(&k, &p, PLAIN).await.unwrap_err().status, Status::Conflict);
    put_card(&k, &p, "held", Some(PART)).await;
    k.watched
        .refuses_expiry
        .store(true, std::sync::atomic::Ordering::SeqCst);
    for provider in [FAKE, PLAIN, FAKE] {
        let e = press_at(&k, &p, provider).await.unwrap_err();
        assert!(e.msg.starts_with(METHOD_CHANGE_STILL_OPEN), "{}", e.msg);
    }
    assert_eq!(at_fake(&k, &p).await, sessions(&[("open", TOTAL)]));
    k.watched
        .refuses_expiry
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let moved = press_at(&k, &p, PLAIN).await.unwrap();
    assert_eq!(moved.provider, PLAIN, "another provider may take the rest");
    assert_eq!(at_fake(&k, &p).await, sessions(&[("expired", TOTAL), ("open", DUE)]));
    assert_ne!(moved.redirect_url, whole.redirect_url);

    let p = k.placed().await;
    let whole = k.press(&p, None).await.unwrap();
    k.pay(&whole).await;
    put_card(&k, &p, "held", Some(PART)).await;
    let e = k.press(&p, None).await.unwrap_err();
    assert!(e.msg.starts_with(METHOD_CHANGE_PAID), "{}", e.msg);
    assert_eq!(at_fake(&k, &p).await, sessions(&[("paid", TOTAL)]));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_card_put_on_beside_a_starting_payment_leaves_no_session_at_the_old_amount() {
    let Some(k) = Kit::new().await else { return };
    let p = k.placed().await;
    let barrier = k.watched.hold("create None");
    let slow = spawned(&k, &p);
    k.watched.reached().await;
    put_card(&k, &p, "held", Some(PART)).await;
    barrier.wait().await;
    let e = slow.await.unwrap().unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    assert!(e.msg.starts_with("the amount to pay changed"), "{}", e.msg);
    assert_eq!(k.rows("payment_session_amounts").await, 0, "it is not the order's");

    // Taken off before the expiry ran: the provider answers the session it still has open, and that one is not trusted.
    turn(&k, &p, "released").await;
    let old = k.press(&p, None).await.unwrap();
    assert_eq!(at_fake(&k, &p).await, sessions(&[("open", TOTAL)]));
    k.svc().drain_payment_jobs(10).await.unwrap();
    let live = k.press(&p, None).await.unwrap();
    assert_ne!(live.redirect_url, old.redirect_url, "never a dead page");
    assert_eq!(at_fake(&k, &p).await, sessions(&[("expired", TOTAL), ("open", TOTAL)]));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_presses_around_a_card_the_later_amount_is_recorded() {
    let Some(k) = Kit::new().await else { return };
    let p = k.placed().await;
    let barrier = k.watched.hold("create None");
    let slow = spawned(&k, &p);
    k.watched.reached().await;
    put_card(&k, &p, "held", Some(PART)).await;
    let rest = k.press(&p, None).await.unwrap();
    barrier.wait().await;
    let late = slow.await.unwrap().unwrap();
    assert_eq!(
        late.redirect_url, rest.redirect_url,
        "the recorded one is for what is due"
    );
    k.svc().drain_payment_jobs(10).await.unwrap();
    let mut left = at_fake(&k, &p).await;
    left.sort();
    assert_eq!(left, sessions(&[("expired", TOTAL), ("open", DUE)]));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_whose_answer_was_lost_is_looked_for_once_the_order_had_a_card() {
    let Some(k) = Kit::new().await else { return };
    for carded in [false, true] {
        let p = k.placed().await;
        sqlx::query("INSERT INTO store.payment_sessions (order_id, provider) VALUES ($1, 'fake')")
            .bind(&p.id)
            .execute(&k.pool)
            .await
            .unwrap();
        let lost = CheckoutOrder {
            order_id: p.id.clone(),
            currency: "PLN".into(),
            amount: TOTAL,
            return_url: None,
            method: None,
        };
        let until = SystemTime::now() + Duration::from_secs(600);
        k.fake.create_checkout(&lost, until).await.unwrap();
        if carded {
            put_card(&k, &p, "held", Some(PART)).await;
        }
        k.press(&p, None).await.unwrap();
        let open: &[_] = if carded {
            &[("open", TOTAL), ("open", DUE)]
        } else {
            &[("open", TOTAL)]
        };
        assert_eq!(at_fake(&k, &p).await, sessions(open));
        assert_eq!(k.rows("session_takeovers").await, i64::from(carded));
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_method_is_offered_by_what_is_left_to_pay() {
    let Some(k) = Kit::switched_on().await else { return };
    for (left, taken) in [(199, false), (200, true)] {
        let p = k.placed().await;
        put_card(&k, &p, "held", Some(TOTAL - left)).await;
        assert_eq!(k.press(&p, Some("blik")).await.is_ok(), taken, "{left}");
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_pays_the_order_when_it_is_worth_what_was_due() {
    let Some(k) = Kit::new().await else { return };
    let p = k.placed().await;
    put_card(&k, &p, "held", Some(PART)).await;
    let session = k.press(&p, None).await.unwrap();
    let hook = k.pay(&session).await;
    k.deliver(&hook).await;
    let paid = k.order(&p).await;
    assert_eq!((paid.state, paid.total), (OrderState::Paid, TOTAL));
    let told: i64 = sqlx::query_scalar(
        "SELECT (payload->>'total')::bigint FROM asyncevents.events \
          WHERE topic = 'store.order_paid' AND payload->>'order_id' = $1",
    )
    .bind(&p.id)
    .fetch_one(&k.pool)
    .await
    .unwrap();
    assert_eq!(told, TOTAL, "the event tells the order, not the payment");

    let p = k.placed().await;
    put_card(&k, &p, "held", Some(PART)).await;
    let whole = paid_with(&k, &p, TOTAL).await;
    assert_eq!(k.svc().mark_paid(whole).await.unwrap(), PaidOutcome::Mismatch);
    assert_eq!(k.order(&p).await.state, OrderState::Pending);

    let p = k.placed().await;
    put_card(&k, &p, "held", Some(TOTAL)).await;
    let by_card = VerifiedPayment {
        provider: BY_CARD.into(),
        ..paid_with(&k, &p, TOTAL).await
    };
    assert_eq!(k.svc().mark_paid(by_card).await.unwrap(), PaidOutcome::Paid);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_that_waited_for_the_order_sees_the_card_put_on_meanwhile() {
    let Some(k) = Kit::new().await else { return };
    let p = k.placed().await;
    let whole = paid_with(&k, &p, TOTAL).await;
    let mut tx = k.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM store.orders WHERE id = $1 FOR UPDATE")
        .bind(&p.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let svc = k.svc().clone();
    let paying = tokio::spawn(async move { svc.mark_paid(whole).await });
    let waits = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                  WHERE datname = current_database() AND wait_event_type = 'Lock')";
    while !sqlx::query_scalar::<_, bool>(waits).fetch_one(&k.pool).await.unwrap() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let put = sqlx::query(PUT_SQL).bind(&p.id).bind("held").bind(PART);
    put.execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(paying.await.unwrap().unwrap(), PaidOutcome::Mismatch);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn refunds_and_returned_payments_count_the_provider_s_part() {
    let Some(k) = Kit::new().await else { return };
    let p = k.placed().await;
    put_card(&k, &p, "held", Some(PART)).await;
    let fact = paid_with(&k, &p, DUE).await;
    assert_eq!(k.svc().mark_paid(fact.clone()).await.unwrap(), PaidOutcome::Paid);
    turn(&k, &p, "spent").await;

    sqlx::query(
        "INSERT INTO store.returned_payments (provider, payment_ref, order_id, reversal_ref, state) \
         VALUES ('fake', $1, $2, 're', 'unclear')",
    )
    .bind(&fact.payment_ref)
    .bind(&p.id)
    .execute(&k.pool)
    .await
    .unwrap();
    let open = k.svc().open_refund_problems(&p.id).await.unwrap().problems;
    let open: Vec<_> = open.iter().map(|o| (o.kind.as_str(), o.amount)).collect();
    assert_eq!(open, [("returned_unclear", Some(DUE))]);

    assert_eq!(
        k.svc().request_refund(&p.id).await.unwrap_err().status,
        Status::Conflict
    );
    assert_eq!(
        k.rows("payment_jobs").await,
        0,
        "nothing gives the part of the card back yet"
    );
    // As an older store asked for it.
    sqlx::query(
        "INSERT INTO store.payment_jobs (kind, order_id, provider, ref, amount, currency) \
         VALUES ('refund', $1, 'fake', $2, $3, 'PLN')",
    )
    .bind(&p.id)
    .bind(&fact.payment_ref)
    .bind(DUE)
    .execute(&k.pool)
    .await
    .unwrap();

    let returned = VerifiedReversal {
        order_id: p.id.clone(),
        provider: fact.provider.clone(),
        payment_ref: fact.payment_ref.clone(),
        reversal_ref: "re".into(),
        reason: RefundReason::Refund,
    };
    let mut conn = k.pool.acquire().await.unwrap();
    for (outside, in_parts) in [(DUE - 1, true), (DUE, false)] {
        let left = in_parts_on(&mut conn, &returned, Some(outside)).await.unwrap();
        assert_eq!(left, in_parts, "{outside} went back");
    }
    drop(conn);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_provider_outside_takes_the_name_of_the_card() {
    let Some(k) = Kit::new().await else { return };
    let taken = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| watch(k.svc(), &k.fake, BY_CARD)));
    assert!(taken.is_err());
    assert_eq!(
        press_at(&k, &k.placed().await, BY_CARD).await.unwrap_err().status,
        Status::Invalid
    );
    k.close().await;
}
