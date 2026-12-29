use sqlx::PgPool;

/// The schema as the module makes it, twice, as a second start does.
pub(crate) async fn migrated(pool: &PgPool) {
    for _ in 0..2 {
        crate::schema::ddl(pool).run().await.unwrap();
    }
}

pub(crate) async fn unique(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await
        .unwrap()
}
