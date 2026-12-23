use std::collections::BTreeMap;

use sqlx::PgPool;
use storeapi::{AttentionReason, SOURCE_OWN};
use testdb::test_pool;

use crate::order_tests::{fed_product, level, line, order, paid_order, payment, reasons, user, wired, Wired};
use crate::tests::{decl, drop_database, id_of, own_database, unique};
use crate::{PaidOutcome, VerifiedPayment};

struct Kit {
    shared: PgPool,
    database: String,
    pool: PgPool,
    wired: Wired,
}

impl Kit {
    async fn new() -> Option<Kit> {
        let shared = test_pool().await?;
        let (database, pool) = own_database(&shared).await;
        let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn().to_string()).unwrap();
        plane.migrate().await.unwrap();
        let wired = wired(&pool).await;
        Some(Kit {
            shared,
            database,
            pool,
            wired,
        })
    }

    async fn close(self) {
        drop(self.wired);
        drop_database(&self.shared, &self.database, self.pool).await;
    }

    /// The order and user ids of every event in the log, oldest first.
    async fn told(&self) -> Vec<(String, String)> {
        sqlx::query_as(
            "SELECT payload->>'order_id', payload->>'user_id' FROM asyncevents.events \
              WHERE topic = 'store.order_short_of_stock' ORDER BY producer_xid, tie_breaker",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn stock(&self, source: &str, sku: &str, stock: i64, rev: i64) {
        let svc = &self.wired.svc;
        if source == SOURCE_OWN {
            svc.set_own_level(sku.into(), stock).await.unwrap();
        } else {
            svc.set_stock(source.into(), vec![level(sku, stock, rev)], Vec::new())
                .await
                .unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_stock_update_tells_of_each_of_several_hundred_orders_once() {
    let Some(k) = Kit::new().await else { return };
    let source = unique("f");
    let (product, sku) = fed_product(&k.wired.svc, &k.pool, &source, 1000).await;
    sqlx::query(
        "WITH o AS ( \
           INSERT INTO store.orders (id, user_id, idempotency_key, source, state, currency, total, expires_at, paid_at) \
           SELECT 'o-' || n, 'u-' || n, 'k', $1, CASE WHEN n > 400 THEN 'fulfilled' ELSE 'paid' END, 'PLN', 100, now(), now() \
             FROM generate_series(1, 410) n RETURNING id) \
         INSERT INTO store.order_lines (order_id, idx, product_id, kind, external_ref, title, quantity, unit_price, committed) \
         SELECT o.id, 0, $2, 'physical', $3, 't', 1, 100, true FROM o",
    )
    .bind(&source)
    .bind(&product)
    .bind(&sku)
    .execute(&k.pool)
    .await
    .unwrap();
    k.stock(&source, &sku, 500, 2).await;
    assert!(k.told().await.is_empty(), "enough for everyone");

    k.stock(&source, &sku, 3, 3).await;
    k.stock(&source, &sku, 2, 4).await;
    let told: BTreeMap<String, String> = k.told().await.into_iter().collect();
    let expected: BTreeMap<String, String> = (1..=400).map(|n| (format!("o-{n}"), format!("u-{n}"))).collect();
    assert_eq!(told, expected);
    assert_eq!(k.told().await.len(), 400, "one event per order");

    // Only the order that is new since.
    k.stock(&source, &sku, 1000, 5).await;
    let bought = paid_order(&k.wired.svc, vec![line(&product, 1)]).await;
    k.stock(&source, &sku, 0, 6).await;
    let told = k.told().await;
    assert_eq!(told.len(), 401);
    assert_eq!(told[400], (bought.id, bought.user_id));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_short_at_its_payment_is_told_of_once_and_only_with_the_payment() {
    let Some(k) = Kit::new().await else { return };
    let svc = &k.wired.svc;
    for own in [true, false] {
        let source = if own { SOURCE_OWN.to_owned() } else { unique("f") };
        let sku = unique("sku-");
        let products = vec![decl(&sku, 100)];
        if own {
            svc.upsert_own_products(products).await.unwrap();
        } else {
            svc.upsert_products(source.clone(), products).await.unwrap();
        }
        k.stock(&source, &sku, 1, 1).await;
        let product = id_of(&k.pool, &source, &sku).await;
        let who = user();
        let placed = svc
            .start_checkout(who.clone(), vec![line(&product, 1)], unique("k-"))
            .await
            .unwrap();
        k.stock(&source, &sku, 0, 2).await;
        let before = k.told().await;
        assert!(before.iter().all(|(id, _)| *id != placed.id), "it is not paid");

        let fact = payment(&placed);
        let wrong = VerifiedPayment {
            payment_ref: unique("wrong-"),
            amount: 1,
            ..fact.clone()
        };
        assert_eq!(svc.mark_paid(wrong).await.unwrap(), PaidOutcome::Mismatch);
        let mut tx = k.pool.begin().await.unwrap();
        assert_eq!(svc.mark_paid_on(&mut tx, &fact).await.unwrap(), PaidOutcome::Paid);
        tx.rollback().await.unwrap();
        assert_eq!(k.told().await, before);

        assert_eq!(svc.mark_paid(fact.clone()).await.unwrap(), PaidOutcome::Paid);
        assert_eq!(svc.mark_paid(fact).await.unwrap(), PaidOutcome::Unchanged);
        k.stock(&source, &sku, 0, 3).await;
        assert!(reasons(&order(svc, &placed.id).await).contains(&AttentionReason::OutOfStock));
        let mut told = before;
        told.push((placed.id, who.user_id().unwrap().to_owned()));
        assert_eq!(k.told().await, told, "own: {own}");
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_with_enough_stock_tells_nothing() {
    let Some(k) = Kit::new().await else { return };
    let (product, _) = fed_product(&k.wired.svc, &k.pool, &unique("f"), 5).await;
    let bought = paid_order(&k.wired.svc, vec![line(&product, 5)]).await;
    assert!(reasons(&order(&k.wired.svc, &bought.id).await).is_empty());
    assert!(k.told().await.is_empty());
    k.close().await;
}
