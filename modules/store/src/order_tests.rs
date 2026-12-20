use std::sync::Arc;

use lifecycle::{Context, Module};
use opsapi::{Identity, Status};
use sqlx::PgPool;
use storeapi::{AttentionReason, CartLine, Order, OrderState, StockLevel, SOURCE_OWN};
use testdb::test_pool;

use crate::orders::cancel_expired_on;
use crate::tests::{decl, id_of, unique, DB_LOCK};
use crate::{PaidOutcome, Service, StoreModule, VerifiedPayment};

struct Wired {
    svc: Arc<Service>,
    _transport: asyncevents::testing::TestTransport,
}

async fn wired(pool: &PgPool) -> Wired {
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let m = StoreModule::new();
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
    Wired {
        svc: m.svc(),
        _transport: transport,
    }
}

fn line(product_id: &str, quantity: i64) -> CartLine {
    CartLine {
        product_id: product_id.into(),
        quantity,
    }
}

fn level(external_ref: &str, level: i64, source_rev: i64) -> StockLevel {
    StockLevel {
        external_ref: external_ref.into(),
        level,
        source_rev,
    }
}

fn user() -> Identity {
    Identity::user(unique("u-"))
}

fn payment(order: &Order) -> VerifiedPayment {
    VerifiedPayment {
        order_id: order.id.clone(),
        provider: "fake".into(),
        payment_ref: unique("pay-"),
        amount: order.total,
        currency: order.currency.clone(),
    }
}

/// A feeder product at \`stock\` (\`source_rev\` 1); returns its id.
async fn fed_product(svc: &Service, pool: &PgPool, source: &str, stock: i64) -> (String, String) {
    let r = unique("sku-");
    svc.upsert_products(source.into(), vec![decl(&r, 100)]).await.unwrap();
    svc.set_stock(source.into(), vec![level(&r, stock, 1)], Vec::new())
        .await
        .unwrap();
    (id_of(pool, source, &r).await, r)
}

async fn available(svc: &Service, id: &str) -> i64 {
    svc.get_product(id.into()).await.unwrap().stock.available
}

async fn committed(pool: &PgPool, order_id: &str, product_id: &str) -> bool {
    sqlx::query_scalar("SELECT committed FROM store.order_lines WHERE order_id = $1 AND product_id = $2")
        .bind(order_id)
        .bind(product_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn paid_events(pool: &PgPool, order_id: &str) -> i64 {
    asyncevents::testing::events_count(pool, "store.order_paid", "order_id", order_id)
        .await
        .unwrap()
}

async fn cleanup(pool: &PgPool, order_id: &str) {
    asyncevents::testing::cleanup_events(pool, "order_id", order_id)
        .await
        .unwrap();
}

async fn order(svc: &Service, id: &str) -> Order {
    svc.load_order(id).await.unwrap().unwrap()
}

async fn paid_order(svc: &Service, lines: Vec<CartLine>) -> Order {
    let o = svc.start_checkout(user(), lines, unique("k-")).await.unwrap();
    assert_eq!(svc.mark_paid(payment(&o)).await.unwrap(), PaidOutcome::Paid);
    o
}

#[tokio::test(flavor = "multi_thread")]
async fn double_start_with_one_key_creates_one_order() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let source = unique("f");
    let (p, _) = fed_product(&w.svc, &pool, &source, 5).await;
    let who = user();
    let key = unique("k-");
    let first = w
        .svc
        .start_checkout(who.clone(), vec![line(&p, 2)], key.clone())
        .await
        .unwrap();
    let again = w
        .svc
        .start_checkout(who.clone(), vec![line(&p, 2)], key.clone())
        .await
        .unwrap();
    assert_eq!(first, again);
    assert_eq!(first.state, OrderState::Pending);
    assert_eq!(first.total, 200);
    assert_eq!(available(&w.svc, &p).await, 3, "one hold, not two");
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM store.orders WHERE idempotency_key = $1")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
    let other = w.svc.start_checkout(who.clone(), vec![line(&p, 1)], key.clone()).await;
    assert_eq!(other.unwrap_err().status, Status::Conflict);
    let elsewhere = w
        .svc
        .start_checkout(user(), vec![line(&p, 1)], key.clone())
        .await
        .unwrap();
    assert_ne!(elsewhere.id, first.id, "the key is scoped to the caller");
    assert_eq!(
        w.svc.order_owner(first.id.clone()).await.unwrap(),
        who.user_id().map(str::to_owned)
    );
    assert_eq!(w.svc.order_owner("no-such-order".into()).await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_hold_creates_no_order() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 1).await;
    let who = user();
    let key = unique("k-");
    let short = w.svc.start_checkout(who.clone(), vec![line(&p, 2)], key.clone()).await;
    assert_eq!(short.unwrap_err().status, Status::Conflict);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM store.orders WHERE idempotency_key = $1")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
    let ok = w.svc.start_checkout(who, vec![line(&p, 1)], key).await.unwrap();
    assert_eq!(ok.state, OrderState::Pending);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cart_mixing_currencies_or_sources_is_invalid() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let source = unique("f");
    let (pln, _) = fed_product(&w.svc, &pool, &source, 5).await;
    let r = unique("eur-");
    let mut eur_decl = decl(&r, 100);
    eur_decl.offer.currency = "EUR".into();
    w.svc.upsert_products(source.clone(), vec![eur_decl]).await.unwrap();
    w.svc
        .set_stock(source.clone(), vec![level(&r, 5, 1)], Vec::new())
        .await
        .unwrap();
    let eur = id_of(&pool, &source, &r).await;
    let mixed = w
        .svc
        .start_checkout(user(), vec![line(&pln, 1), line(&eur, 1)], unique("k-"))
        .await;
    assert_eq!(mixed.unwrap_err().status, Status::Invalid);
    let (other, _) = fed_product(&w.svc, &pool, &unique("g"), 5).await;
    let two = w
        .svc
        .start_checkout(user(), vec![line(&pln, 1), line(&other, 1)], unique("k-"))
        .await;
    assert_eq!(two.unwrap_err().status, Status::Invalid);
    assert_eq!(available(&w.svc, &pln).await, 5, "a refused cart holds nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paid_transition_emits_exactly_one_order_paid() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let r = unique("own-");
    w.svc.upsert_own_products(vec![decl(&r, 100)]).await.unwrap();
    w.svc.set_own_level(r.clone(), 5).await.unwrap();
    let p = id_of(&pool, SOURCE_OWN, &r).await;
    let o = w
        .svc
        .start_checkout(user(), vec![line(&p, 2)], unique("k-"))
        .await
        .unwrap();
    assert_eq!(available(&w.svc, &p).await, 3);
    let fact = payment(&o);
    assert_eq!(w.svc.mark_paid(fact.clone()).await.unwrap(), PaidOutcome::Paid);
    assert_eq!(w.svc.mark_paid(fact).await.unwrap(), PaidOutcome::Unchanged);
    assert_eq!(paid_events(&pool, &o.id).await, 1);
    let paid = order(&w.svc, &o.id).await;
    assert_eq!(paid.state, OrderState::Paid);
    assert_eq!(paid.attention, None);
    assert_eq!(
        available(&w.svc, &p).await,
        3,
        "the own level drops by 2 and the hold is gone"
    );
    assert!(
        !committed(&pool, &o.id, &p).await,
        "an own line lowers the level, not committed"
    );
    cleanup(&pool, &o.id).await;
}

async fn own_product(svc: &Service, pool: &PgPool, stock: i64) -> (String, String) {
    let r = unique("own-");
    svc.upsert_own_products(vec![decl(&r, 100)]).await.unwrap();
    svc.set_own_level(r.clone(), stock).await.unwrap();
    (id_of(pool, SOURCE_OWN, &r).await, r)
}

async fn stored_level(pool: &PgPool, product_id: &str) -> i64 {
    sqlx::query_scalar("SELECT level FROM store.stock_levels WHERE product_id = $1")
        .bind(product_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_own_level_below_the_order_flags_out_of_stock_on_payment() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let (p, r) = own_product(&w.svc, &pool, 5).await;
    let o = w
        .svc
        .start_checkout(user(), vec![line(&p, 3)], unique("k-"))
        .await
        .unwrap();
    w.svc.set_own_level(r, 1).await.unwrap();
    assert_eq!(w.svc.mark_paid(payment(&o)).await.unwrap(), PaidOutcome::Paid);
    let paid = order(&w.svc, &o.id).await;
    assert_eq!(paid.state, OrderState::Paid);
    assert_eq!(paid.attention.map(|a| a.reason), Some(AttentionReason::OutOfStock));
    assert_eq!(stored_level(&pool, &p).await, 0);
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_own_level_write_waits_for_the_paid_transition() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let (p, r) = own_product(&w.svc, &pool, 5).await;
    let o = w
        .svc
        .start_checkout(user(), vec![line(&p, 2)], unique("k-"))
        .await
        .unwrap();

    let mut paying = pool.begin().await.unwrap();
    let paying_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *paying)
        .await
        .unwrap();
    sqlx::query("SELECT 1 FROM store.products WHERE id = $1 FOR NO KEY UPDATE")
        .bind(&p)
        .execute(&mut *paying)
        .await
        .unwrap();
    let operator = {
        let svc = w.svc.clone();
        tokio::spawn(async move { svc.set_own_level(r, 0).await })
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let queued: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY (pg_blocking_pids(pid)))")
                .bind(paying_pid)
                .fetch_one(&pool)
                .await
                .unwrap();
        if queued {
            break;
        }
        assert!(
            !operator.is_finished(),
            "the level write finished past the paid transition"
        );
        assert!(std::time::Instant::now() < deadline, "the level write never queued");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        w.svc.mark_paid_on(&mut paying, &payment(&o)).await.unwrap(),
        PaidOutcome::Paid
    );
    paying.commit().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), operator)
        .await
        .expect("the level write finishes")
        .unwrap()
        .unwrap();
    let paid = order(&w.svc, &o.id).await;
    assert_eq!(paid.attention, None, "the level covered the order when it paid");
    assert_eq!(
        stored_level(&pool, &p).await,
        0,
        "the operator's level lands after the lowering"
    );
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_not_matching_the_order_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let o = w
        .svc
        .start_checkout(user(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let mut wrong = payment(&o);
    wrong.amount += 1;
    assert_eq!(w.svc.mark_paid(wrong).await.unwrap_err().status, Status::Invalid);
    assert_eq!(order(&w.svc, &o.id).await.state, OrderState::Pending);
    assert_eq!(paid_events(&pool, &o.id).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn set_stock_with_the_order_reflected_leaves_available_unchanged() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let source = unique("f");
    let (p, r) = fed_product(&w.svc, &pool, &source, 10).await;
    let o = paid_order(&w.svc, vec![line(&p, 2)]).await;
    assert!(committed(&pool, &o.id, &p).await);
    assert_eq!(available(&w.svc, &p).await, 8);
    w.svc
        .set_stock(source.clone(), vec![level(&r, 8, 2)], vec![o.id.clone()])
        .await
        .unwrap();
    assert_eq!(available(&w.svc, &p).await, 8);
    assert!(!committed(&pool, &o.id, &p).await);

    let (q, rq) = fed_product(&w.svc, &pool, &source, 10).await;
    let o2 = paid_order(&w.svc, vec![line(&q, 2)]).await;
    w.svc
        .set_stock(source.clone(), vec![level(&rq, 8, 2)], Vec::new())
        .await
        .unwrap();
    assert_eq!(
        available(&w.svc, &q).await,
        6,
        "without the reflected list the sale counts twice"
    );
    cleanup(&pool, &o.id).await;
    cleanup(&pool, &o2.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reflected_order_keeps_lines_of_products_with_no_applied_level() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let source = unique("f");
    let (a, ra) = fed_product(&w.svc, &pool, &source, 10).await;
    let (b, rb) = fed_product(&w.svc, &pool, &source, 10).await;
    let (c, _) = fed_product(&w.svc, &pool, &source, 10).await;
    let o = paid_order(&w.svc, vec![line(&a, 1), line(&b, 1), line(&c, 1)]).await;
    let other = unique("g");
    let (x, _) = fed_product(&w.svc, &pool, &other, 10).await;
    let ox = paid_order(&w.svc, vec![line(&x, 1)]).await;
    w.svc
        .set_stock(
            source.clone(),
            vec![level(&ra, 9, 2), level(&rb, 9, 1)],
            vec![o.id.clone(), ox.id.clone(), "no-such-order".into()],
        )
        .await
        .unwrap();
    assert!(!committed(&pool, &o.id, &a).await, "a's level applied: its line drops");
    assert!(committed(&pool, &o.id, &b).await, "b's level was stale: its line stays");
    assert!(committed(&pool, &o.id, &c).await, "c got no level: its line stays");
    assert!(
        committed(&pool, &ox.id, &x).await,
        "an order of another source is ignored"
    );
    assert_eq!(available(&w.svc, &a).await, 9);
    assert_eq!(available(&w.svc, &b).await, 9);
    cleanup(&pool, &o.id).await;
    cleanup(&pool, &ox.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_level_drop_under_committed_flags_out_of_stock() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let source = unique("f");
    let (p, r) = fed_product(&w.svc, &pool, &source, 5).await;
    let o = paid_order(&w.svc, vec![line(&p, 3)]).await;
    w.svc
        .set_stock(source.clone(), vec![level(&r, 3, 2)], Vec::new())
        .await
        .unwrap();
    assert_eq!(
        order(&w.svc, &o.id).await.attention,
        None,
        "a level equal to committed is not short"
    );
    w.svc
        .set_stock(source.clone(), vec![level(&r, 2, 3)], Vec::new())
        .await
        .unwrap();
    let flagged = order(&w.svc, &o.id).await;
    assert_eq!(flagged.attention.map(|a| a.reason), Some(AttentionReason::OutOfStock));
    cleanup(&pool, &o.id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payment_after_cancel_revives_the_order_with_the_flag() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let o = w
        .svc
        .start_checkout(user(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    sqlx::query("UPDATE store.orders SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(&o.id)
        .execute(&pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    while cancel_expired_on(&mut conn, 256).await.unwrap() > 0 {}
    drop(conn);
    assert_eq!(order(&w.svc, &o.id).await.state, OrderState::Cancelled);
    assert_eq!(
        w.svc.mark_paid(payment(&o)).await.unwrap(),
        PaidOutcome::PaidAfterCancel
    );
    let revived = order(&w.svc, &o.id).await;
    assert_eq!(revived.state, OrderState::Paid);
    assert_eq!(
        revived.attention.map(|a| a.reason),
        Some(AttentionReason::PaidAfterCancel)
    );
    assert_eq!(paid_events(&pool, &o.id).await, 1);
    assert!(committed(&pool, &o.id, &p).await);
    cleanup(&pool, &o.id).await;
}
