use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use testdb::test_pool;

use super::{lock_on, store_on};
use crate::code_with_sets::CodeWithSets;
use crate::product_sets::InForce;
use crate::promo_codes::tests::{add, settings, BY};
use crate::promo_codes::CodeSettings;
use crate::promo_rule::{ListLine, PromoCode, Refusal};
use crate::tests::{decl, drop_database, id_of, own_database, service};
use crate::Service;

struct Shop {
    svc: Arc<Service>,
    pool: PgPool,
    product: String,
}

impl Shop {
    async fn new(pool: &PgPool) -> Shop {
        let svc = service(pool).await;
        svc.upsert_products("feed".into(), vec![decl("chair", 1_000)])
            .await
            .unwrap();
        let product = id_of(pool, "feed", "chair").await;
        Shop {
            svc,
            pool: pool.clone(),
            product,
        }
    }

    async fn order_on(&self, conn: &mut sqlx::PgConnection, user: &str, state: &str, code: &PromoCode) -> String {
        let line = ListLine {
            product_id: &self.product,
            quantity: 2,
            list_price: 1_000,
        };
        let no_sets = InForce {
            sets: Vec::new(),
            with_code: CodeWithSets::Both,
        };
        let lines = [line];
        let priced = self.svc.price_cart(&lines, "PLN", &no_sets, Some(code), Some(0));
        assert_eq!(priced.refusal, None);
        let id: String = sqlx::query_scalar(
            "INSERT INTO store.orders (id, user_id, idempotency_key, source, state, currency, total, expires_at) \
             VALUES (gen_random_uuid()::text, $1, gen_random_uuid()::text, 'feed', $2, 'PLN', $3, now()) RETURNING id",
        )
        .bind(user)
        .bind(state)
        .bind(priced.products_total)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO store.order_lines (order_id, idx, product_id, kind, external_ref, title, quantity, unit_price) \
             VALUES ($1, 0, $2, 'physical', 'chair', 'A chair', 2, $3)",
        )
        .bind(&id)
        .bind(&self.product)
        .bind(priced.lines[0][0].unit_price)
        .execute(&mut *conn)
        .await
        .unwrap();
        store_on(conn, &id, code, priced.taken_off, &[1_000]).await.unwrap();
        id
    }

    /// An order of `user` with the code in `state`, whatever the code's limits say.
    async fn order(&self, user: &str, state: &str, code: &str) -> String {
        let any = PromoCode {
            code: code.into(),
            percent: 10,
            smallest_sum: None,
            covered: None,
        };
        let mut tx = self.pool.begin().await.unwrap();
        let id = self.order_on(&mut tx, user, state, &any).await;
        tx.commit().await.unwrap();
        id
    }

    async fn move_to(&self, order: &str, state: &str) {
        sqlx::query("UPDATE store.orders SET state = $2 WHERE id = $1")
            .bind(order)
            .bind(state)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    async fn quote(&self, code: &str) -> Option<Refusal> {
        let products = std::slice::from_ref(&self.product);
        self.svc.read_promo_code(code, products).await.unwrap().err()
    }

    async fn checkout(&self, code: &str, user: &str) -> Option<Refusal> {
        let mut tx = self.pool.begin().await.unwrap();
        let products = std::slice::from_ref(&self.product);
        lock_on(&mut tx, code, products, user).await.unwrap().err()
    }
}

/// Until a session of this database waits for a lock.
async fn somebody_waits(pool: &PgPool) {
    for _ in 0..400 {
        let waits: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                             WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if waits {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("nobody waits for a lock");
}

#[tokio::test]
async fn every_code_that_is_not_in_force_gets_the_same_answer() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let at = |starts: Option<&str>, ends: Option<&str>| CodeSettings {
        starts_at: starts.map(Into::into),
        ends_at: ends.map(Into::into),
        ..settings(10)
    };
    let (past, future) = (Some("2000-01-01T00:00:00Z"), Some("2999-01-01T00:00:00Z"));
    let off = CodeSettings {
        active: false,
        ..settings(10)
    };
    let used_up = CodeSettings {
        max_uses: Some(1),
        ..settings(10)
    };
    add(&shop.svc, "OPEN", &at(past, future)).await;
    add(&shop.svc, "EARLY", &at(future, None)).await;
    add(&shop.svc, "ENDED", &at(None, past)).await;
    add(&shop.svc, "SWITCHED-OFF", &off).await;
    add(&shop.svc, "USED-UP", &used_up).await;
    shop.order("anna", "paid", "USED-UP").await;
    for typed in ["open", "OPEN", "oPeN"] {
        assert_eq!(
            (shop.quote(typed).await, shop.checkout(typed, "ola").await),
            (None, None)
        );
    }
    for typed in [
        "UNKNOWN",
        "no",
        "a b c",
        "",
        "EARLY",
        "ENDED",
        "SWITCHED-OFF",
        "used-up",
    ] {
        assert_eq!(shop.quote(typed).await, Some(Refusal::NotValid), "{typed}");
        assert_eq!(shop.checkout(typed, "ola").await, Some(Refusal::NotValid), "{typed}");
    }
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn every_order_but_a_cancelled_one_uses_the_code_up() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let twice = CodeSettings {
        max_uses: Some(2),
        ..settings(10)
    };
    add(&shop.svc, "TWICE", &twice).await;
    add(&shop.svc, "OTHER", &twice).await;
    shop.order("anna", "paid", "TWICE").await;
    shop.order("anna", "paid", "OTHER").await;
    assert_eq!(shop.quote("TWICE").await, None);
    let second = shop.order("ola", "pending", "TWICE").await;
    for state in ["pending", "paid", "fulfilled", "refunded", "chargeback"] {
        shop.move_to(&second, state).await;
        assert_eq!(shop.quote("TWICE").await, Some(Refusal::NotValid), "{state}");
        assert_eq!(shop.checkout("TWICE", "jan").await, Some(Refusal::NotValid), "{state}");
    }
    shop.move_to(&second, "cancelled").await;
    assert_eq!(
        (shop.quote("TWICE").await, shop.checkout("TWICE", "jan").await),
        (None, None)
    );

    shop.order("jan", "pending", "TWICE").await;
    assert_eq!(
        shop.checkout("TWICE", "jan").await,
        Some(Refusal::HeldByOwnOrder),
        "cancelling it gives the use back"
    );
    assert_eq!(shop.checkout("TWICE", "ola").await, Some(Refusal::NotValid));
    // Paid after it was cancelled: over the limit, so cancelling the unpaid order frees no use.
    shop.move_to(&second, "paid").await;
    assert_eq!(shop.checkout("TWICE", "jan").await, Some(Refusal::NotValid));
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn a_code_for_one_use_per_account_tells_a_kept_use_from_an_unpaid_order() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let once = CodeSettings {
        once_per_account: true,
        ..settings(10)
    };
    add(&shop.svc, "ONCE", &once).await;
    add(&shop.svc, "ANYONE", &settings(10)).await;
    let first = shop.order("anna", "pending", "ONCE").await;
    shop.order("anna", "paid", "ANYONE").await;
    assert_eq!(shop.checkout("ONCE", "anna").await, Some(Refusal::HeldByOwnOrder));
    for state in ["paid", "refunded"] {
        shop.move_to(&first, state).await;
        assert_eq!(
            shop.checkout("ONCE", "anna").await,
            Some(Refusal::AlreadyUsed),
            "{state}"
        );
    }
    assert_eq!(shop.checkout("ONCE", "ola").await, None);
    assert_eq!(shop.quote("ONCE").await, None, "a quote never speaks of an account");
    assert_eq!(shop.checkout("ANYONE", "anna").await, None, "no limit, no refusal");
    shop.move_to(&first, "cancelled").await;
    assert_eq!(shop.checkout("ONCE", "anna").await, None);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_checkouts_for_the_last_use_the_second_waits_and_is_refused() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Arc::new(Shop::new(&pool).await);
    let last = CodeSettings {
        max_uses: Some(1),
        ..settings(10)
    };
    add(&shop.svc, "LAST", &last).await;
    let products = std::slice::from_ref(&shop.product);
    let mut tx = pool.begin().await.unwrap();
    let code = lock_on(&mut tx, "LAST", products, "anna").await.unwrap().unwrap();
    let second = tokio::spawn({
        let shop = shop.clone();
        async move { shop.checkout("LAST", "ola").await }
    });
    somebody_waits(&pool).await;
    assert_eq!(shop.quote("LAST").await, None, "a quote waits for nobody");
    shop.order_on(&mut tx, "anna", "pending", &code).await;
    tx.commit().await.unwrap();
    assert_eq!(second.await.unwrap(), Some(Refusal::NotValid));
    drop(shop);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checkout_that_waited_for_a_save_reads_what_was_saved() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Arc::new(Shop::new(&pool).await);
    add(&shop.svc, "EDITED", &settings(10)).await;
    let mut tx = pool.begin().await.unwrap();
    let outcome: String = sqlx::query_scalar(
        "SELECT outcome FROM store.save_promo_code('EDITED', 1, 25, NULL, NULL, NULL, false, NULL, NULL, ARRAY[$1], true, $2)",
    )
    .bind(&shop.product)
    .bind(BY)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(outcome, "saved");
    let waiting = tokio::spawn({
        let shop = shop.clone();
        async move {
            let mut tx = shop.pool.begin().await.unwrap();
            let products = std::slice::from_ref(&shop.product);
            lock_on(&mut tx, "EDITED", products, "ola").await.unwrap().unwrap()
        }
    });
    somebody_waits(&pool).await;
    tx.commit().await.unwrap();
    let code = waiting.await.unwrap();
    assert_eq!((code.percent, code.covered), (25, Some(vec![shop.product.clone()])));
    drop(shop);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn an_order_keeps_its_code_and_list_prices_when_the_code_changes() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    add(&shop.svc, "Autumn", &settings(15)).await;
    let mut tx = pool.begin().await.unwrap();
    let products = std::slice::from_ref(&shop.product);
    let code = lock_on(&mut tx, "autumn", products, "anna").await.unwrap().unwrap();
    let id = shop.order_on(&mut tx, "anna", "pending", &code).await;
    tx.commit().await.unwrap();
    let changed = CodeSettings {
        active: false,
        ..settings(50)
    };
    shop.svc.save_promo_code("AUTUMN", Some(1), &changed, BY).await.unwrap();
    let kept: (String, i32, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT c.code, c.percent, c.taken_off, p.list_price, l.unit_price, o.total \
           FROM store.orders o JOIN store.order_promo_codes c ON c.order_id = o.id \
           JOIN store.order_lines l ON l.order_id = o.id \
           JOIN store.order_line_list_prices p ON p.order_id = l.order_id AND p.idx = l.idx \
          WHERE o.id = $1",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, ("AUTUMN".into(), 15, 300, 1_000, 850, 1_700));
    drop_database(&shared, &database, pool).await;
}
