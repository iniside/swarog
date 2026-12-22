use storeapi::{LocalText, Order, OrderDelivery};
use testdb::test_pool;

use crate::delivery::tests::{forget, settings};
use crate::delivery::MethodSettings;
use crate::order_delivery::tests::{request, shop, PRICE, UNIT};
use crate::order_tests::{cleanup, payment, user};
use crate::tests::DB_LOCK;
use crate::PaidOutcome;

fn breakdown(o: &Order) -> (Option<i64>, Option<i64>, i64) {
    (o.lines_total, o.delivery.as_ref().map(|d| d.price), o.total)
}

#[tokio::test(flavor = "multi_thread")]
async fn each_listed_order_carries_its_own_number_breakdown_and_time_limit() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let delivered = request(&s.product, 3, Some(&s.courier), None);
    let delivered = s.svc().checkout(who.clone(), delivered).await.unwrap();
    let off = MethodSettings {
        active: false,
        ..settings(PRICE)
    };
    s.save(&s.courier, Some(1), &off).await;
    let bare = s
        .svc()
        .checkout(who.clone(), request(&s.product, 1, None, None))
        .await
        .unwrap();

    assert_eq!(breakdown(&delivered), (Some(3 * UNIT), Some(PRICE), 3 * UNIT + PRICE));
    assert_eq!(breakdown(&bare), (Some(UNIT), None, UNIT));
    assert_eq!(
        delivered.delivery,
        Some(OrderDelivery {
            key: s.courier.clone(),
            names: LocalText {
                pl: Some("Kurier".into()),
                en: Some("Courier".into()),
            },
            price: PRICE,
        })
    );
    assert_ne!(delivered.number, bare.number);
    let expires: String = sqlx::query_scalar(
        "SELECT to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') \
           FROM store.orders WHERE id = $1",
    )
    .bind(&bare.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(bare.payable_until, Some(expires));

    let mine = s.svc().my_orders(who.clone(), String::new(), 0).await.unwrap();
    assert_eq!(mine.items, [bare.clone(), delivered.clone()]);
    assert_eq!(s.svc().get_my_order(who, bare.id.clone()).await.unwrap(), bare);
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_an_order_that_can_still_be_paid_says_until_when() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let paid = s
        .svc()
        .checkout(user(), request(&s.product, 1, Some(&s.courier), None))
        .await
        .unwrap();
    let lapsed = s
        .svc()
        .checkout(user(), request(&s.product, 1, Some(&s.courier), None))
        .await
        .unwrap();
    assert!(paid.payable_until.is_some() && lapsed.payable_until.is_some());

    assert_eq!(s.svc().mark_paid(payment(&paid)).await.unwrap(), PaidOutcome::Paid);
    // Past its time and not yet swept: still pending, no longer payable.
    sqlx::query("UPDATE store.orders SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(&lapsed.id)
        .execute(&pool)
        .await
        .unwrap();
    for id in [&paid.id, &lapsed.id] {
        let o = s.svc().load_order(id).await.unwrap().unwrap();
        assert_eq!(o.payable_until, None, "{:?}", o.state);
    }
    cleanup(&pool, &paid.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_made_before_the_numbers_is_read_without_one() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let o = s
        .svc()
        .checkout(who.clone(), request(&s.product, 1, Some(&s.courier), None))
        .await
        .unwrap();
    sqlx::query("DELETE FROM store.order_numbers WHERE order_id = $1")
        .bind(&o.id)
        .execute(&pool)
        .await
        .unwrap();
    let old = Order { number: None, ..o };
    assert_eq!(
        s.svc().my_orders(who.clone(), String::new(), 0).await.unwrap().items,
        std::slice::from_ref(&old)
    );
    assert_eq!(s.svc().get_my_order(who, old.id.clone()).await.unwrap(), old);
    forget(&pool).await;
}
