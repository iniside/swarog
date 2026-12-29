use testdb::test_pool;

use super::purge_user;

/// The mark waits for a writer that holds the account's lock and is there once, however often the event comes.
#[tokio::test]
async fn a_deleted_account_is_marked_once_and_under_its_lock() {
    let Some(pool) = test_pool().await else { return };
    for _ in 0..2 {
        crate::schema::ddl(&pool).run().await.unwrap();
    }
    let user: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&pool)
        .await
        .unwrap();

    let mut writer = pool.begin().await.unwrap();
    sqlx::query("SELECT subscriptions.lock_user($1)")
        .bind(&user)
        .execute(&mut *writer)
        .await
        .unwrap();
    let mut deletion = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL lock_timeout = '200ms'")
        .execute(&mut *deletion)
        .await
        .unwrap();
    assert!(purge_user(&mut deletion, &user).await.is_err(), "the lock is held");
    deletion.rollback().await.unwrap();
    writer.commit().await.unwrap();

    for _ in 0..2 {
        let mut deletion = pool.begin().await.unwrap();
        purge_user(&mut deletion, &user).await.unwrap();
        deletion.commit().await.unwrap();
    }
    let marks: i64 = sqlx::query_scalar("SELECT count(*) FROM subscriptions.purged_users WHERE user_id = $1")
        .bind(&user)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(marks, 1);
}
