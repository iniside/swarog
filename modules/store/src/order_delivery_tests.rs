use std::sync::Arc;
use std::time::Duration;

use opsapi::{Error, Identity, Status};
use sqlx::PgPool;
use storeapi::{Order, OrderState, MAX_DELIVERY_KEY_BYTES};
use testdb::test_pool;

use crate::delivery::tests::{forget, settings, CURRENCY};
use crate::delivery::{MethodSaved, MethodSettings};
use crate::order_tests::{available, cleanup, level, line, order, payment, user, wired, Wired};
use crate::orders::CheckoutRequest;
use crate::tests::{decl, id_of, unique, DB_LOCK};
use crate::{FakeProvider, PaidOutcome, Service, VerifiedPayment};

pub(crate) const UNIT: i64 = 5_000;
pub(crate) const PRICE: i64 = 1_900;

pub(crate) struct Shop {
    w: Wired,
    pool: PgPool,
    pub(crate) product: String,
    /// On, `PRICE`, free from four units.
    pub(crate) courier: String,
}

impl Shop {
    pub(crate) fn svc(&self) -> &Arc<Service> {
        &self.w.svc
    }

    pub(crate) async fn add(&self, settings: &MethodSettings) -> String {
        let key = unique("t-");
        self.save(&key, None, settings).await;
        key
    }

    pub(crate) async fn save(&self, key: &str, expected: Option<u64>, settings: &MethodSettings) {
        let saved = self.svc().save_delivery_method(key, expected, settings, "tester").await;
        assert_eq!(saved.unwrap(), MethodSaved::Saved);
    }

    async fn orders_of(&self, key: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM store.orders WHERE idempotency_key = $1")
            .bind(key)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

pub(crate) async fn product_in(svc: &Service, pool: &PgPool, currency: &str) -> String {
    let (source, r) = (unique("f"), unique("sku-"));
    let mut d = decl(&r, UNIT);
    d.offer.currency = currency.into();
    svc.upsert_products(source.clone(), vec![d]).await.unwrap();
    svc.set_stock(source.clone(), vec![level(&r, 10, 1)], Vec::new())
        .await
        .unwrap();
    id_of(pool, &source, &r).await
}

/// A product in the test currency, with ten in stock, and a courier for it.
pub(crate) async fn shop(pool: &PgPool) -> Shop {
    let w = wired(pool).await;
    forget(pool).await;
    let product = product_in(&w.svc, pool, CURRENCY).await;
    let mut shop = Shop {
        w,
        pool: pool.clone(),
        product,
        courier: String::new(),
    };
    shop.courier = shop.add(&settings(PRICE)).await;
    shop
}

pub(crate) fn request(product: &str, quantity: i64, method: Option<&str>, shown_total: Option<i64>) -> CheckoutRequest {
    CheckoutRequest {
        lines: vec![line(product, quantity)],
        key: unique("k-"),
        delivery_method: method.map(Into::into),
        shown_total,
        code: None,
        company_id: None,
        approval_id: None,
    }
}

fn refused(result: Result<Order, Error>) -> Status {
    result.unwrap_err().status
}

pub(crate) async fn paid_event(pool: &PgPool, order_id: &str) -> storeevents::OrderPaid {
    let payload: String = sqlx::query_scalar(
        "SELECT payload::text FROM asyncevents.events WHERE topic = 'store.order_paid' AND payload->>'order_id' = $1",
    )
    .bind(order_id)
    .fetch_one(pool)
    .await
    .unwrap();
    serde_json::from_str(&payload).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_total_holds_the_delivery_below_the_free_amount_and_not_from_it_on() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    for (quantity, delivery) in [(3, PRICE), (4, 0)] {
        let total = quantity * UNIT + delivery;
        let r = request(&s.product, quantity, Some(&s.courier), Some(total));
        let o = s.svc().checkout(user(), r).await.unwrap();
        assert_eq!((o.total, o.currency.as_str()), (total, CURRENCY));
        assert_eq!(s.svc().mark_paid(payment(&o)).await.unwrap(), PaidOutcome::Paid);
        let paid = paid_event(&pool, &o.id).await;
        assert_eq!(paid.total, total);
        assert_eq!(
            paid.delivery,
            Some(storeevents::Delivery {
                key: s.courier.clone(),
                title: "Kurier".into(),
                price: delivery,
                erp_ref: Some("DELIVERY-SECRET-REF".into()),
            })
        );
        cleanup(&pool, &o.id).await;
    }
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_is_charged_matched_and_refunded_at_the_total_it_was_made_with() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let fake = Arc::new(FakeProvider::new(pool.clone(), b"test-secret", "http://shop.test"));
    s.svc().add_provider(fake).unwrap();
    let who = user();
    let r = request(&s.product, 1, Some(&s.courier), Some(UNIT + PRICE));
    let o = s.svc().checkout(who.clone(), r.clone()).await.unwrap();

    let edited = MethodSettings {
        name_pl: "Inny".into(),
        name_en: "Other".into(),
        price: 9_900,
        erp_ref: None,
        active: false,
        ..settings(PRICE)
    };
    s.save(&s.courier, Some(1), &edited).await;
    let again = s.svc().checkout(who.clone(), r).await.unwrap();
    assert_eq!(again, o, "a repeat answers the order as it was made");

    s.svc()
        .begin_payment(who, o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    let charged: i64 = sqlx::query_scalar("SELECT amount FROM store.fake_sessions WHERE order_id = $1")
        .bind(&o.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(charged, UNIT + PRICE);

    let full = payment(&o);
    let lines_only = VerifiedPayment {
        amount: UNIT,
        payment_ref: unique("pay-"),
        ..full.clone()
    };
    assert_eq!(s.svc().mark_paid(lines_only).await.unwrap(), PaidOutcome::Mismatch);
    assert_eq!(order(s.svc(), &o.id).await.state, OrderState::Pending);
    assert_eq!(full.amount, UNIT + PRICE);
    assert_eq!(s.svc().mark_paid(full.clone()).await.unwrap(), PaidOutcome::Paid);
    let delivery = paid_event(&pool, &o.id).await.delivery.unwrap();
    assert_eq!((delivery.title.as_str(), delivery.price), ("Kurier", PRICE));
    assert_eq!(delivery.erp_ref.as_deref(), Some("DELIVERY-SECRET-REF"));
    let names: (String, String) =
        sqlx::query_as("SELECT name_pl, name_en FROM store.order_deliveries WHERE order_id = $1")
            .bind(&o.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(names, ("Kurier".into(), "Courier".into()));

    s.svc().request_refund_payment("fake", &full.payment_ref).await.unwrap();
    let refunded: i64 = sqlx::query_scalar("SELECT amount FROM store.payment_jobs WHERE kind = 'refund' AND ref = $1")
        .bind(&full.payment_ref)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(refunded, UNIT + PRICE);
    sqlx::query("DELETE FROM store.payment_jobs WHERE order_id = $1")
        .bind(&o.id)
        .execute(&pool)
        .await
        .unwrap();
    cleanup(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_total_the_customer_was_not_shown_makes_no_order() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let mut r = request(&s.product, 1, Some(&s.courier), None);
    for shown in [UNIT, UNIT + PRICE - 1, UNIT + PRICE + 1, 0, -1] {
        r.shown_total = Some(shown);
        let status = refused(s.svc().checkout(who.clone(), r.clone()).await);
        assert_eq!(status, Status::Conflict, "{shown}");
    }
    assert_eq!(s.orders_of(&r.key).await, 0);
    assert_eq!(available(s.svc(), &s.product).await, 10, "a refusal holds nothing");

    r.shown_total = Some(UNIT + PRICE);
    let o = s.svc().checkout(who.clone(), r.clone()).await.unwrap();
    for shown in [Some(1), None] {
        r.shown_total = shown;
        let again = s.svc().checkout(who.clone(), r.clone()).await.unwrap();
        assert_eq!(again.id, o.id, "an order that exists answers its request");
    }
    assert_eq!(available(s.svc(), &s.product).await, 9);
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_belongs_to_one_delivery_method() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let other = s.add(&settings(PRICE)).await;
    let who = user();
    let mut r = request(&s.product, 1, Some(&s.courier), None);
    let o = s.svc().checkout(who.clone(), r.clone()).await.unwrap();
    assert_eq!(s.svc().checkout(who.clone(), r.clone()).await.unwrap(), o);
    for method in [Some(other), None] {
        r.delivery_method = method;
        let status = refused(s.svc().checkout(who.clone(), r.clone()).await);
        assert_eq!(status, Status::Conflict, "{:?}", r.delivery_method);
    }

    forget(&pool).await;
    let mut plain = request(&s.product, 1, None, Some(UNIT));
    let bare = s.svc().checkout(who.clone(), plain.clone()).await.unwrap();
    assert_eq!(bare.total, UNIT, "a shop without methods sells without one");
    let added = s.add(&settings(PRICE)).await;
    assert_eq!(s.svc().checkout(who.clone(), plain.clone()).await.unwrap(), bare);
    plain.delivery_method = Some(added);
    assert_eq!(refused(s.svc().checkout(who, plain).await), Status::Conflict);
    assert_eq!(s.svc().mark_paid(payment(&bare)).await.unwrap(), PaidOutcome::Paid);
    assert_eq!(paid_event(&pool, &bare.id).await.delivery, None);
    cleanup(&pool, &bare.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checkout_takes_only_a_method_that_is_on_in_its_currency() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let off = MethodSettings {
        active: false,
        ..settings(PRICE)
    };
    let off = s.add(&off).await;
    let foreign = MethodSettings {
        currency: "XXX".into(),
        ..settings(PRICE)
    };
    let foreign = s.add(&foreign).await;
    let longest = "a".repeat(MAX_DELIVERY_KEY_BYTES);
    let too_long = format!("{longest}a");
    let cases = [
        (None, Status::Invalid),
        (Some("t-unknown"), Status::NotFound),
        (Some(off.as_str()), Status::Conflict),
        (Some(foreign.as_str()), Status::Invalid),
        (Some("Not a key"), Status::Invalid),
        (Some(""), Status::Invalid),
        (Some(longest.as_str()), Status::NotFound),
        (Some(too_long.as_str()), Status::Invalid),
    ];
    for (method, status) in cases {
        let r = request(&s.product, 1, method, None);
        assert_eq!(refused(s.svc().checkout(user(), r.clone()).await), status, "{method:?}");
        assert_eq!(s.orders_of(&r.key).await, 0, "{method:?}");
    }
    assert_eq!(available(s.svc(), &s.product).await, 10);

    s.save(
        &s.courier,
        Some(1),
        &MethodSettings {
            active: false,
            ..settings(PRICE)
        },
    )
    .await;
    let r = request(&s.product, 1, None, None);
    let o = s.svc().checkout(user(), r).await.unwrap();
    assert_eq!(
        o.total, UNIT,
        "a method on in another currency asks nothing of this order"
    );
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_presses_with_one_key_make_one_order_and_one_hold() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let r = request(&s.product, 2, Some(&s.courier), Some(2 * UNIT + PRICE));
    let press = || s.svc().checkout(who.clone(), r.clone());
    let (a, b) = tokio::join!(press(), press());
    assert_eq!(a.unwrap(), b.unwrap());
    assert_eq!(s.orders_of(&r.key).await, 1);
    assert_eq!(available(s.svc(), &s.product).await, 8);
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_press_that_waited_for_the_first_answers_its_order_though_the_method_changed() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let id = unique("u-");
    let r = request(&s.product, 1, Some(&s.courier), Some(UNIT + PRICE));

    let mut first = pool.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *first)
        .await
        .unwrap();
    let made = s
        .svc()
        .create_pending_on(&mut first, &id, &r, None)
        .await
        .unwrap()
        .unwrap();
    let second = {
        let (svc, who, r) = (s.svc().clone(), Identity::user(id), r.clone());
        tokio::spawn(async move { svc.checkout(who, r).await })
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let queued: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY (pg_blocking_pids(pid)))")
                .bind(pid)
                .fetch_one(&pool)
                .await
                .unwrap();
        if queued {
            break;
        }
        assert!(!second.is_finished(), "the second press did not wait for the first");
        assert!(std::time::Instant::now() < deadline, "the second press never queued");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let off = MethodSettings {
        active: false,
        ..settings(PRICE)
    };
    s.save(&s.courier, Some(1), &off).await;
    first.commit().await.unwrap();
    let answered = tokio::time::timeout(Duration::from_secs(10), second)
        .await
        .expect("the second press finishes")
        .unwrap();
    assert_eq!(answered.unwrap().id, made);
    assert_eq!(s.orders_of(&r.key).await, 1);
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_keeps_the_days_its_method_had_and_an_older_order_has_none() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let who = user();
    let r = request(&s.product, 1, Some(&s.courier), None);
    let made = s.svc().checkout(who.clone(), r).await.unwrap();
    assert_eq!(made.delivery.as_ref().unwrap().estimated_days, Some(2));
    let edited = MethodSettings {
        estimated_days: 0,
        ..settings(PRICE)
    };
    s.save(&s.courier, Some(1), &edited).await;
    assert_eq!(s.svc().get_my_order(who.clone(), made.id.clone()).await.unwrap(), made);
    let r = request(&s.product, 1, Some(&s.courier), None);
    let same_day = s.svc().checkout(who.clone(), r).await.unwrap();
    assert_eq!(same_day.delivery.unwrap().estimated_days, Some(0));

    // An order of an older store has its delivery and no row of the days.
    sqlx::query("DELETE FROM store.order_delivery_days WHERE order_id = $1")
        .bind(&made.id)
        .execute(&pool)
        .await
        .unwrap();
    let older = s
        .svc()
        .get_my_order(who, made.id.clone())
        .await
        .unwrap()
        .delivery
        .unwrap();
    assert_eq!((older.key, older.estimated_days), (s.courier.clone(), None));
    forget(&pool).await;
}
