//! The review schema guards: the added-column list and the old-schema refusal.

use super::*;

#[test]
fn added_columns_pins_schema_wave_columns() {
    for required in [
        ("merge_requests", "merge_revision"),
        ("reviewers", "verdict_comment"),
        ("comments", "resolved_by_id"),
        ("comments", "resolved_by_handle"),
    ] {
        assert!(
            crate::ADDED_COLUMNS.contains(&required),
            "ADDED_COLUMNS missing {required:?}"
        );
    }
}

#[tokio::test]
async fn stale_table_guard_names_every_added_column() {
    let Some(pool) = test_pool().await else { return };
    let schema: String = sqlx::query_scalar("SELECT 'review_stale_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let run = |sql: String| {
        let pool = pool.clone();
        async move { sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap() }
    };
    crate::refuse_stale_tables(&pool, &schema)
        .await
        .expect("absent tables pass");
    run(format!("CREATE SCHEMA {schema}")).await;
    let remedy = format!("DROP SCHEMA {schema} CASCADE");
    let tables = [
        (
            "merge_requests",
            "merge_requests (id uuid PRIMARY KEY, state text NOT NULL)",
        ),
        ("merge_checks", "merge_checks (id uuid PRIMARY KEY, head text NOT NULL)"),
        ("comments", "comments (id uuid PRIMARY KEY, line bigint NOT NULL)"),
        (
            "reviewers",
            "reviewers (merge_request_id uuid NOT NULL, user_id text NOT NULL)",
        ),
        (
            "merge_attempts",
            "merge_attempts (id uuid PRIMARY KEY, state text NOT NULL)",
        ),
    ];
    let mut checked = 0;
    for (table, ddl) in tables {
        run(format!("CREATE TABLE {schema}.{ddl}")).await;
        for (owner, column) in crate::ADDED_COLUMNS.iter().filter(|(owner, _)| *owner == table) {
            let refused = crate::refuse_stale_tables(&pool, &schema)
                .await
                .unwrap_err()
                .to_string();
            let missing = format!("{owner} has no {column} column");
            assert!(refused.contains(&missing) && refused.contains(&remedy), "{refused}");
            run(format!("ALTER TABLE {schema}.{owner} ADD COLUMN {column} text")).await;
            checked += 1;
        }
        if table == "merge_requests" {
            let refused = crate::refuse_stale_tables(&pool, &schema)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                refused.contains("merge_requests.number is not an identity column") && refused.contains(&remedy),
                "{refused}"
            );
            run(format!("ALTER TABLE {schema}.merge_requests DROP COLUMN number")).await;
            run(format!(
                "ALTER TABLE {schema}.merge_requests ADD COLUMN number bigint GENERATED ALWAYS AS IDENTITY"
            ))
            .await;
        }
        crate::refuse_stale_tables(&pool, &schema)
            .await
            .expect("current tables pass");
    }
    assert_eq!(
        checked,
        crate::ADDED_COLUMNS.len(),
        "every added column belongs to one of the four tables"
    );
    run(format!("DROP SCHEMA {schema} CASCADE")).await;
}

/// An empty database of its own, its name and a pool over it. The caller ends with [`drop_database`].
pub(super) async fn throwaway_database(pool: &PgPool) -> (String, PgPool) {
    let database: String = sqlx::query_scalar("SELECT 'review_test_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(pool)
        .await
        .unwrap();
    let own = pool_of(&database, 2, "0").await;
    (database, own)
}

/// Drops a throwaway database. An autovacuum worker in it, which only a superuser may stop, refuses the drop until it
/// is done.
pub(super) async fn drop_database(pool: &PgPool, database: &str) {
    let mut last = None;
    for _ in 0..60 {
        match sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database} WITH (FORCE)")))
            .execute(pool)
            .await
        {
            Ok(_) => return,
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    panic!("{database} was not dropped: {last:?}");
}

/// A pool of `connections` over `database` whose statements stop after `statement_timeout` (`0`: never).
pub(super) async fn pool_of(database: &str, connections: u32, statement_timeout: &str) -> PgPool {
    let options = testdb::dsn()
        .parse::<sqlx::postgres::PgConnectOptions>()
        .unwrap()
        .database(database)
        .options([("statement_timeout", statement_timeout)]);
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(connections)
        .connect_with(options)
        .await
        .unwrap()
}

/// `migrate` itself refuses an old table: a throwaway database holds a `review.comments` without
/// `side`, so a `migrate` that skipped the guard would reach the DDL and fail some other way.
#[tokio::test]
async fn migrate_refuses_an_old_review_schema() {
    let Some(pool) = test_pool().await else { return };
    let (database, stale) = throwaway_database(&pool).await;
    let run = |pool: PgPool, sql: String| async move {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap();
    };
    run(stale.clone(), "CREATE SCHEMA review".into()).await;
    run(
        stale.clone(),
        "CREATE TABLE review.comments (id uuid PRIMARY KEY, line bigint NOT NULL)".into(),
    )
    .await;
    let ctx = Context::with_db(stale.clone());
    let module = Review::new();
    module.register(&ctx).unwrap();
    let migrated = module.migrate(&ctx).await;
    stale.close().await;
    drop_database(&pool, &database).await;
    let refused = migrated.expect_err("an old table refuses to boot").to_string();
    assert!(
        refused.contains("review.comments has no side column") && refused.contains("DROP SCHEMA review CASCADE"),
        "{refused}"
    );
}
