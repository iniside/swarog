//! The module over a test database, shared by the tests.

use std::sync::Arc;

use lifecycle::{Context, Module};
use opsapi::Identity;
use sqlx::PgPool;
use wishesapi::Wishlist;

use crate::WishesModule;

/// The module registered, migrated and wired over `pool`; the capability it provides.
pub(crate) async fn wishlist(pool: &PgPool) -> Arc<dyn Wishlist> {
    asyncevents::Plane::new(pool.clone(), testdb::dsn())
        .unwrap()
        .migrate()
        .await
        .unwrap();
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let m = WishesModule::new();
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
    m.init(&ctx).unwrap();
    assert_eq!(ctx.contributions(opsapi::SLOT).len(), 1);
    ctx.registry()
        .require::<dyn Wishlist>(wishesapi::wishlist_rpc::REGISTRY_KEY)
}

pub(crate) async fn uuid(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Puts a product on the list as added `micros` microseconds after the start of 2026.
pub(crate) async fn plant(pool: &PgPool, user: &str, product: &str, micros: i64) {
    sqlx::query(
        "INSERT INTO wishes.items (user_id, product_id, added_at) \
         VALUES ($1, $2, timestamptz '2026-01-01T00:00:00Z' + $3 * interval '1 microsecond')",
    )
    .bind(user)
    .bind(product)
    .bind(micros)
    .execute(pool)
    .await
    .unwrap();
}

pub(crate) async fn products_of(wishlist: &Arc<dyn Wishlist>, user: &str) -> Vec<String> {
    let list = wishlist.my_list(Identity::user(user.to_string())).await.unwrap();
    list.items.into_iter().map(|wish| wish.product_id).collect()
}

/// An empty database, its name and a pool over it: a sweep takes every tombstone of its database, so a
/// test that says which ones it leaves needs its own. The caller ends with [`drop_database`].
pub(crate) async fn own_database(shared: &PgPool) -> (String, PgPool) {
    let database: String = sqlx::query_scalar("SELECT 'wishes_test_' || replace(gen_random_uuid()::text, '-', '')")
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
    (database, own)
}

/// No `FORCE`: the server then stops an autovacuum worker in the database itself, which `FORCE` may not
/// do without superuser.
pub(crate) async fn drop_database(shared: &PgPool, database: &str, own: PgPool) {
    own.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
}
