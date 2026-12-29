use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use opsapi::{Error, Status};
use storeapi::{
    AttentionReason, CheckoutSession, OrderState, METHOD_CHANGE_NO_ANSWER, METHOD_CHANGE_PAID, METHOD_CHANGE_STILL_OPEN,
};
use tokio::sync::Barrier;
use tokio::task::JoinHandle;

use crate::order_tests::{payment, reasons};
use crate::orders::cancel_expired_on;
use crate::payment_methods::tests::{Kit, Placed};
use crate::payment_tests::session_id;
use crate::payments::{CheckoutOrder, PaymentProvider};
use crate::{Method, PaidOutcome, FAKE};

const NO_CALL: [&str; 0] = [];
const CHANGE_TO_BLIK: [&str; 3] = ["expire", "session state", "create Some(Blik)"];

fn id(session: &CheckoutSession) -> String {
    session_id(&session.redirect_url)
}

fn some(word: &str) -> Option<String> {
    Some(word.to_owned())
}

/// The press of a request of its own, for a test that stops or outruns it.
fn spawned(k: &Kit, p: &Placed, method: Option<&str>) -> JoinHandle<Result<CheckoutSession, Error>> {
    let (svc, who, order_id) = (k.svc().clone(), p.who.clone(), p.id.clone());
    let method = method.map(str::to_owned);
    tokio::spawn(async move { svc.begin_payment(who, order_id, FAKE.into(), None, method).await })
}

/// A press that ends, as in a crash, right before the named call reaches the provider.
async fn crashed_before(k: &Kit, p: &Placed, method: Option<&str>, call: &'static str) {
    let _barrier = k.watched.hold(call);
    let press = spawned(k, p, method);
    k.watched.reached().await;
    press.abort();
    assert!(press.await.unwrap_err().is_cancelled());
    k.watched.taken();
}

async fn refused_with(k: &Kit, p: &Placed, method: Option<&str>, word: &str) {
    let e = k.press(p, method).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    assert!(e.msg.starts_with(&format!("{word}: ")), "{}", e.msg);
    assert!(!e.msg.contains("http"), "{}", e.msg);
}

/// The provider breaks its word: the session it called expired takes a payment again.
async fn reopen(k: &Kit, session: &str) {
    sqlx::query("UPDATE store.fake_sessions SET state = 'open' WHERE id = $1")
        .bind(session)
        .execute(&k.pool)
        .await
        .unwrap();
}

async fn state_at_fake(k: &Kit, session: &str) -> String {
    sqlx::query_scalar("SELECT state FROM store.fake_sessions WHERE id = $1")
        .bind(session)
        .fetch_one(&k.pool)
        .await
        .unwrap()
}

async fn expiry_jobs(k: &Kit, p: &Placed) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT ref FROM store.payment_jobs WHERE order_id = $1 AND kind = 'expire_checkout' ORDER BY ref",
    )
    .bind(&p.id)
    .fetch_all(&k.pool)
    .await
    .unwrap()
}

/// An order whose card session was changed to BLIK: the closed session and the open one.
async fn changed(k: &Kit) -> (Placed, CheckoutSession, CheckoutSession) {
    let p = k.placed().await;
    let first = k.press(&p, Some("card")).await.unwrap();
    let second = k.press(&p, Some("blik")).await.unwrap();
    k.watched.taken();
    (p, first, second)
}

#[tokio::test(flavor = "multi_thread")]
async fn another_method_replaces_a_session_the_provider_called_expired() {
    let Some(k) = Kit::switched_on().await else { return };
    for before in [Some("card"), None] {
        let p = k.placed().await;
        let first = k.press(&p, before).await.unwrap();
        k.watched.taken();
        assert_eq!(k.press(&p, before).await.unwrap(), first);
        assert_eq!(k.watched.taken(), NO_CALL, "the same method asks nothing");

        let second = k.press(&p, Some("blik")).await.unwrap();
        assert_eq!(k.watched.taken(), CHANGE_TO_BLIK);
        assert_eq!(second.method, some("blik"));
        let before = before.map(str::to_owned);
        assert_eq!(
            k.at_fake(&p).await,
            [
                ("expired".to_owned(), before.clone()),
                ("open".to_owned(), some("blik"))
            ]
        );
        assert_eq!(
            k.kept(&p).await,
            [(id(&first), before), (id(&second), some("blik"))],
            "the replaced session stays known"
        );
        assert_eq!(k.rows("payment_session_closings").await, 0);
        assert_eq!(k.press(&p, None).await.unwrap(), second);
        assert_eq!(k.watched.taken(), NO_CALL);
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_session_stays_and_its_late_expiry_is_found_by_the_next_call() {
    let Some(k) = Kit::switched_on().await else { return };
    for next in [None, Some("card"), Some("blik")] {
        let p = k.placed().await;
        let first = k.press(&p, Some("card")).await.unwrap();
        k.watched.refuses_expiry.store(true, Ordering::SeqCst);
        refused_with(&k, &p, Some("blik"), METHOD_CHANGE_STILL_OPEN).await;
        k.watched.taken();
        assert_eq!(
            k.rows("payment_session_closings").await,
            1,
            "the mark outlives the answer"
        );

        for same in [None, Some("card")] {
            assert_eq!(k.press(&p, same).await.unwrap(), first);
            assert_eq!(k.watched.taken(), ["session state"]);
        }
        refused_with(&k, &p, Some("blik"), METHOD_CHANGE_STILL_OPEN).await;
        assert_eq!(
            k.watched.taken(),
            ["session state", "expire", "session state"],
            "another method starts again"
        );
        assert_eq!(state_at_fake(&k, &id(&first)).await, "open");

        k.watched.refuses_expiry.store(false, Ordering::SeqCst);
        k.fake.expire_checkout(&id(&first)).await.unwrap();
        let second = k.press(&p, next).await.unwrap();
        assert_ne!(id(&second), id(&first), "never a dead page");
        assert_eq!(second.method.as_deref(), next);
        assert_eq!(k.watched.taken().len(), 2, "the state and the new session");
        assert_eq!(state_at_fake(&k, &id(&second)).await, "open");
        assert_eq!(k.rows("payment_session_closings").await, 0);
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_paid_while_it_is_changed_stays_the_order_s() {
    let Some(k) = Kit::switched_on().await else { return };
    let p = k.placed().await;
    let first = k.press(&p, Some("card")).await.unwrap();
    let barrier = k.watched.hold("expire");
    let press = spawned(&k, &p, Some("blik"));
    k.watched.reached().await;
    let hook = k.pay(&first).await;
    barrier.wait().await;
    let e = press.await.unwrap().unwrap_err();
    assert!(e.msg.starts_with(METHOD_CHANGE_PAID), "{}", e.msg);
    for method in [None, Some("card"), Some("blik")] {
        refused_with(&k, &p, method, METHOD_CHANGE_PAID).await;
    }
    assert_eq!(k.at_fake(&p).await, [("paid".to_owned(), some("card"))]);
    k.deliver(&hook).await;
    let paid = k.order(&p).await;
    assert_eq!((paid.state, paid.paid_method), (OrderState::Paid, some("card")));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_the_provider_does_not_know_is_never_replaced() {
    let Some(k) = Kit::switched_on().await else { return };
    let p = k.placed().await;
    let first = k.press(&p, Some("card")).await.unwrap();
    let belongs_to = |order_id: String| {
        sqlx::query("UPDATE store.fake_sessions SET order_id = $2, state = 'open' WHERE id = $1")
            .bind(id(&first))
            .bind(order_id)
            .execute(&k.pool)
    };
    belongs_to("another".into()).await.unwrap();
    for method in [Some("blik"), None, Some("card"), Some("blik")] {
        refused_with(&k, &p, method, METHOD_CHANGE_NO_ANSWER).await;
    }
    assert!(!k.watched.taken().contains(&"create Some(Blik)".to_owned()));
    assert_eq!(k.kept(&p).await, [(id(&first), some("card"))]);

    belongs_to(p.id.clone()).await.unwrap();
    assert_eq!(k.press(&p, None).await.unwrap(), first, "it is the order's still");
    assert_eq!(k.press(&p, Some("blik")).await.unwrap().method, some("blik"));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_crash_at_any_point_the_next_call_gets_a_live_session() {
    let Some(k) = Kit::switched_on().await else { return };
    for method in [None, Some("card"), Some("blik")] {
        // After the mark: the session was not closed.
        let p = k.placed().await;
        let first = k.press(&p, Some("card")).await.unwrap();
        crashed_before(&k, &p, Some("blik"), "expire").await;
        let next = k.press(&p, method).await.unwrap();
        if method == Some("blik") {
            assert_ne!(id(&next), id(&first));
            assert_eq!(k.watched.taken()[..1], ["session state"], "the state comes first");
        } else {
            assert_eq!(next, first);
            assert_eq!(k.watched.taken(), ["session state"]);
        }
        assert_eq!(state_at_fake(&k, &id(&next)).await, "open");

        // After the expiry, before the replacement; and after the replacement, before a new session.
        for call in ["session state", "create Some(Blik)"] {
            let p = k.placed().await;
            let first = k.press(&p, Some("card")).await.unwrap();
            crashed_before(&k, &p, Some("blik"), call).await;
            assert_eq!(state_at_fake(&k, &id(&first)).await, "expired");
            let next = k.press(&p, method).await.unwrap();
            assert_ne!(id(&next), id(&first), "{call}");
            assert_eq!(next.method.as_deref(), method);
            assert_eq!(state_at_fake(&k, &id(&next)).await, "open");
            assert_eq!(k.kept(&p).await[0], (id(&first), some("card")));
            k.watched.taken();
        }
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_changes_at_once_one_session_is_recorded() {
    let Some(k) = Kit::switched_on().await else { return };
    for _ in 0..5 {
        let p = k.placed().await;
        k.press(&p, None).await.unwrap();
        let barrier = k.watched.hold("session state");
        let card = spawned(&k, &p, Some("card"));
        k.watched.reached().await;
        // The first waits between its expiry and its answer, so both change the same session.
        let blik = spawned(&k, &p, Some("blik"));
        barrier.wait().await;
        let answers = [("card", card.await.unwrap()), ("blik", blik.await.unwrap())];
        let held = k.press(&p, None).await.unwrap();
        for (asked, answer) in &answers {
            match answer {
                Ok(session) => assert_eq!(session.method.as_deref(), Some(*asked)),
                Err(e) => {
                    assert_eq!(e.status, Status::Conflict);
                    assert!(!e.msg.contains("http"), "{}", e.msg);
                }
            }
        }
        assert!(answers
            .iter()
            .any(|(_, a)| a.as_ref().is_ok_and(|s| s.redirect_url == held.redirect_url)));
        k.svc().drain_payment_jobs(10).await.unwrap();
        let mut open = k.at_fake(&p).await;
        open.retain(|(state, _)| state == "open");
        assert_eq!(open, [("open".to_owned(), held.method.clone())]);
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_overtaken_by_another_call_leaves_that_call_s_session_alone() {
    let Some(k) = Kit::switched_on().await else { return };
    let p = k.placed().await;
    k.press(&p, None).await.unwrap();
    let barrier = k.watched.hold("session state");
    let slow = spawned(&k, &p, Some("blik"));
    k.watched.reached().await;
    let fast = k.press(&p, Some("card")).await.unwrap();
    barrier.wait().await;
    let e = slow.await.unwrap().unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    assert!(!e.msg.contains("http"), "{}", e.msg);
    assert_eq!(state_at_fake(&k, &id(&fast)).await, "open");
    assert_eq!(k.press(&p, None).await.unwrap(), fast);
    k.close().await;
}

/// An order whose session is being opened, and the id of the one an unanswered call opened at the provider.
async fn unanswered(k: &Kit, method: Option<Method>) -> (Placed, String) {
    let p = k.placed().await;
    sqlx::query("INSERT INTO store.payment_sessions (order_id, provider) VALUES ($1, 'fake')")
        .bind(&p.id)
        .execute(&k.pool)
        .await
        .unwrap();
    let o = k.order(&p).await;
    let lost = CheckoutOrder {
        order_id: p.id.clone(),
        currency: o.currency,
        amount: o.total,
        return_url: None,
        method,
    };
    let until = SystemTime::now() + Duration::from_secs(600);
    let made = k.fake.create_checkout(&lost, until).await.unwrap();
    (p, made.session_id)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_loser_of_two_methods_never_keeps_a_session_whose_expiry_is_queued() {
    let Some(k) = Kit::switched_on().await else { return };
    for named in [true, false] {
        let p = k.placed().await;
        *k.watched.meet.lock().unwrap() = Some(Arc::new(Barrier::new(2)));
        let (card, blik) = tokio::join!(k.press(&p, Some("card")), k.press(&p, Some("blik")));
        *k.watched.meet.lock().unwrap() = None;
        assert_ne!(card.is_ok(), blik.is_ok());
        let loser = if card.is_ok() { "blik" } else { "card" };
        let queued = expiry_jobs(&k, &p).await;
        assert_eq!(queued.len(), 1);

        let again = k.press(&p, Some(loser)).await.unwrap();
        assert_eq!([id(&again)], queued[..], "the provider answers its open session");
        assert_eq!(k.press(&p, None).await.unwrap(), again, "open so far");
        k.svc().drain_payment_jobs(10).await.unwrap();
        assert_eq!(state_at_fake(&k, &id(&again)).await, "expired");
        let next = k.press(&p, named.then_some(loser)).await.unwrap();
        assert_eq!(state_at_fake(&k, &id(&next)).await, "open");
        assert_eq!(k.rows("payment_session_closings").await, 0);
        k.watched.taken();
        assert_eq!(k.press(&p, None).await.unwrap(), next);
        assert_eq!(k.watched.taken(), NO_CALL);
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_press_that_records_a_replaced_session_leaves_no_dead_page() {
    let Some(k) = Kit::switched_on().await else { return };
    for method in [Some("card"), None] {
        let p = k.placed().await;
        let meet = Arc::new(Barrier::new(2));
        *k.watched.meet.lock().unwrap() = Some(meet.clone());
        let slow = spawned(&k, &p, method);
        while k.at_fake(&p).await.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        *k.watched.meet.lock().unwrap() = None;
        let first = k.press(&p, method).await.unwrap();

        let barrier = k.watched.hold("create Some(Blik)");
        let change = spawned(&k, &p, Some("blik"));
        k.watched.reached().await;
        meet.wait().await;
        assert_eq!(slow.await.unwrap().unwrap().redirect_url, first.redirect_url);
        barrier.wait().await;
        assert_eq!(change.await.unwrap().unwrap_err().status, Status::Conflict);
        assert_eq!(state_at_fake(&k, &id(&first)).await, "expired");

        let next = k.press(&p, Some("blik")).await.unwrap();
        k.svc().drain_payment_jobs(10).await.unwrap();
        let last = k.press(&p, None).await.unwrap();
        assert_ne!(id(&last), id(&first));
        assert_eq!(state_at_fake(&k, &id(&last)).await, "open", "after {}", id(&next));
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listing_of_lost_sessions_never_expires_the_one_recorded_meanwhile() {
    let Some(k) = Kit::switched_on().await else { return };
    // The job first, then the record.
    let (p, session) = unanswered(&k, Some(Method::Card)).await;
    let taken_over = "INSERT INTO store.session_takeovers (order_id, provider, attempts, next_attempt_at) \
                      VALUES ($1, 'fake', 7, now())";
    sqlx::query(taken_over).bind(&p.id).execute(&k.pool).await.unwrap();
    assert_eq!(k.svc().drain_takeovers(1).await.unwrap(), 1);
    assert_eq!(expiry_jobs(&k, &p).await, std::slice::from_ref(&session));
    assert_eq!(id(&k.press(&p, Some("card")).await.unwrap()), session);
    k.svc().drain_payment_jobs(10).await.unwrap();
    let next = k.press(&p, None).await.unwrap();
    assert_ne!(id(&next), session);
    assert_eq!(state_at_fake(&k, &id(&next)).await, "open");

    // The record commits while the listing waits to queue the jobs.
    let (p, session) = unanswered(&k, Some(Method::Card)).await;
    sqlx::query("DELETE FROM store.session_takeovers")
        .execute(&k.pool)
        .await
        .unwrap();
    sqlx::query(taken_over).bind(&p.id).execute(&k.pool).await.unwrap();
    let mut tx = k.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM store.orders WHERE id = $1 FOR UPDATE")
        .bind(&p.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE store.payment_sessions SET session_id = $2, redirect_url = 'http://x' WHERE order_id = $1")
        .bind(&p.id)
        .bind(&session)
        .execute(&mut *tx)
        .await
        .unwrap();
    let svc = k.svc().clone();
    let listing = tokio::spawn(async move { svc.drain_takeovers(1).await });
    let waiting = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                    WHERE datname = current_database() AND wait_event_type = 'Lock')";
    while !sqlx::query_scalar::<_, bool>(waiting).fetch_one(&k.pool).await.unwrap() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tx.commit().await.unwrap();
    assert_eq!(listing.await.unwrap().unwrap(), 1);
    assert_eq!(expiry_jobs(&k, &p).await, [""; 0]);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_switch_never_on_a_queued_session_is_recorded_without_a_mark() {
    let Some(k) = Kit::new().await else { return };
    let (p, session) = unanswered(&k, None).await;
    sqlx::query(
        "INSERT INTO store.payment_jobs (kind, order_id, provider, ref) VALUES ('expire_checkout', $1, 'fake', $2)",
    )
    .bind(&p.id)
    .bind(&session)
    .execute(&k.pool)
    .await
    .unwrap();
    assert_eq!(id(&k.press(&p, None).await.unwrap()), session);
    assert_eq!(k.rows("payment_session_closings").await, 0);
    k.watched.taken();
    k.press(&p, None).await.unwrap();
    assert_eq!(k.watched.taken(), NO_CALL);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spent_session_is_replaced_before_its_mark_is_looked_at() {
    let Some(k) = Kit::switched_on().await else { return };
    for marked in [false, true] {
        let p = k.placed().await;
        let first = k.press(&p, None).await.unwrap();
        if marked {
            crashed_before(&k, &p, Some("card"), "expire").await;
        }
        sqlx::query("UPDATE store.fake_sessions SET amount = amount + 1 WHERE order_id = $1")
            .bind(&p.id)
            .execute(&k.pool)
            .await
            .unwrap();
        k.deliver(&k.pay(&first).await).await;
        k.watched.taken();
        let second = k.press(&p, Some("blik")).await.unwrap();
        assert_eq!(k.watched.taken(), ["session status", "create Some(Blik)"], "{marked}");
        assert_eq!(
            k.kept(&p).await,
            [(id(&second), some("blik"))],
            "a spent one gets no row"
        );
        assert_eq!(k.rows("payment_session_closings").await, 0);
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_meets_the_sweep_or_the_payment_check_opens_nothing() {
    let Some(k) = Kit::switched_on().await else { return };
    let swept = k.placed().await;
    let first = k.press(&swept, Some("card")).await.unwrap();
    let barrier = k.watched.hold("expire");
    let press = spawned(&k, &swept, Some("blik"));
    k.watched.reached().await;
    sqlx::query("UPDATE store.orders SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(&swept.id)
        .execute(&k.pool)
        .await
        .unwrap();
    let mut conn = k.pool.acquire().await.unwrap();
    assert_eq!(cancel_expired_on(&mut conn, 10).await.unwrap(), 1);
    drop(conn);
    barrier.wait().await;
    assert_eq!(press.await.unwrap().unwrap_err().status, Status::Conflict);
    assert_eq!(expiry_jobs(&k, &swept).await, [id(&first)]);
    k.svc().drain_payment_jobs(10).await.unwrap();
    assert_eq!(k.at_fake(&swept).await, [("expired".to_owned(), some("card"))]);
    assert_eq!(k.order(&swept).await.state, OrderState::Cancelled);

    let checked = k.placed().await;
    let first = k.press(&checked, Some("card")).await.unwrap();
    let barrier = k.watched.hold("expire");
    let press = spawned(&k, &checked, Some("blik"));
    k.watched.reached().await;
    k.pay(&first).await;
    k.check_payments().await;
    barrier.wait().await;
    assert_eq!(press.await.unwrap().unwrap_err().status, Status::Conflict);
    assert_eq!(k.at_fake(&checked).await, [("paid".to_owned(), some("card"))]);
    assert_eq!(k.order(&checked).await.state, OrderState::Paid);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paid_order_expires_its_other_known_sessions_when_the_payment_names_its_own() {
    let Some(k) = Kit::switched_on().await else { return };
    for told_by in ["webhook", "check", "expiry job"] {
        let (p, first, second) = changed(&k).await;
        reopen(&k, &id(&first)).await;
        let hook = k.pay(&second).await;
        match told_by {
            "webhook" => k.deliver(&hook).await,
            "check" => k.check_payments().await,
            _ => {
                k.svc().cancel_order(p.who.clone(), p.id.clone()).await.unwrap();
            }
        }
        k.svc().drain_payment_jobs(10).await.unwrap();
        assert_eq!(k.order(&p).await.state, OrderState::Paid, "{told_by}");
        assert_eq!(state_at_fake(&k, &id(&first)).await, "expired", "{told_by}");
        assert_eq!(state_at_fake(&k, &id(&second)).await, "paid", "{told_by}");
    }

    // The closed session is paid after all; the open one has no method and is known all the same.
    let p = k.placed().await;
    let first = k.press(&p, Some("card")).await.unwrap();
    crashed_before(&k, &p, Some("blik"), "session state").await;
    let second = k.press(&p, None).await.unwrap();
    assert_eq!(k.kept(&p).await[1], (id(&second), None));
    reopen(&k, &id(&first)).await;
    k.deliver(&k.pay(&first).await).await;
    assert_eq!(expiry_jobs(&k, &p).await, [id(&second)]);

    let (p, _, _) = changed(&k).await;
    let nameless = payment(&k.order(&p).await);
    assert_eq!(nameless.session_id, None);
    assert_eq!(k.svc().mark_paid(nameless).await.unwrap(), PaidOutcome::Paid);
    assert_eq!(
        expiry_jobs(&k, &p).await,
        [""; 0],
        "without the id nothing more is expired"
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_payment_after_a_change_is_a_mismatch() {
    let Some(k) = Kit::switched_on().await else { return };
    let (p, first, second) = changed(&k).await;
    reopen(&k, &id(&first)).await;
    let hooks = [k.pay(&second).await, k.pay(&first).await];
    for hook in &hooks {
        k.deliver(hook).await;
    }
    k.svc().drain_payment_jobs(10).await.unwrap();
    let paid = k.order(&p).await;
    assert_eq!((paid.state, &paid.paid_method), (OrderState::Paid, &some("blik")));
    assert_eq!(paid.mismatched_payments.len(), 1);
    assert!(reasons(&paid).contains(&AttentionReason::PaymentMismatch));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_switch_off_again_no_session_is_changed() {
    let Some(k) = Kit::switched_on().await else { return };
    let p = k.placed().await;
    let first = k.press(&p, Some("card")).await.unwrap();
    k.svc().save_method_choice(FAKE, 1, false, "tester").await.unwrap();
    k.watched.taken();
    assert_eq!(k.press(&p, Some("blik")).await.unwrap_err().status, Status::Conflict);
    assert_eq!(k.press(&p, None).await.unwrap(), first);
    assert_eq!(k.watched.taken(), NO_CALL);
    assert_eq!(k.rows("payment_session_closings").await, 0);
    k.close().await;
}
