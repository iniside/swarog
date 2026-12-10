//! The database wipe a rollout runs before its fleet boots, so the rows the cargo tests leave
//! in the shared local Postgres never reach a fleet. One authority for every tool that boots
//! one: devctl at `up` and the split proof before its first process.

use std::time::Duration;

use sqlx::Connection as _;
use thiserror::Error;

/// How long the whole wipe may take before the rollout is refused.
const WIPE_TIMEOUT: Duration = Duration::from_secs(60);

/// Every schema except Postgres' own and `public`, quoted for direct use in DDL.
const WIPE_SCHEMAS_SQL: &str = "SELECT quote_ident(nspname) FROM pg_namespace \
     WHERE nspname NOT LIKE 'pg\\_%' AND nspname NOT IN ('information_schema', 'public') \
     ORDER BY 1";
const PUBLIC_TABLES_SQL: &str =
    "SELECT format('%I.%I', schemaname, tablename) FROM pg_tables WHERE schemaname = 'public'";

#[derive(Debug, Error)]
#[error("wipe the database: {0}")]
pub struct WipeError(String);

impl From<sqlx::Error> for WipeError {
    fn from(error: sqlx::Error) -> Self {
        Self(error.to_string())
    }
}

/// Empties the database at `database_url` and answers its name. Drops every schema except
/// Postgres' own (`pg_*`, `information_schema`) and `public`, whose tables are truncated
/// instead. Nothing is lost that a boot does not rebuild: every module creates its schema at
/// boot and `adminctl create-user` creates schema `admin` itself, so a caller seeds what it
/// needs (admin logins, demo data, proof fixtures) after the wipe.
pub async fn wipe_database(database_url: &str) -> Result<String, WipeError> {
    tokio::time::timeout(WIPE_TIMEOUT, async {
        let mut connection = sqlx::PgConnection::connect(database_url).await?;
        let (database,): (String,) = sqlx::query_as("SELECT current_database()")
            .fetch_one(&mut connection)
            .await?;
        wipe_schemas(&mut connection).await?;
        connection.close().await?;
        Ok(database)
    })
    .await
    .map_err(|_| WipeError(format!("did not finish within {WIPE_TIMEOUT:?}")))?
}

/// [`wipe_database`] for a synchronous caller, on a current-thread runtime of its own. Must
/// not be called from inside a Tokio runtime.
pub fn wipe_database_blocking(database_url: &str) -> Result<String, WipeError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| WipeError(format!("build the runtime: {error}")))?
        .block_on(wipe_database(database_url))
}

/// The wipe itself, on a connection the caller owns, so a test can run it inside a
/// transaction it rolls back.
pub async fn wipe_schemas(connection: &mut sqlx::PgConnection) -> Result<(), WipeError> {
    let schemas: Vec<(String,)> = sqlx::query_as(WIPE_SCHEMAS_SQL)
        .fetch_all(&mut *connection)
        .await?;
    for (schema,) in &schemas {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&mut *connection)
            .await
            .map_err(|error| WipeError(format!("drop schema {schema}: {error}")))?;
    }
    let tables: Vec<String> = sqlx::query_as::<_, (String,)>(PUBLIC_TABLES_SQL)
        .fetch_all(&mut *connection)
        .await?
        .into_iter()
        .map(|(table,)| table)
        .collect();
    if !tables.is_empty() {
        let sql = format!("TRUNCATE TABLE {} RESTART IDENTITY CASCADE", tables.join(", "));
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut *connection)
            .await
            .map_err(|error| WipeError(format!("truncate the public tables: {error}")))?;
    }
    Ok(())
}
