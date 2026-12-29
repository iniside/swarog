use std::sync::Arc;
use std::time::Duration;

use bus::Bus;
use sqlx::{PgConnection, PgPool};

/// The schema as the module makes it, twice, as a second start does.
pub(crate) async fn migrated(pool: &PgPool) {
    for _ in 0..2 {
        crate::schema::ddl(pool).run().await.unwrap();
    }
}

/// A bus whose events are kept in `asyncevents.events` of the test database.
pub(crate) async fn bus(pool: &PgPool) -> Arc<Bus> {
    let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn()).unwrap();
    plane.migrate().await.unwrap();
    Arc::new(Bus::with_transport(
        asyncevents::testing::transport(pool.clone()).handle(),
    ))
}

pub(crate) async fn unique(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Returns once another session waits for a lock of `holder`. Not by `pg_stat_activity`, which shows a transaction
/// the sessions of its first look, so never one that connects later.
pub(crate) async fn someone_waits(holder: &mut PgConnection) {
    let blocked = "SELECT EXISTS (SELECT 1 FROM pg_locks \
                    WHERE NOT granted AND pg_backend_pid() = ANY (pg_blocking_pids(pid)))";
    let wait = async {
        while !sqlx::query_scalar::<_, bool>(blocked)
            .fetch_one(&mut *holder)
            .await
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("the other writer waits");
}
