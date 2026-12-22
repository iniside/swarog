//! The index the branches read dates its rows through.

use super::*;

#[test]
fn the_branch_dating_literals_are_the_event_topics() {
    assert_eq!(admin_reads::PUSHED_TOPIC, lorehubevents::BRANCH_PUSHED.topic());
    assert_eq!(admin_reads::CREATED_TOPIC, lorehubevents::BRANCH_CREATED.topic());
}

#[tokio::test]
async fn the_branches_read_dates_each_row_through_the_branch_dated_index() {
    let Some(pool) = migrated().await else { return };
    let mut tx = pool.begin().await.unwrap();
    // The plan follows the table's statistics, which other tests leave behind (an emptied table
    // with old column statistics takes events_at_idx), so the test analyses rows of its own.
    // ANALYZE keeps its lock until the rollback, so no autovacuum replaces them.
    sqlx::query(
        "INSERT INTO lorehub.events (repository, topic, branch, summary) \
         SELECT decode(md5('plan' || g % 1000), 'hex'), CASE g % 2 WHEN 0 THEN $1 ELSE 'lorehub.locks_acquired' END, \
                decode(md5('branch' || g / 1000 % 5), 'hex'), '{}' \
         FROM generate_series(1, 10000) g",
    )
    .bind(admin_reads::PUSHED_TOPIC)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("ANALYZE lorehub.events").execute(&mut *tx).await.unwrap();
    // A generic plan, as a reused prepared statement gets, proves the topics are in the text.
    sqlx::query("SET LOCAL plan_cache_mode = force_generic_plan")
        .execute(&mut *tx)
        .await
        .unwrap();
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {}", admin_reads::BRANCHES_SQL)))
        .bind(vec![0u8; 16])
        .bind(None::<&str>)
        .bind(None::<&str>)
        .bind(None::<&[u8]>)
        .bind(10i64)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    let plan = plan.join("\n");
    assert!(
        plan.contains("Index Scan Backward using events_branch_dated_idx on events e"),
        "{plan}"
    );
    tx.rollback().await.unwrap();
}
