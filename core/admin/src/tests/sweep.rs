//! The expired-row sweep: it runs with the module's lifecycle, with no request to the portal.

use std::time::Duration;

use sqlx::PgPool;

use super::super::*;
use super::support::*;
use crate::sweep::{self, BATCH};

/// A click row expiring `secs` from now, claimed just now when `claimed`.
async fn form_row(pool: &PgPool, id: &str, secs: i32, claimed: bool) {
    sqlx::query(
        "INSERT INTO admin.forms (id, login, module, action, spec, incarnation, expires_at, claimed_at) \
         VALUES ($1, 'op', 'ledger', 'grant', '{\"kind\":\"Click\"}', 'i', \
         now() + make_interval(secs => $2), CASE WHEN $3 THEN now() END)",
    )
    .bind(id)
    .bind(f64::from(secs))
    .bind(claimed)
    .execute(pool)
    .await
    .unwrap();
}

async fn reveal_row(pool: &PgPool, token: &str, age_secs: u64) {
    sqlx::query(
        "INSERT INTO admin.reveals (token, reveal, created_at) VALUES ($1, '{}', now() - make_interval(secs => $2))",
    )
    .bind(token)
    .bind(age_secs as f64)
    .execute(pool)
    .await
    .unwrap();
}

async fn forms_like(pool: &PgPool, prefix: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM admin.forms WHERE starts_with(id, $1)")
        .bind(prefix)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn has_reveal(pool: &PgPool, token: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM admin.reveals WHERE token = $1)")
        .bind(token)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn gone(pool: &PgPool, prefix: &str) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while forms_like(pool, prefix).await != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expired rows {prefix} were not swept"));
}

async fn cleanup(pool: &PgPool, run: &str) {
    sqlx::query("DELETE FROM admin.forms WHERE starts_with(id, $1)")
        .bind(run)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM admin.reveals WHERE starts_with(token, $1)")
        .bind(run)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_started_module_drops_expired_rows_nobody_asked_for_and_keeps_the_rest() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let run = uniq("sweep-start");
    form_row(&pool, &format!("{run}:expired"), -1, false).await;
    form_row(&pool, &format!("{run}:live"), 3600, false).await;
    form_row(&pool, &format!("{run}:settling"), -1, true).await;
    reveal_row(&pool, &format!("{run}:old"), crate::REVEAL_TTL.as_secs() + 1).await;
    reveal_row(&pool, &format!("{run}:new"), 0).await;

    let ctx = Context::with_db(pool.clone());
    let admin = Admin::new();
    admin.register(&ctx).unwrap();
    {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        admin.init(&ctx).unwrap();
    }
    admin.start(&ctx).await.unwrap();
    // Other tests' prunes share the database, so the rows alone do not show who swept.
    assert!(admin.expiry_sweep.lock().unwrap().is_some(), "start owns the sweep");

    gone(&pool, &format!("{run}:expired")).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while has_reveal(&pool, &format!("{run}:old")).await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the expired reveal was not swept");
    admin.stop(&ctx).await.unwrap();
    assert!(admin.expiry_sweep.lock().unwrap().is_none(), "stop releases the sweep");

    assert_eq!(forms_like(&pool, &format!("{run}:live")).await, 1, "a live form stays");
    assert_eq!(
        forms_like(&pool, &format!("{run}:settling")).await,
        1,
        "a claim in flight keeps its expired row for the settle"
    );
    assert!(has_reveal(&pool, &format!("{run}:new")).await, "a live reveal stays");
    cleanup(&pool, &run).await;
}

/// An empty database holding the admin schema, its name and a pool over it. Every sweep in the
/// shared database takes every expired row, so a test that says which rows one sweep leaves needs
/// its own. The caller ends with [`drop_database`].
async fn own_database(shared: &PgPool) -> (String, PgPool) {
    let database: String = sqlx::query_scalar("SELECT 'admin_test_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(shared)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
    let options = testdb::dsn()
        .parse::<sqlx::postgres::PgConnectOptions>()
        .unwrap()
        .database(&database);
    let own = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .unwrap();
    let ctx = Context::with_db(own.clone());
    let admin = Admin::new();
    admin.register(&ctx).unwrap();
    admin.migrate(&ctx).await.unwrap();
    (database, own)
}

/// No `FORCE`: the server then stops an autovacuum worker in the database itself, which
/// `FORCE` may not do without superuser.
async fn drop_database(shared: &PgPool, database: &str, own: PgPool) {
    own.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
}

/// Another process's sweep, or a request holding a row, is stood in for by a row lock.
#[tokio::test(flavor = "multi_thread")]
async fn the_sweep_passes_a_locked_row_takes_more_than_a_batch_and_repeats() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let run = uniq("sweep-batch");
    let held = format!("{run}:held");
    form_row(&pool, &held, -2, false).await;
    let mut other = pool.begin().await.unwrap();
    // Fails when there is no row to lock: a lock on nothing holds nothing.
    sqlx::query("SELECT 1 FROM admin.forms WHERE id = $1 FOR UPDATE")
        .bind(&held)
        .fetch_one(&mut *other)
        .await
        .unwrap();
    for n in 0..=BATCH {
        form_row(&pool, &format!("{run}:many-{n}"), -1, false).await;
    }

    tokio::time::timeout(Duration::from_secs(10), sweep::drain(&pool))
        .await
        .expect("the sweep must not wait for a locked row");
    assert_eq!(
        forms_like(&pool, &format!("{run}:many-")).await,
        0,
        "one drain takes more than one batch"
    );
    assert_eq!(forms_like(&pool, &held).await, 1, "the locked row is skipped");

    let task = sweep::spawn_every(pool.clone(), Duration::from_millis(50));
    other.rollback().await.unwrap();
    gone(&pool, &held).await;
    form_row(&pool, &format!("{run}:later"), -1, false).await;
    gone(&pool, &format!("{run}:later")).await;
    task.abort();
    let _ = task.await;
    drop_database(&shared, &database, pool).await;
}
