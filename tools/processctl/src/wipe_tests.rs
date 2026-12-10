use sqlx::Connection as _;

use crate::wipe_schemas;

/// Runs the wipe inside a transaction it rolls back: the role may not create a database, and
/// DROP SCHEMA / TRUNCATE are transactional in Postgres, so the shared database the other
/// tests use comes back untouched.
#[test]
fn wipe_schemas_drops_module_schemas_and_empties_public() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    if runtime.block_on(testdb::test_pool()).is_none() {
        return;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let suffix = format!("{}_{nanos}", std::process::id());
    let schema = format!("processctl_wipe_{suffix}");
    let quoted = format!("Processctl Wipe {suffix}");
    let table = format!("processctl_wipe_{suffix}");
    runtime.block_on(async {
        let mut connection = sqlx::PgConnection::connect(&testdb::dsn()).await.unwrap();
        let mut tx = connection.begin().await.unwrap();
        for sql in [
            format!("CREATE SCHEMA {schema}"),
            format!("CREATE TABLE {schema}.currencies (code text PRIMARY KEY)"),
            format!("INSERT INTO {schema}.currencies VALUES ('leaked')"),
            format!("CREATE SCHEMA \"{quoted}\""),
            format!("CREATE TABLE public.{table} (id serial PRIMARY KEY)"),
            format!("INSERT INTO public.{table} DEFAULT VALUES"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&mut *tx).await.unwrap();
        }

        wipe_schemas(&mut tx).await.unwrap();

        let (leftover,): (i64,) =
            sqlx::query_as("SELECT count(*) FROM pg_namespace WHERE nspname = ANY($1)")
                .bind(vec![schema.clone(), quoted.clone()])
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        let (rows,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM public.{table}")))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        connection.close().await.unwrap();
        assert_eq!(leftover, 0);
        assert_eq!(rows, 0);
    });
}
