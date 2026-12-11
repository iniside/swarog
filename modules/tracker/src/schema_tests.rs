use sqlx::PgPool;

use crate::schema::migrate;

pub(crate) static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const DEFAULT_TYPES: [&str; 8] = ["feature", "bug", "limit", "perf", "test-gap", "debt", "chore", "content"];
const DEFAULT_FLAGS: [&str; 2] = ["security", "unconfirmed"];
const DEFAULT_PRIORITIES: [&str; 3] = ["now", "next", "later"];

async fn pool() -> PgPool {
    assert!(!testdb::skip_allowed(), "tracker tests require strict testdb");
    testdb::test_pool().await.expect("live Postgres required")
}

async fn drop_schema(pool: &PgPool) {
    sqlx::query("DROP SCHEMA IF EXISTS tracker CASCADE").execute(pool).await.unwrap();
}

async fn schema_exists(pool: &PgPool) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = 'tracker')")
        .fetch_one(pool).await.unwrap()
}

/// The schema holding `pg_trgm`, `None` when the database has no such extension.
async fn trgm_schema(pool: &PgPool) -> Option<String> {
    sqlx::query_scalar(
        "SELECT extnamespace::regnamespace::text FROM pg_extension WHERE extname = 'pg_trgm'",
    ).fetch_optional(pool).await.unwrap()
}

async fn names(pool: &PgPool, table: &str) -> Vec<String> {
    let sql = match table {
        "types" => "SELECT name FROM tracker.types WHERE NOT archived ORDER BY position",
        "flags" => "SELECT name FROM tracker.flags WHERE NOT archived ORDER BY position",
        "priorities" => "SELECT name FROM tracker.priorities WHERE NOT archived ORDER BY position",
        other => panic!("no vocabulary table {other}"),
    };
    sqlx::query_scalar(sql).fetch_all(pool).await.unwrap()
}

/// Every relation of the schema with its oid, and every vocabulary row: equal snapshots mean
/// nothing was dropped, recreated, added or rewritten.
async fn snapshot(pool: &PgPool) -> String {
    sqlx::query_scalar(
        "SELECT concat_ws(E'\\n',
            (SELECT string_agg(relname || ':' || oid, ',' ORDER BY relname)
               FROM pg_class WHERE relnamespace = 'tracker'::regnamespace),
            (SELECT string_agg(extname || ':' || oid || ':' || extversion, ',') FROM pg_extension),
            (SELECT string_agg(t::text, ',' ORDER BY name) FROM tracker.types t),
            (SELECT string_agg(f::text, ',' ORDER BY name) FROM tracker.flags f),
            (SELECT string_agg(p::text, ',' ORDER BY name) FROM tracker.priorities p))",
    ).fetch_one(pool).await.unwrap()
}

async fn assert_booted(pool: &PgPool) {
    assert!(schema_exists(pool).await);
    assert_eq!(trgm_schema(pool).await.as_deref(), Some("tracker"));
    let similarity: f32 = sqlx::query_scalar("SELECT tracker.similarity('tracker', 'tracer')")
        .fetch_one(pool).await.unwrap();
    assert!(similarity > 0.0);
    assert_eq!(names(pool, "types").await, DEFAULT_TYPES);
    assert_eq!(names(pool, "flags").await, DEFAULT_FLAGS);
    assert_eq!(names(pool, "priorities").await, DEFAULT_PRIORITIES);
}

#[tokio::test]
async fn fresh_boot_creates_the_schema_the_extension_and_the_vocabulary() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    drop_schema(&pool).await;
    assert!(!schema_exists(&pool).await);
    migrate(&pool).await.unwrap();
    assert_booted(&pool).await;
}

#[tokio::test]
async fn second_migrate_changes_nothing_and_keeps_operator_edits() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    sqlx::query("UPDATE tracker.types SET archived = true WHERE name = 'chore'").execute(&pool).await.unwrap();
    sqlx::query("UPDATE tracker.flags SET description = 'edited' WHERE name = 'security'").execute(&pool).await.unwrap();
    let before = snapshot(&pool).await;
    migrate(&pool).await.unwrap();
    assert_eq!(snapshot(&pool).await, before);
    let types: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.types").fetch_one(&pool).await.unwrap();
    assert_eq!(types, DEFAULT_TYPES.len() as i64);
}

#[tokio::test]
async fn dropped_schema_takes_the_extension_and_boot_recreates_both() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    migrate(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO tracker.projects (id, key, name, registered_by) VALUES (gen_random_uuid(), 'DROPME', 'drop me', gen_random_uuid())",
    ).execute(&pool).await.unwrap();
    drop_schema(&pool).await;
    assert_eq!(trgm_schema(&pool).await, None);
    migrate(&pool).await.unwrap();
    assert_booted(&pool).await;
    let projects: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.projects").fetch_one(&pool).await.unwrap();
    assert_eq!(projects, 0);
}

/// A project insert with one column varied; the rest is valid.
async fn insert_project(pool: &PgPool, key: &str, name: &str, description: &str) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO tracker.projects (id, key, name, description, registered_by) \
         VALUES (gen_random_uuid(), $1, $2, $3, gen_random_uuid())",
    ).bind(key).bind(name).bind(description).execute(pool).await
        .map(|_| ())
        .map_err(|e| e.as_database_error().and_then(|d| d.constraint()).unwrap_or_default().to_owned())
}

#[tokio::test]
async fn project_checks_match_the_contract_limits() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    let longest = "K".repeat(trackerapi::MAX_KEY_LEN);
    for key in ["KK", longest.as_str()] {
        assert!(trackerapi::check_key(key).is_ok());
        insert_project(&pool, key, "n", "").await.unwrap();
    }
    let too_long = "K".repeat(trackerapi::MAX_KEY_LEN + 1);
    for key in ["K", too_long.as_str(), "kk", "K1", "KÉ"] {
        assert!(trackerapi::check_key(key).is_err(), "{key}");
        assert_eq!(insert_project(&pool, key, "n", "").await.unwrap_err(), "projects_key_check", "{key}");
    }
    assert_eq!(insert_project(&pool, "KK", "n", "").await.unwrap_err(), "projects_key_idx");
    let name = "n".repeat(trackerapi::MAX_NAME_BYTES);
    let description = "d".repeat(trackerapi::MAX_DESCRIPTION_BYTES);
    insert_project(&pool, "NAME", &name, &description).await.unwrap();
    let name = "n".repeat(trackerapi::MAX_NAME_BYTES + 1);
    assert_eq!(insert_project(&pool, "LONGNAME", &name, "").await.unwrap_err(), "projects_name_check");
    assert_eq!(insert_project(&pool, "EMPTY", "", "").await.unwrap_err(), "projects_name_check");
    let description = "d".repeat(trackerapi::MAX_DESCRIPTION_BYTES + 1);
    assert_eq!(insert_project(&pool, "LONGDESC", "n", &description).await.unwrap_err(), "projects_description_check");
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
}

#[tokio::test]
async fn migrate_refuses_a_projects_table_without_next_n() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    drop_schema(&pool).await;
    sqlx::query("CREATE SCHEMA tracker").execute(&pool).await.unwrap();
    sqlx::query("CREATE TABLE tracker.projects (id uuid PRIMARY KEY, key text NOT NULL)").execute(&pool).await.unwrap();
    let err = migrate(&pool).await.unwrap_err().to_string();
    assert_eq!(
        err,
        "tracker: tracker.projects has no next_n column. Remedy: DROP SCHEMA tracker CASCADE; and reboot."
    );
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    assert_booted(&pool).await;
}
