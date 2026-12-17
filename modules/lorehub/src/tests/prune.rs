//! The `lorehub.events` prune, reached through a real delivery of `scheduler.fired` to the
//! subscription `init` registers.

use super::*;
use crate::prune::{prune, PruneHandler, PRUNE_BATCH, PRUNE_SCHEDULE_NAME, PRUNE_SUB};
use crate::store::CREATE_INTENT;
use bus::{AnyTx, Delivery, TxHandler};

/// A migrated pool and a context over a real durable plane on which `init` ran, with every
/// earlier `scheduler.fired` already delivered; `None` without a local Postgres.
async fn wired_for_delivery() -> Option<(PgPool, Context, asyncevents::testing::TestTransport, Lorehub)> {
    let pool = test_pool().await?;
    let dsn = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable".into());
    asyncevents::Plane::new(pool.clone(), dsn)
        .unwrap()
        .migrate()
        .await
        .unwrap();
    Lorehub::with_env(login_env())
        .migrate(&Context::with_db(pool.clone()))
        .await
        .unwrap();
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let module = init_on(
        &ctx,
        FakeCatalog::new([]),
        login_env(),
        Arc::new(Unused),
        Arc::new(Unused),
    )
    .unwrap();
    // A retained fire of this schedule from another run must not land after the seeding.
    while transport.deliver_all().await.unwrap() > 0 {}
    Some((pool, ctx, transport, module))
}

/// Emits a fire named `name` and waits for its one delivery: `deliver_all` may defer an event
/// behind a concurrently open transaction, so it is polled.
async fn fire(ctx: &Context, pool: &PgPool, transport: &asyncevents::testing::TestTransport, name: &str) {
    let mut tx = pool.begin().await.unwrap();
    let fired = schedulerevents::Fired { name: name.into() };
    ctx.bus()
        .emit_tx(AnyTx::new(&mut *tx), &schedulerevents::FIRED, &fired)
        .await
        .unwrap();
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

/// Inserts a `lorehub.events` row of `repository` dated `age_days` before the database's `now()`.
async fn seed(pool: &PgPool, repository: &RepositoryId, age_days: i32) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO lorehub.events (repository, topic, at, summary) \
         VALUES ($1, 'lorehub.prune_test', now() - make_interval(days => $2), '{}'::jsonb) RETURNING id",
    )
    .bind(&repository[..])
    .bind(age_days)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn kept(pool: &PgPool, id: i64) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM lorehub.events WHERE id = $1)")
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
    assert_eq!(
        failures, 0,
        "the prune must not have failed; last_error = {last_error:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prune_fire_deletes_only_rows_older_than_ninety_days() {
    let Some((pool, ctx, transport, _module)) = wired_for_delivery().await else {
        return;
    };
    let repository: RepositoryId = rand::random();
    let old = seed(&pool, &repository, 91).await;
    let young = seed(&pool, &repository, 89).await;

    fire(&ctx, &pool, &transport, schedulerevents::schedule_names::AUDIT_PRUNE).await;
    assert!(
        kept(&pool, old).await,
        "another schedule's fire must not prune lorehub.events"
    );

    fire(&ctx, &pool, &transport, PRUNE_SCHEDULE_NAME).await;
    assert!(!kept(&pool, old).await, "the 91-day-old row must go");
    assert!(kept(&pool, young).await, "the 89-day-old row must stay");
    assert_unpoisoned(&pool).await;

    // A redelivery or a second replica's fire repeats the delete and finds nothing left to remove.
    fire(&ctx, &pool, &transport, PRUNE_SCHEDULE_NAME).await;
    assert!(kept(&pool, young).await);
    assert_unpoisoned(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(prune(&mut conn).await.unwrap(), 0, "a second delete deletes nothing");

    sqlx::query("DELETE FROM lorehub.events WHERE repository = $1")
        .bind(&repository[..])
        .execute(&pool)
        .await
        .unwrap();
}

/// The watermarked loop, measured by a statement-level trigger counting every DELETE: no single
/// statement exceeds `PRUNE_BATCH`, and one fire keeps going until a short batch. Everything runs
/// in one transaction that is rolled back, so the table is untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_fire_loops_batched_deletes_and_never_exceeds_the_batch_per_statement() {
    let Some(pool) = test_pool().await else { return };
    Lorehub::with_env(login_env())
        .migrate(&Context::with_db(pool.clone()))
        .await
        .unwrap();
    let seeded = PRUNE_BATCH * 2 + 7;
    let repository: RepositoryId = rand::random();

    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql(
        // `CREATE TRIGGER` takes SHARE ROW EXCLUSIVE on the table: bounded, so a concurrent long
        // transaction fails this test instead of hanging every other writer.
        "SET LOCAL lock_timeout = '5s'; SET LOCAL statement_timeout = '60s'; \
         CREATE TEMP TABLE lore_prune_probe (seq serial, n bigint) ON COMMIT DROP; \
         CREATE FUNCTION pg_temp.lore_prune_probe_log() RETURNS trigger LANGUAGE plpgsql AS $fn$ \
           BEGIN INSERT INTO lore_prune_probe (n) SELECT count(*) FROM removed; RETURN NULL; END $fn$; \
         CREATE TRIGGER lorehub_events_prune_probe AFTER DELETE ON lorehub.events \
           REFERENCING OLD TABLE AS removed FOR EACH STATEMENT \
           EXECUTE FUNCTION pg_temp.lore_prune_probe_log();",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    // Each row has its own `at` (row n is n ms older than the base), so the watermark round-trips
    // a real timestamp between batches. Row `seeded - PRUNE_BATCH` is the 257th oldest; it shares
    // the 256th oldest's `at`, so the tie straddles the first batch boundary and only a `>=` floor
    // reaches the row left behind.
    sqlx::query(
        "INSERT INTO lorehub.events (repository, topic, at, summary) \
         SELECT $3, 'lorehub.prune_test', now() - make_interval(days => 99) \
                  - make_interval(secs => (CASE WHEN n = $2 THEN n + 1 ELSE n END) / 1000.0), '{}'::jsonb \
           FROM generate_series(1, $1) AS n",
    )
    .bind(seeded)
    .bind(seeded - PRUNE_BATCH)
    .bind(&repository[..])
    .execute(&mut *tx)
    .await
    .unwrap();

    let payload = serde_json::to_vec(&schedulerevents::Fired {
        name: PRUNE_SCHEDULE_NAME.into(),
    })
    .unwrap();
    PruneHandler
        .call(
            Delivery {
                event_id: "lore-prune-probe-event",
                tx: AnyTx::new(&mut *tx),
            },
            payload,
        )
        .await
        .expect("the prune must answer Ok");

    let counts: Vec<i64> = sqlx::query_scalar("SELECT n FROM lore_prune_probe ORDER BY seq")
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM lorehub.events WHERE repository = $1")
        .bind(&repository[..])
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(
        counts.len() >= 3,
        "{seeded} stale rows at {PRUNE_BATCH} per statement take at least 3 statements; got {counts:?}"
    );
    assert!(
        counts.iter().all(|n| *n <= PRUNE_BATCH),
        "no statement deletes more than PRUNE_BATCH rows; got {counts:?}"
    );
    assert!(
        *counts.last().unwrap() < PRUNE_BATCH,
        "the loop ends on a short batch; got {counts:?}"
    );
    assert_eq!(left, 0, "every stale row goes in the one fire; got {counts:?}");
    tx.rollback().await.unwrap();
}

/// An expired intent goes unless its repository's row is pending, which a later register repeat
/// settles through it; a live intent stays. Run in one transaction that is rolled back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prune_fire_keeps_live_intents_and_those_of_pending_rows() {
    let Some(pool) = test_pool().await else { return };
    Lorehub::with_env(login_env())
        .migrate(&Context::with_db(pool.clone()))
        .await
        .unwrap();
    let [lone, pending, granted, live]: [RepositoryId; 4] = rand::random();

    let mut tx = pool.begin().await.unwrap();
    for (id, row) in [
        (&pending, Some(false)),
        (&granted, Some(true)),
        (&lone, None),
        (&live, None),
    ] {
        if let Some(granted) = row {
            sqlx::query(
                "INSERT INTO lorehub.repositories (id, name, registered_by, granted) VALUES ($1, 'alpha', 'p1', $2)",
            )
            .bind(&id[..])
            .bind(granted)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        let minutes = if id == &live { 10 } else { -60 };
        sqlx::query(
            "INSERT INTO lorehub.repository_intents (repository_id, action, user_id, name, expires_at) \
             VALUES ($1, $2, 'p1', 'alpha', now() + make_interval(mins => $3))",
        )
        .bind(&id[..])
        .bind(CREATE_INTENT)
        .bind(minutes)
        .execute(&mut *tx)
        .await
        .unwrap();
    }

    let payload = serde_json::to_vec(&schedulerevents::Fired {
        name: PRUNE_SCHEDULE_NAME.into(),
    })
    .unwrap();
    PruneHandler
        .call(
            Delivery {
                event_id: "lore-intent-prune-event",
                tx: AnyTx::new(&mut *tx),
            },
            payload,
        )
        .await
        .expect("the prune must answer Ok");

    let ids: Vec<Vec<u8>> = [lone, pending, granted, live].iter().map(|id| id.to_vec()).collect();
    let mut left: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT repository_id FROM lorehub.repository_intents WHERE repository_id = ANY($1)")
            .bind(&ids)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    left.sort();
    let mut want = vec![pending.to_vec(), live.to_vec()];
    want.sort();
    assert_eq!(left, want, "the pending row's and the live intent stay");
    tx.rollback().await.unwrap();
}
