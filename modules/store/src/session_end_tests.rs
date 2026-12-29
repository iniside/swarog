use std::sync::atomic::Ordering;

use opsapi::{Error, Status};
use storeapi::{CheckoutSession, OrderState, METHOD_CHANGE_PAID, METHOD_CHANGE_STILL_OPEN};

use crate::payment_methods::tests::{watch, Kit, Placed, PLAIN};
use crate::payment_tests::session_id;
use crate::{FakeAction, FAKE};

const NO_CALL: [&str; 0] = [];

fn id(session: &CheckoutSession) -> String {
    session_id(&session.redirect_url)
}

async fn run(k: &Kit, sql: &'static str, p: &Placed) {
    sqlx::query(sql).bind(&p.id).execute(&k.pool).await.unwrap();
}

/// An order with three days to pay.
async fn long_order(k: &Kit) -> Placed {
    let p = k.placed().await;
    run(
        k,
        "UPDATE store.orders SET expires_at = now() + interval '3 days' WHERE id = $1",
        &p,
    )
    .await;
    p
}

/// A day passes for the order and its session, in the store and at the provider.
async fn a_day_passes(k: &Kit, p: &Placed) {
    run(
        k,
        "UPDATE store.orders SET expires_at = expires_at - interval '1 day' WHERE id = $1",
        p,
    )
    .await;
    run(
        k,
        "UPDATE store.payment_session_ends SET ends_at = ends_at - interval '1 day' WHERE order_id = $1",
        p,
    )
    .await;
    run(
        k,
        "UPDATE store.fake_sessions SET expires_at = expires_at - interval '1 day' WHERE order_id = $1",
        p,
    )
    .await;
}

async fn press_at(k: &Kit, p: &Placed, provider: &str) -> Result<CheckoutSession, Error> {
    k.svc()
        .begin_payment(p.who.clone(), p.id.clone(), provider.into(), None, None)
        .await
}

/// Seconds from now to the end of the newest session, by the store and by the provider, and to the end of the order.
async fn ends(k: &Kit, p: &Placed) -> (f64, f64, f64) {
    sqlx::query_as(
        "SELECT extract(epoch FROM e.ends_at - now())::float8, \
                (SELECT extract(epoch FROM f.expires_at - now())::float8 FROM store.fake_sessions f \
                  WHERE f.order_id = o.id ORDER BY f.created_at DESC LIMIT 1), \
                extract(epoch FROM o.expires_at - now())::float8 \
           FROM store.orders o JOIN store.payment_session_ends e ON e.order_id = o.id WHERE o.id = $1",
    )
    .bind(&p.id)
    .fetch_one(&k.pool)
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_of_an_ordinary_order_ends_with_it() {
    let Some(k) = Kit::new().await else { return };
    // The second as an older store left it: without the end of its session.
    for older in [false, true] {
        let p = k.placed().await;
        let first = k.press(&p, None).await.unwrap();
        let (of_store, at_fake, of_order) = ends(&k, &p).await;
        assert_eq!(of_store, of_order);
        assert!(
            (of_store - at_fake).abs() < 0.01 && (2_080.0..=2_100.0).contains(&of_store),
            "{of_store}"
        );
        assert_eq!(k.order(&p).await.payable_until.as_ref(), Some(&first.expires_at));
        if older {
            run(&k, "DELETE FROM store.payment_session_ends WHERE order_id = $1", &p).await;
        } else {
            for sql in [
                "UPDATE store.orders SET expires_at = expires_at - interval '34 minutes' WHERE id = $1",
                "UPDATE store.payment_session_ends SET ends_at = ends_at - interval '34 minutes' WHERE order_id = $1",
            ] {
                run(&k, sql, &p).await;
            }
        }
        k.watched.taken();
        assert_eq!(id(&k.press(&p, None).await.unwrap()), id(&first));
        assert_eq!(
            k.watched.taken(),
            NO_CALL,
            "an open session is given out without a question"
        );
        a_day_passes(&k, &p).await;
        assert_eq!(k.press(&p, None).await.unwrap_err().status, Status::Conflict);
        assert_eq!(k.watched.taken(), NO_CALL, "an ended order opens nothing");
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_ends_after_23_hours_and_is_replaced_while_the_order_is_open() {
    let Some(k) = Kit::new().await else { return };
    let p = long_order(&k).await;
    let first = k.press(&p, None).await.unwrap();
    let (of_store, at_fake, of_order) = ends(&k, &p).await;
    assert!(
        (of_store - at_fake).abs() < 0.01 && (82_780.0..=82_800.0).contains(&of_store),
        "{of_store}"
    );
    assert!(of_order > 259_000.0, "the order keeps its three days");
    k.watched.taken();
    assert_eq!(k.press(&p, None).await.unwrap(), first);
    assert_eq!(k.watched.taken(), NO_CALL);

    a_day_passes(&k, &p).await;
    let second = k.press(&p, None).await.unwrap();
    assert_ne!(id(&second), id(&first));
    assert_eq!(k.watched.taken(), ["expire", "session state", "create None"]);
    assert_eq!(k.press(&p, None).await.unwrap(), second);
    let (of_store, ..) = ends(&k, &p).await;
    assert!((82_780.0..=82_800.0).contains(&of_store), "{of_store}");
    let page = k.fake.hosted_page(&id(&first), FakeAction::Pay).await;
    assert!(page.is_err(), "the replaced session takes no payment");
    let known: Vec<String> = k.kept(&p).await.into_iter().map(|(session, _)| session).collect();
    assert_eq!(known, [id(&first), id(&second)]);

    // The last day is shorter than a session.
    a_day_passes(&k, &p).await;
    let later = "UPDATE store.orders SET expires_at = expires_at - interval '2 hours' WHERE id = $1";
    run(&k, later, &p).await;
    let third = k.press(&p, None).await.unwrap();
    assert_eq!(k.order(&p).await.payable_until.as_ref(), Some(&third.expires_at));
    k.deliver(&k.pay(&third).await).await;
    assert_eq!(k.order(&p).await.state, OrderState::Paid);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_provider_s_word_replaces_an_ended_session() {
    let Some(k) = Kit::new().await else { return };
    let ended = "UPDATE store.payment_session_ends SET ends_at = now() - interval '1 second' WHERE order_id = $1";
    let refused_with = async |p: &Placed, word: &str| {
        let e = k.press(p, None).await.unwrap_err();
        assert_eq!(e.status, Status::Conflict);
        assert!(e.msg.starts_with(word), "{}", e.msg);
    };

    let p = long_order(&k).await;
    let first = k.press(&p, None).await.unwrap();
    run(&k, ended, &p).await;
    k.watched.refuses_expiry.store(true, Ordering::SeqCst);
    for _ in 0..2 {
        refused_with(&p, METHOD_CHANGE_STILL_OPEN).await;
    }
    k.watched.refuses_expiry.store(false, Ordering::SeqCst);
    let second = k.press(&p, None).await.unwrap();
    assert_ne!(id(&second), id(&first));

    // The provider breaks its word: the replaced session is paid after all, and pays the order as any late payment.
    run(
        &k,
        "UPDATE store.fake_sessions SET state = 'open' WHERE order_id = $1",
        &p,
    )
    .await;
    k.deliver(&k.pay(&first).await).await;
    assert_eq!(k.order(&p).await.state, OrderState::Paid);
    k.svc().drain_payment_jobs(10).await.unwrap();
    let page = k.fake.hosted_page(&id(&second), FakeAction::Pay).await;
    assert!(page.is_err(), "the other session is closed");

    // Paid before it ended, and the webhook was lost.
    let p = long_order(&k).await;
    let paid = k.press(&p, None).await.unwrap();
    k.pay(&paid).await;
    run(&k, ended, &p).await;
    refused_with(&p, METHOD_CHANGE_PAID).await;
    k.check_payments().await;
    assert_eq!(k.order(&p).await.state, OrderState::Paid);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ended_session_leaves_the_choice_of_the_provider_free() {
    let Some(k) = Kit::new().await else { return };
    let plain = watch(k.svc(), &k.fake, PLAIN);
    let p = long_order(&k).await;
    let first = press_at(&k, &p, FAKE).await.unwrap();
    assert_eq!(press_at(&k, &p, PLAIN).await.unwrap_err().status, Status::Conflict);
    a_day_passes(&k, &p).await;
    k.watched.taken();
    let second = press_at(&k, &p, PLAIN).await.unwrap();
    assert_eq!((second.provider.as_str(), id(&second) == id(&first)), (PLAIN, false));
    assert_eq!(
        k.watched.taken(),
        ["expire", "session state"],
        "its own provider is asked"
    );
    assert_eq!(plain.taken(), ["create None"]);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_ends_at_least_a_second_after_the_replaced_one() {
    let Some(k) = Kit::switched_on().await else { return };
    for of_order in ["1 hour", "3 days"] {
        let p = k.placed().await;
        let long = format!("UPDATE store.orders SET expires_at = now() + interval '{of_order}' WHERE id = $1");
        sqlx::query(sqlx::AssertSqlSafe(long))
            .bind(&p.id)
            .execute(&k.pool)
            .await
            .unwrap();
        let mut last = 0.0;
        for method in ["card", "blik", "card"] {
            k.press(&p, Some(method)).await.unwrap();
            let end: f64 = sqlx::query_scalar(
                "SELECT extract(epoch FROM ends_at)::float8 FROM store.payment_session_ends WHERE order_id = $1",
            )
            .bind(&p.id)
            .fetch_one(&k.pool)
            .await
            .unwrap();
            assert!(end >= last + 1.0, "{of_order}: {end} after {last}");
            last = end;
        }
    }
    k.close().await;
}
