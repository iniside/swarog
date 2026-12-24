use opsapi::Status;
use sqlx::PgPool;
use storeapi::DELIVERY_KIND_LOCKER;
use testdb::test_pool;

use crate::delivery::tests::{forget, listed, settings};
use crate::delivery::{Kind, MethodSaved, MethodSettings};
use crate::order_delivery::tests::{request, shop, Shop, PRICE, UNIT};
use crate::order_tests::{cleanup, line, order, user};
use crate::tests::{unique, DB_LOCK};

const LOCKER: Option<&str> = Some(DELIVERY_KIND_LOCKER);

async fn add(s: &Shop, key: &str, kind: Kind) -> MethodSaved {
    let settings = settings(PRICE);
    let saved = s.svc().add_delivery_method(key, kind, &settings, "tester").await;
    saved.unwrap()
}

async fn locker(s: &Shop) -> String {
    let key = unique("t-");
    assert_eq!(add(s, &key, Kind::Locker).await, MethodSaved::Saved);
    key
}

async fn kind_listed(s: &Shop, key: &str) -> Option<String> {
    let found = listed(s.svc()).await.into_iter().find(|m| m.key == key);
    found.expect("the method is listed").kind
}

async fn kept(pool: &PgPool, key: &str) -> Option<String> {
    sqlx::query_scalar("SELECT kind FROM store.delivery_method_kinds WHERE method_key = $1")
        .bind(key)
        .fetch_optional(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_method_has_the_kind_it_was_made_with_and_one_without_a_row_is_a_courier() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    // The function an older store calls knows no kind.
    let older = unique("t-");
    sqlx::query("SELECT store.save_delivery_method($1, NULL, 'a', 'a', 0, 'XTS', NULL, 1, NULL, true, 'older', 50)")
        .bind(&older)
        .execute(&pool)
        .await
        .unwrap();
    let courier = unique("t-");
    assert_eq!(add(&s, &courier, Kind::Courier).await, MethodSaved::Saved);
    for key in [&older, &courier] {
        assert_eq!(kind_listed(&s, key).await, None, "{key}");
        assert_eq!(kept(&pool, key).await, None, "{key}");
    }

    let locker = locker(&s).await;
    assert_eq!(kind_listed(&s, &locker).await.as_deref(), LOCKER);
    assert_eq!(add(&s, &courier, Kind::Locker).await, MethodSaved::Taken);
    assert_eq!(kind_listed(&s, &courier).await, None, "a refused key keeps its kind");
    s.save(&locker, Some(1), &settings(PRICE + 1)).await;
    s.save(&courier, Some(1), &settings(PRICE + 1)).await;
    assert_eq!(kind_listed(&s, &locker).await.as_deref(), LOCKER, "after an edit");
    assert_eq!(kind_listed(&s, &courier).await, None, "after an edit");
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_keeps_the_kind_its_method_had() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let locker = locker(&s).await;
    let who = user();
    let r = request(&s.product, 1, Some(&locker), Some(UNIT + PRICE));
    let made = s.svc().checkout(who.clone(), r.clone()).await.unwrap();
    assert_eq!(made.delivery.as_ref().unwrap().kind.as_deref(), LOCKER);

    let off = MethodSettings {
        active: false,
        ..settings(PRICE)
    };
    s.save(&locker, Some(1), &off).await;
    assert_eq!(s.svc().checkout(who, r).await.unwrap(), made, "a repeat");
    forget(&pool).await;
    assert_eq!(order(s.svc(), &made.id).await, made, "without its method");

    let courier = unique("t-");
    s.save(&courier, None, &settings(PRICE)).await;
    let r = request(&s.product, 1, Some(&courier), None);
    let by_courier = s.svc().checkout(user(), r).await.unwrap();
    assert_eq!(by_courier.delivery.unwrap().kind, None);

    // An order of an older store has its delivery and no row of a kind.
    sqlx::query("DELETE FROM store.order_delivery_kinds WHERE order_id = $1")
        .bind(&made.id)
        .execute(&pool)
        .await
        .unwrap();
    let before = order(s.svc(), &made.id).await.delivery.unwrap();
    assert_eq!((before.key.as_str(), before.kind), (locker.as_str(), None));
    for id in [&made.id, &by_courier.id] {
        cleanup(&pool, id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locker_costs_a_cart_and_an_order_what_a_courier_does() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let locker = locker(&s).await;
    for (quantity, delivery) in [(3, PRICE), (4, 0)] {
        let quote = |key: &str| {
            let lines = vec![line(&s.product, quantity)];
            s.svc().quote_cart(lines, None, Some(key.to_owned()))
        };
        let quoted = quote(&locker).await.unwrap();
        assert_eq!(quoted, quote(&s.courier).await.unwrap());
        assert_eq!(quoted.delivery, Some(delivery), "{quantity}");
        let r = request(&s.product, quantity, Some(&locker), Some(quoted.total));
        let made = s.svc().checkout(user(), r).await.unwrap();
        assert_eq!(made.delivery.unwrap().price, delivery);
        s.svc()
            .cancel_order(opsapi::Identity::user(made.user_id), made.id.clone())
            .await
            .unwrap();
        cleanup(&pool, &made.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kind_this_version_does_not_know_is_never_a_courier() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let r = request(&s.product, 1, Some(&s.courier), None);
    let made = s.svc().checkout(user(), r).await.unwrap();
    sqlx::query("INSERT INTO store.order_delivery_kinds (order_id, kind) VALUES ($1, 'drone')")
        .bind(&made.id)
        .execute(&pool)
        .await
        .unwrap();
    let read = order(s.svc(), &made.id).await.delivery.unwrap();
    assert_eq!(read.kind.as_deref(), Some("drone"), "an order tells the word as it is");

    sqlx::query("INSERT INTO store.delivery_method_kinds (method_key, kind) VALUES ($1, 'drone')")
        .bind(&s.courier)
        .execute(&pool)
        .await
        .unwrap();
    assert!(listed(s.svc()).await.is_empty(), "the method is not offered");
    let r = request(&s.product, 1, Some(&s.courier), None);
    let e = s.svc().checkout(user(), r).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict, "nor taken: {}", e.msg);
    cleanup(&pool, &made.id).await;
    forget(&pool).await;
}
