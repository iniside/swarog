use std::time::{Duration, Instant};

use bus::{AnyTx, Delivery, TxHandler};
use opsapi::{Error, Identity, Status};
use sqlx::{PgConnection, PgPool};
use storeapi::{CartLine, StockLevel};
use testdb::test_pool;
use tokio::task::JoinHandle;

use crate::sweep::{ReservationSweep, RESERVATIONS_SCHEDULE_NAME};
use crate::tests::{decl, id_of, service, unique, DB_LOCK};

const TTL: Duration = Duration::from_secs(600);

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

async fn own_product(svc: &crate::Service, pool: &PgPool, stock: i64) -> String {
    let r = unique("own-");
    svc.upsert_own_products(vec![decl(&r, 100)]).await.unwrap();
    svc.set_own_level(r.clone(), stock).await.unwrap();
    id_of(pool, storeapi::SOURCE_OWN, &r).await
}

async fn available(svc: &crate::Service, id: &str) -> i64 {
    svc.get_product(Identity::user("tester"), id.into())
        .await
        .unwrap()
        .stock
        .available
}

async fn reservations(pool: &PgPool, product_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM store.reservations WHERE product_id = $1")
        .bind(product_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn backend_pid(conn: &mut PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(conn)
        .await
        .unwrap()
}

/// True once `pid` waits on a lock; false when `task` finished without waiting.
async fn waits_on_lock<T>(pool: &PgPool, pid: i32, task: &JoinHandle<T>) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if task.is_finished() {
            return false;
        }
        let wait: Option<Option<String>> =
            sqlx::query_scalar("SELECT wait_event_type FROM pg_stat_activity WHERE pid = $1")
                .bind(pid)
                .fetch_optional(pool)
                .await
                .unwrap();
        if wait.flatten().as_deref() == Some("Lock") {
            return true;
        }
        assert!(Instant::now() < deadline, "backend {pid} neither waited nor finished");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// One reservation in its own transaction, reporting its backend pid before it reserves.
fn spawn_reserve(
    pool: &PgPool,
    svc: &std::sync::Arc<crate::Service>,
    hold: String,
    lines: Vec<CartLine>,
) -> (JoinHandle<Result<(), Error>>, tokio::sync::oneshot::Receiver<i32>) {
    let (pid_tx, pid_rx) = tokio::sync::oneshot::channel();
    let (pool, svc) = (pool.clone(), svc.clone());
    let task = tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        pid_tx.send(backend_pid(&mut tx).await).unwrap();
        let r = svc.reserve_on(&mut tx, &hold, &lines, TTL).await;
        tx.commit().await.unwrap();
        r
    });
    (task, pid_rx)
}

#[tokio::test]
async fn a_stale_source_rev_is_ignored() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![decl("a", 1), decl("b", 1)])
        .await
        .unwrap();
    let (a, b) = (id_of(&pool, &source, "a").await, id_of(&pool, &source, "b").await);
    let mut conn = pool.acquire().await.unwrap();

    let applied = svc
        .apply_levels_on(&mut conn, &source, &[level("a", 10, 5)])
        .await
        .unwrap();
    assert_eq!(applied, vec![a.clone()]);
    let applied = svc
        .apply_levels_on(&mut conn, &source, &[level("a", 3, 4), level("b", 7, 1)])
        .await
        .unwrap();
    assert_eq!(applied, vec![b.clone()], "an older rev is not applied");
    assert_eq!(available(&svc, &a).await, 10);
    let applied = svc
        .apply_levels_on(&mut conn, &source, &[level("a", 4, 5)])
        .await
        .unwrap();
    assert!(applied.is_empty(), "an equal rev is stale too");
    assert_eq!(available(&svc, &a).await, 10);
    let applied = svc
        .apply_levels_on(&mut conn, &source, &[level("a", 2, 6)])
        .await
        .unwrap();
    assert_eq!(applied, vec![a.clone()]);
    assert_eq!(available(&svc, &a).await, 2);

    svc.retire(source.clone(), "b".into()).await.unwrap();
    let applied = svc
        .apply_levels_on(&mut conn, &source, &[level("b", 99, 99), level("unknown", 5, 1)])
        .await
        .unwrap();
    assert!(applied.is_empty(), "a retired or unknown reference gets no level");
    assert_eq!(available(&svc, &b).await, 7);

    let e = svc
        .apply_levels_on(&mut conn, storeapi::SOURCE_OWN, &[level("a", 1, 9)])
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    let e = svc
        .apply_levels_on(&mut conn, &source, &[level("a", -1, 9)])
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Invalid);
}

#[tokio::test]
async fn own_levels_overwrite_and_bump_the_rev() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let id = own_product(&svc, &pool, 4).await;
    let r: String = sqlx::query_scalar("SELECT external_ref FROM store.products WHERE id = $1")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap();
    svc.set_own_level(r.clone(), 9).await.unwrap();
    let (lvl, rev): (i64, i64) =
        sqlx::query_as("SELECT level, source_rev FROM store.stock_levels WHERE product_id = $1")
            .bind(&id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((lvl, rev), (9, 2));
    let e = svc.set_own_level(unique("missing-"), 1).await.unwrap_err();
    assert_eq!(e.status, Status::NotFound);
    svc.retire_own(r.clone()).await.unwrap();
    let e = svc.set_own_level(r, 1).await.unwrap_err();
    assert_eq!(e.status, Status::NotFound);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_connections_racing_for_the_last_unit_leave_one_reservation() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let id = own_product(&svc, &pool, 1).await;

    let mut first = pool.begin().await.unwrap();
    svc.reserve_on(&mut first, &unique("hold-"), &[line(&id, 1)], TTL)
        .await
        .unwrap();
    let (second, pid) = spawn_reserve(&pool, &svc, unique("hold-"), vec![line(&id, 1)]);
    let waited = waits_on_lock(&pool, pid.await.unwrap(), &second).await;
    first.commit().await.unwrap();
    let second = second.await.unwrap();

    assert_eq!(
        reservations(&pool, &id).await,
        1,
        "exactly one reservation of the last unit"
    );
    assert_eq!(second.unwrap_err().status, Status::Conflict);
    assert!(waited, "the second reservation waits on the product row lock");
    assert_eq!(available(&svc, &id).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn opposite_order_multi_line_reservations_both_finish() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let (p, q) = (own_product(&svc, &pool, 5).await, own_product(&svc, &pool, 5).await);
    let (lo, hi) = if p < q { (p, q) } else { (q, p) };

    // Holding `hi` queues both reservations behind it, so their lock order decides.
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM store.products WHERE id = $1 FOR NO KEY UPDATE")
        .bind(&hi)
        .execute(&mut *blocker)
        .await
        .unwrap();
    let (a, a_pid) = spawn_reserve(&pool, &svc, unique("hold-"), vec![line(&hi, 1), line(&lo, 1)]);
    assert!(waits_on_lock(&pool, a_pid.await.unwrap(), &a).await);
    let (b, b_pid) = spawn_reserve(&pool, &svc, unique("hold-"), vec![line(&lo, 1), line(&hi, 1)]);
    assert!(waits_on_lock(&pool, b_pid.await.unwrap(), &b).await);
    blocker.commit().await.unwrap();

    let both = tokio::time::timeout(Duration::from_secs(10), async { (a.await.unwrap(), b.await.unwrap()) })
        .await
        .expect("both reservations finish");
    both.0.unwrap();
    both.1.unwrap();
    assert_eq!(reservations(&pool, &lo).await, 2);
    assert_eq!(reservations(&pool, &hi).await, 2);
    assert_eq!((available(&svc, &lo).await, available(&svc, &hi).await), (3, 3));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reverse_order_upsert_and_a_reservation_both_finish() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![decl("x", 1), decl("y", 1)])
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    svc.apply_levels_on(&mut conn, &source, &[level("x", 5, 1), level("y", 5, 1)])
        .await
        .unwrap();
    drop(conn);
    let (x, y) = (id_of(&pool, &source, "x").await, id_of(&pool, &source, "y").await);
    let ((lo, _), (hi, hi_ref)) = if x < y {
        ((x, "x"), (y, "y"))
    } else {
        ((y, "y"), (x, "x"))
    };
    let lo_ref = if hi_ref == "x" { "y" } else { "x" };

    // The upsert queues on `hi` first, then the reservation (holding `lo`) behind it.
    let mut blocker = pool.begin().await.unwrap();
    let blocker_pid = backend_pid(&mut blocker).await;
    sqlx::query("SELECT 1 FROM store.products WHERE id = $1 FOR NO KEY UPDATE")
        .bind(&hi)
        .execute(&mut *blocker)
        .await
        .unwrap();
    let upsert = {
        let (svc, source) = (svc.clone(), source.clone());
        tokio::spawn(async move {
            svc.upsert_products(source, vec![decl(hi_ref, 2), decl(lo_ref, 2)])
                .await
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let queued: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY (pg_blocking_pids(pid)))")
                .bind(blocker_pid)
                .fetch_one(&pool)
                .await
                .unwrap();
        if queued {
            break;
        }
        assert!(!upsert.is_finished(), "the upsert finished past the blocker");
        assert!(Instant::now() < deadline, "the upsert never queued behind the blocker");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (reserve, pid) = spawn_reserve(&pool, &svc, unique("hold-"), vec![line(&lo, 1), line(&hi, 1)]);
    assert!(waits_on_lock(&pool, pid.await.unwrap(), &reserve).await);
    blocker.commit().await.unwrap();

    let both = tokio::time::timeout(Duration::from_secs(10), async {
        (upsert.await.unwrap(), reserve.await.unwrap())
    })
    .await
    .expect("the upsert and the reservation finish");
    both.0.unwrap();
    both.1.unwrap();
    assert_eq!((available(&svc, &lo).await, available(&svc, &hi).await), (4, 4));
}

#[tokio::test]
async fn expiry_releases_and_the_schedule_sweeps_expired_rows() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let id = own_product(&svc, &pool, 1).await;
    let (old, new) = (unique("hold-"), unique("hold-"));
    let mut conn = pool.acquire().await.unwrap();

    svc.reserve_on(&mut conn, &old, &[line(&id, 1)], TTL).await.unwrap();
    assert_eq!(available(&svc, &id).await, 0);
    let e = svc.reserve_on(&mut conn, &new, &[line(&id, 1)], TTL).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict);

    sqlx::query("UPDATE store.reservations SET expires_at = now() - interval '1 second' WHERE hold_id = $1")
        .bind(&old)
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(available(&svc, &id).await, 1, "an expired reservation holds nothing");
    svc.reserve_on(&mut conn, &new, &[line(&id, 1)], TTL).await.unwrap();
    drop(conn);

    let fire = |name: &str| serde_json::to_vec(&serde_json::json!({ "name": name })).unwrap();
    for (name, left) in [("some-other-job", 2), (RESERVATIONS_SCHEDULE_NAME, 1)] {
        let mut tx = pool.begin().await.unwrap();
        let delivery = Delivery {
            event_id: "store:test",
            tx: AnyTx::new(&mut *tx),
        };
        ReservationSweep.call(delivery, fire(name)).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(reservations(&pool, &id).await, left, "after a {name} fire");
    }
    let kept: String = sqlx::query_scalar("SELECT hold_id FROM store.reservations WHERE product_id = $1")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept, new, "the live reservation stays");
}

#[tokio::test]
async fn reservation_refusals() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let id = own_product(&svc, &pool, 3).await;
    let mut conn = pool.acquire().await.unwrap();
    let hold = unique("hold-");

    for bad in [
        vec![],
        vec![line(&id, 0)],
        vec![line(&id, storeapi::MAX_LINE_QUANTITY + 1)],
    ] {
        let e = svc.reserve_on(&mut conn, &hold, &bad, TTL).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid);
    }
    let e = svc.reserve_on(&mut conn, "", &[line(&id, 1)], TTL).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    let unknown = "00000000-0000-4000-8000-000000000000";
    let e = svc
        .reserve_on(&mut conn, &hold, &[line(&id, 1), line(unknown, 1)], TTL)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::NotFound);
    let e = svc
        .reserve_on(&mut conn, &hold, &[line(&id, 2), line(&id, 2)], TTL)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Conflict, "lines of one product add up");
    assert_eq!(reservations(&pool, &id).await, 0, "a refused reservation holds nothing");

    svc.reserve_on(&mut conn, &hold, &[line(&id, 1)], TTL).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let e = svc.reserve_on(&mut tx, &hold, &[line(&id, 1)], TTL).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict, "a hold reserves once");
    drop(tx);

    let r: String = sqlx::query_scalar("SELECT external_ref FROM store.products WHERE id = $1")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap();
    svc.retire_own(r).await.unwrap();
    let e = svc
        .reserve_on(&mut conn, &unique("hold-"), &[line(&id, 1)], TTL)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Conflict, "a retired product is off sale");
    assert_eq!(
        svc.get_product(Identity::user("tester"), id)
            .await
            .unwrap()
            .stock
            .available,
        2,
        "readable after retire"
    );
}
