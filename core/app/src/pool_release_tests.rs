//! The production pool cleans a connection up when it is released, before it is idle again.
//! Only another session can see that: every executor call on the same connection waits
//! until ready first, so re-borrowing it would hide a release that skipped the cleanup.

use super::*;
use futures::TryStreamExt as _;
use sqlx::{Connection as _, PgConnection};
use std::time::Duration;

/// Advisory lock key used by these tests only.
const LOCK_KEY: i64 = 0x5357_5247_0002;

/// Rows of 1 KiB the stream test asks for: 16 MiB, far more than the loopback socket
/// buffers hold, so a backend whose rows nobody drains stays `active`.
const WIDE_ROWS: i32 = 16 * 1024;

/// The pool under test, built by the production `pool_options` with one connection, and
/// a separate session that observes it.
async fn pool_of_one_and_observer() -> (PgPool, PgConnection) {
    let mut cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None);
    cfg.db_pool_max = 1;
    let dsn = testdb::dsn();
    let pool = pool_options(&cfg)
        .connect(&dsn)
        .await
        .expect("connect the pool under test");
    let observer = PgConnection::connect(&dsn).await.expect("connect the observer");
    (pool, observer)
}

/// Waits until the one connection is back in the pool. It turns idle only after the
/// release check, so this is the release finishing, not a guess at its duration.
async fn wait_until_released(pool: &PgPool) {
    for _ in 0..1000 {
        if pool.num_idle() == 1 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the connection never came back to the pool");
}

async fn backend_state(observer: &mut PgConnection, pid: i32) -> (Option<String>, Option<String>) {
    sqlx::query_as("SELECT state, wait_event FROM pg_stat_activity WHERE pid = $1")
        .bind(pid)
        .fetch_one(observer)
        .await
        .expect("the pooled backend is in pg_stat_activity")
}

#[tokio::test(flavor = "multi_thread")]
async fn release_rolls_back_a_dropped_transaction_before_the_connection_idles() {
    let Some(_strict) = testdb::test_pool().await else {
        return;
    };
    let (pool, mut observer) = pool_of_one_and_observer().await;

    let mut tx = pool.begin().await.expect("begin");
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .expect("read the pooled backend pid");
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *tx)
        .await
        .expect("take the transaction-scoped lock");
    drop(tx);
    wait_until_released(&pool).await;

    let (state, _) = backend_state(&mut observer, pid).await;
    assert_eq!(
        state.as_deref(),
        Some("idle"),
        "the dropped transaction is still open on {pid}"
    );
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(LOCK_KEY)
        .fetch_one(&mut observer)
        .await
        .expect("try the lock");
    assert!(locked, "the dropped transaction still holds its advisory lock");
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(LOCK_KEY)
        .execute(&mut observer)
        .await
        .expect("unlock");
}

#[tokio::test(flavor = "multi_thread")]
async fn release_drains_a_dropped_stream_before_the_connection_idles() {
    let Some(_strict) = testdb::test_pool().await else {
        return;
    };
    let (pool, mut observer) = pool_of_one_and_observer().await;

    let mut conn = pool.acquire().await.expect("acquire");
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *conn)
        .await
        .expect("read the pooled backend pid");
    {
        let mut rows = sqlx::query("SELECT repeat('x', 1024) FROM generate_series(1, $1)")
            .bind(WIDE_ROWS)
            .fetch(&mut *conn);
        rows.try_next()
            .await
            .expect("first row")
            .expect("the rowset is not empty");
    }
    drop(conn);
    wait_until_released(&pool).await;

    let (state, wait_event) = backend_state(&mut observer, pid).await;
    assert_eq!(
        state.as_deref(),
        Some("idle"),
        "the dropped stream is still running on {pid} (wait_event {wait_event:?})"
    );
}
