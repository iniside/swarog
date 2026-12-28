use std::sync::Arc;

use lifecycle::{Context, Module};
use opsapi::{Identity, Status};
use sqlx::PgPool;
use storeapi::{
    CatalogFeed, Fulfillment, OrderState, Orders, PartialRefundAnswer, PartialRefundByKey, PartialRefunds, Storefront,
};
use testdb::test_pool;

use crate::order_tests::{level, line, payment, user};
use crate::tests::{decl, id_of, unique, DB_LOCK};
use crate::{FakeProvider, PaidOutcome, Service, StoreModule};

struct Caps {
    svc: Arc<Service>,
    front: Arc<dyn Storefront>,
    feed: Arc<dyn CatalogFeed>,
    orders: Arc<dyn Orders>,
    fulfillment: Arc<dyn Fulfillment>,
    refunds: Arc<dyn PartialRefunds>,
    _transport: asyncevents::testing::TestTransport,
}

async fn caps(pool: &PgPool) -> Caps {
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let m = StoreModule::new();
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
    crate::company_prices::tests::provide(&ctx);
    m.init(&ctx).unwrap();
    let reg = ctx.registry();
    Caps {
        svc: m.svc(),
        front: reg.require::<dyn Storefront>(storeapi::storefront_rpc::REGISTRY_KEY),
        feed: reg.require::<dyn CatalogFeed>(storeapi::catalog_feed_rpc::REGISTRY_KEY),
        orders: reg.require::<dyn Orders>(storeapi::orders_rpc::REGISTRY_KEY),
        fulfillment: reg.require::<dyn Fulfillment>(storeapi::fulfillment_rpc::REGISTRY_KEY),
        refunds: reg.require::<dyn PartialRefunds>(storeapi::partial_refunds_rpc::REGISTRY_KEY),
        _transport: transport,
    }
}

async fn fed(c: &Caps, pool: &PgPool, stock: i64) -> String {
    let source = unique("f");
    let r = unique("r-");
    c.feed
        .upsert_products(source.clone(), vec![decl(&r, 100)])
        .await
        .unwrap();
    c.feed
        .set_stock(source.clone(), vec![level(&r, stock, 1)], Vec::new())
        .await
        .unwrap();
    id_of(pool, &source, &r).await
}

#[tokio::test(flavor = "multi_thread")]
async fn every_trait_method_reaches_the_service_through_the_registry() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let c = caps(&pool).await;
    assert_eq!(c.front.list_payment_providers().await.unwrap(), [], "none is set up");
    c.svc
        .add_provider(Arc::new(FakeProvider::new(
            pool.clone(),
            b"test-secret",
            "http://shop.test",
        )))
        .unwrap();
    let source = unique("f");
    let r = unique("r-");
    c.feed
        .upsert_products(source.clone(), vec![decl(&r, 100)])
        .await
        .unwrap();
    c.feed
        .set_stock(source.clone(), vec![level(&r, 5, 1)], Vec::new())
        .await
        .unwrap();
    let id = id_of(&pool, &source, &r).await;
    let who = user();

    assert_eq!(c.front.get_product(id.clone()).await.unwrap().stock.available, 5);
    let mut cursor = String::new();
    let mut listed = false;
    loop {
        let page = c.front.list_products(cursor, 100).await.unwrap();
        listed |= page.items.iter().any(|v| v.product.id == id);
        if page.next_cursor.is_empty() {
            break;
        }
        cursor = page.next_cursor;
    }
    assert!(listed);
    c.front.list_delivery_methods().await.unwrap();
    let checked = c.front.check_products(vec![id.clone()]).await.unwrap();
    assert_eq!(checked.iter().map(|p| &p.product_id).collect::<Vec<_>>(), [&id]);
    let payable = c.front.list_payment_providers().await.unwrap();
    assert_eq!(
        serde_json::to_value(payable).unwrap(),
        serde_json::json!([{"provider": "fake"}]),
        "a name and nothing else"
    );

    let o = c
        .front
        .start_checkout(
            who.clone(),
            vec![line(&id, 1)],
            unique("k-"),
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let session = c
        .front
        .begin_payment(who.clone(), o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    assert!(!session.redirect_url.is_empty());
    assert_eq!(
        c.orders.order_owner(o.id.clone()).await.unwrap().as_deref(),
        who.user_id()
    );
    assert_eq!(c.front.get_my_order(who.clone(), o.id.clone()).await.unwrap().id, o.id);

    let shipped = c
        .front
        .start_checkout(
            who.clone(),
            vec![line(&id, 1)],
            unique("k-"),
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(c.svc.mark_paid(payment(&shipped)).await.unwrap(), PaidOutcome::Paid);
    c.fulfillment
        .report_fulfilled(shipped.id.clone(), "shipping".into(), "k1".into())
        .await
        .unwrap();
    let key = unique("rk-");
    let asked = c
        .refunds
        .ask_partial_refund(shipped.id.clone(), key.clone(), Vec::new(), 1, 0);
    let PartialRefundAnswer::Accepted { refund_id, .. } = asked.await.unwrap() else {
        panic!("a fulfilled order is refunded in part");
    };
    let by_key = c.refunds.find_partial_refund_by_key(key).await.unwrap();
    let found = c.refunds.find_partial_refund(refund_id).await.unwrap();
    assert!(found.is_some());
    assert_eq!(by_key, found.map(PartialRefundByKey::Accepted));
    crate::partial_refund_tests::done_with(&pool, &shipped.id).await;
    let mine = c.front.my_orders(who.clone(), String::new(), 0).await.unwrap();
    let ids: Vec<&str> = mine.items.iter().map(|x| x.id.as_str()).collect();
    assert_eq!(ids, [shipped.id.as_str(), o.id.as_str()]);
    assert_eq!(mine.items[0].state, OrderState::Fulfilled);
    assert_eq!(mine.next_cursor, "");

    let cancelled = c.front.cancel_order(who, o.id.clone()).await.unwrap();
    assert_eq!((cancelled.id, cancelled.state), (o.id, OrderState::Cancelled));

    c.feed.retire(source, r).await.unwrap();
    assert!(!c.front.get_product(id).await.unwrap().offer.active);
}

#[tokio::test(flavor = "multi_thread")]
async fn my_orders_pages_newest_first_and_hides_other_users() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let c = caps(&pool).await;
    let id = fed(&c, &pool, 10).await;
    let who = user();
    let mut made = Vec::new();
    for _ in 0..3 {
        let o = c
            .front
            .start_checkout(
                who.clone(),
                vec![line(&id, 1)],
                unique("k-"),
                None,
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        made.push(o.id);
    }
    made.reverse();

    let first = c.front.my_orders(who.clone(), String::new(), 2).await.unwrap();
    assert_eq!(first.items.iter().map(|o| o.id.clone()).collect::<Vec<_>>(), made[..2]);
    assert_eq!(first.next_cursor, made[1]);
    let second = c.front.my_orders(who.clone(), first.next_cursor, 2).await.unwrap();
    assert_eq!(second.items.iter().map(|o| o.id.clone()).collect::<Vec<_>>(), made[2..]);
    assert_eq!(second.next_cursor, "");

    let stranger = user();
    assert!(c
        .front
        .my_orders(stranger.clone(), String::new(), 0)
        .await
        .unwrap()
        .items
        .is_empty());
    let e = c.front.get_my_order(stranger, made[0].clone()).await.unwrap_err();
    assert_eq!(e.status, Status::NotFound);
    let e = c.front.get_my_order(who.clone(), "not-an-id".into()).await.unwrap_err();
    assert_eq!(e.status, Status::NotFound);

    let e = c.front.my_orders(who.clone(), "garbage".into(), 2).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    let e = c.front.my_orders(who, String::new(), -1).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
}

#[tokio::test(flavor = "multi_thread")]
async fn my_orders_pages_across_orders_created_at_the_same_instant() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let c = caps(&pool).await;
    let id = fed(&c, &pool, 10).await;
    let who = user();
    let mut made = Vec::new();
    for _ in 0..2 {
        let o = c
            .front
            .start_checkout(
                who.clone(),
                vec![line(&id, 1)],
                unique("k-"),
                None,
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        made.push(o.id);
    }
    sqlx::query("UPDATE store.orders SET created_at = '2026-01-01T00:00:00Z' WHERE id = ANY($1)")
        .bind(&made)
        .execute(&pool)
        .await
        .unwrap();
    made.sort();
    made.reverse();

    let first = c.front.my_orders(who.clone(), String::new(), 1).await.unwrap();
    assert_eq!(first.items.iter().map(|o| o.id.clone()).collect::<Vec<_>>(), made[..1]);
    assert_eq!(first.next_cursor, made[0]);
    let second = c.front.my_orders(who.clone(), first.next_cursor, 1).await.unwrap();
    assert_eq!(second.items.iter().map(|o| o.id.clone()).collect::<Vec<_>>(), made[1..]);
    assert_eq!(second.next_cursor, "");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_call_without_an_identity_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let c = caps(&pool).await;
    let id = fed(&c, &pool, 5).await;
    let o = c
        .front
        .start_checkout(user(), vec![line(&id, 1)], unique("k-"), None, None, None, None, None)
        .await
        .unwrap();
    let none = Identity::none;
    let refused = [
        c.front
            .start_checkout(none(), vec![line(&id, 1)], unique("k-"), None, None, None, None, None)
            .await
            .map(|_| ()),
        c.front
            .begin_payment(none(), o.id.clone(), "fake".into(), None, None)
            .await
            .map(|_| ()),
        c.front.my_orders(none(), String::new(), 0).await.map(|_| ()),
        c.front.get_my_order(none(), o.id.clone()).await.map(|_| ()),
        c.front.cancel_order(none(), o.id.clone()).await.map(|_| ()),
    ];
    for r in refused {
        assert_eq!(r.unwrap_err().status, Status::Invalid);
    }
}
