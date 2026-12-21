//! The milestone functions over a boot from the release before roadmaps: one signature of each survives.

use sqlx::PgPool;

use crate::schema::migrate;
use crate::schema_tests::DB_LOCK;

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

async fn drop_schema(pool: &PgPool) {
    sqlx::query("DROP SCHEMA IF EXISTS tracker CASCADE")
        .execute(pool)
        .await
        .unwrap();
}

/// The milestone functions as (signature, whether an argument or result is named `out_roadmap`, oid), by signature.
async fn milestone_signatures(pool: &PgPool) -> Vec<(String, bool, i64)> {
    sqlx::query_as(
        "SELECT p.oid::regprocedure::text, 'out_roadmap' = ANY(coalesce(p.proargnames, '{}')), p.oid::int8 \
         FROM pg_proc p WHERE p.pronamespace = 'tracker'::regnamespace AND p.proname = ANY($1) ORDER BY 1",
    )
    .bind([
        "create_milestone",
        "edit_milestone",
        "lock_milestone_write",
        "milestone_columns",
        "milestone_rows",
        "set_milestone_state",
    ])
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn boot_over_the_milestone_functions_before_roadmaps_leaves_one_signature_of_each() {
    let _lock = DB_LOCK.lock().await;
    let pool = pool().await;
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
    // The live host's last release: three functions with their old result under the same arguments, three with
    // their old arguments, an overload beside the new ones.
    for sql in [
        "DROP FUNCTION tracker.milestone_columns(uuid), \
         tracker.set_milestone_state(uuid, uuid, bigint, text, uuid, uuid, text), \
         tracker.milestone_rows(uuid, uuid, boolean, uuid[], integer)",
        "CREATE FUNCTION tracker.milestone_columns(p_id uuid) RETURNS TABLE(out_id text) \
         LANGUAGE sql AS 'SELECT NULL::text'",
        "CREATE FUNCTION tracker.set_milestone_state(uuid, uuid, bigint, text, uuid, uuid, text) \
         RETURNS TABLE(out_status text) LANGUAGE sql AS 'SELECT NULL::text'",
        "CREATE FUNCTION tracker.milestone_rows(uuid, uuid, boolean, uuid[], integer) RETURNS TABLE(out_id text) \
         LANGUAGE sql AS 'SELECT NULL::text'",
        "CREATE FUNCTION tracker.lock_milestone_write(uuid, uuid, uuid[]) RETURNS TABLE(out_status text) \
         LANGUAGE sql AS 'SELECT NULL::text'",
        "CREATE FUNCTION tracker.create_milestone(uuid, text, text, date, uuid, uuid, text, integer) \
         RETURNS TABLE(out_status text) LANGUAGE sql AS 'SELECT NULL::text'",
        "CREATE FUNCTION tracker.edit_milestone(uuid, uuid, bigint, text, text, date, text[], uuid, uuid, text) \
         RETURNS TABLE(out_status text) LANGUAGE sql AS 'SELECT NULL::text'",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    assert_eq!(milestone_signatures(&pool).await.len(), 9, "the old set is seeded");

    migrate(&pool).await.unwrap();
    let booted = milestone_signatures(&pool).await;
    let shown: Vec<(&str, bool)> = booted
        .iter()
        .map(|(sig, roadmap, _)| (sig.as_str(), *roadmap))
        .collect();
    assert_eq!(
        shown,
        vec![
            (
                "tracker.create_milestone(uuid,text,text,date,uuid,uuid,uuid,text,integer)",
                true
            ),
            (
                "tracker.edit_milestone(uuid,uuid,bigint,text,text,date,uuid,text[],uuid,uuid,text)",
                true
            ),
            ("tracker.lock_milestone_write(uuid,uuid,uuid,uuid[])", false),
            ("tracker.milestone_columns(uuid)", true),
            ("tracker.milestone_rows(uuid,uuid,boolean,uuid[],integer)", true),
            (
                "tracker.set_milestone_state(uuid,uuid,bigint,text,uuid,uuid,text)",
                true
            ),
        ]
    );
    migrate(&pool).await.unwrap();
    assert_eq!(milestone_signatures(&pool).await, booted, "a second boot drops nothing");
    drop_schema(&pool).await;
    migrate(&pool).await.unwrap();
}
