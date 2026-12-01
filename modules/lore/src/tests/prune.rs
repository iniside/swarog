//! The `lore.events` prune, reached through a real delivery of `scheduler.fired` to the
//! subscription `init` registers.

use super::*;
use bus::AnyTx;
use crate::prune::{prune, PRUNE_SCHEDULE_NAME, PRUNE_SUB};

/// A migrated pool and a context over a real durable plane on which `init` ran, with every
/// earlier `scheduler.fired` already delivered; `None` without a local Postgres.
async fn wired_for_delivery() -> Option<(PgPool, Context, asyncevents::testing::TestTransport, Lore)> {
    let pool = test_pool().await?;
    let dsn = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable".into());
    asyncevents::Plane::new(pool.clone(), dsn).unwrap().migrate().await.unwrap();
    Lore::with_env(login_env()).migrate(&Context::with_db(pool.clone())).await.unwrap();
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let module = init_on(&ctx, FakeCatalog::new([]), login_env(), Arc::new(Unused), Arc::new(Unused)).unwrap();
    // A retained fire of this schedule from another run must not land after the seeding.
    while transport.deliver_all().await.unwrap() > 0 {}
    Some((pool, ctx, transport, module))
}

/// Emits a fire named `name` and waits for its one delivery: `deliver_all` may defer an event
/// behind a concurrently open transaction, so it is polled.
async fn fire(ctx: &Context, pool: &PgPool, transport: &asyncevents::testing::TestTransport, name: &str) {
    let mut tx = pool.begin().await.unwrap();
    let fired = schedulerevents::Fired { name: name.into() };
    ctx.bus().emit_tx(AnyTx::new(&mut *tx), &schedulerevents::FIRED, &fired).await.unwrap();
    tx.commit().await.unwrap();
    for _ in 0..500 {
        match transport.deliver_all().await.unwrap() {
            0 => tokio::time::sleep(Duration::from_millis(20)).await,
            1 => return,
            n => panic!("one fire, {n} deliveries"),
        }
    }
    panic!("the {name} fire was never delivered");
}

/// Inserts a `lore.events` row of `repository` dated `age_days` before the database's `now()`.
async fn seed(pool: &PgPool, repository: &RepositoryId, age_days: i32) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO lore.events (repository, topic, at, summary) \
         VALUES ($1, 'lore.prune_test', now() - make_interval(days => $2), '{}'::jsonb) RETURNING id",
    )
    .bind(&repository[..])
    .bind(age_days)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn kept(pool: &PgPool, id: i64) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM lore.events WHERE id = $1)")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A handler that returned `Err` leaves `consecutive_failures` above zero.
async fn assert_unpoisoned(pool: &PgPool) {
    let (state, failures, last_error): (String, i32, Option<String>) = sqlx::query_as(
        "SELECT state, consecutive_failures, last_error FROM asyncevents.subscriptions WHERE subscription_id = $1",
    )
    .bind(PRUNE_SUB.id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(state, "active");
    assert_eq!(failures, 0, "the prune must not have failed; last_error = {last_error:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prune_fire_deletes_only_rows_older_than_ninety_days() {
    let Some((pool, ctx, transport, _module)) = wired_for_delivery().await else { return };
    let repository: RepositoryId = rand::random();
    let old = seed(&pool, &repository, 91).await;
    let young = seed(&pool, &repository, 89).await;

    fire(&ctx, &pool, &transport, schedulerevents::schedule_names::AUDIT_PRUNE).await;
    assert!(kept(&pool, old).await, "another schedule's fire must not prune lore.events");

    fire(&ctx, &pool, &transport, PRUNE_SCHEDULE_NAME).await;
    assert!(!kept(&pool, old).await, "the 91-day-old row must go");
    assert!(kept(&pool, young).await, "the 89-day-old row must stay");
    assert_unpoisoned(&pool).await;

    // A redelivery or a second replica's fire finds nothing left to delete.
    fire(&ctx, &pool, &transport, PRUNE_SCHEDULE_NAME).await;
    assert!(kept(&pool, young).await);
    assert_unpoisoned(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(prune(&mut conn).await.unwrap(), 0, "a second delete deletes nothing");

    sqlx::query("DELETE FROM lore.events WHERE repository = $1")
        .bind(&repository[..])
        .execute(&pool)
        .await
        .unwrap();
}
