//! The list's `sort:` orders and their keyset pages against the local Postgres, and the boot over the list function's
//! signature before them.

use opsapi::Status;
use sqlx::PgPool;
use trackerapi::Item;

use crate::list_tests::{create, list_as, project};
use crate::query::encode_cursor;
use crate::schema::migrate;
use crate::schema_tests::DB_LOCK;
use crate::service::MALFORMED_CURSOR;
use crate::test_support::{assert_refused, fixture, Fixture, ALICE};

/// The pages of `query` at `limit`, each its keys, following `next` to the last.
async fn pages(f: &Fixture, project: &str, query: &str, limit: i64) -> Vec<Vec<String>> {
    let mut pages = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = list_as(f, ALICE, project, query, &[], &cursor, limit).await.unwrap();
        pages.push(page.items.into_iter().map(|item| item.key).collect());
        assert!(pages.len() < 20, "the pages of {query} never end");
        if page.next.is_empty() {
            return pages;
        }
        cursor = page.next;
    }
}

async fn made(f: &Fixture, project: &str, count: usize) -> Vec<Item> {
    let mut made = Vec::new();
    for n in 0..count {
        made.push(create(f, project, &format!("item {n}"), |_| {}).await);
    }
    made
}

/// The keys of `made` at `order`, in pages of two.
fn paged(made: &[Item], order: &[usize]) -> Vec<Vec<String>> {
    order
        .chunks(2)
        .map(|page| page.iter().map(|at| made[*at].key.clone()).collect())
        .collect()
}

async fn updated_at(pool: &PgPool, item: &Item, at: &str) {
    sqlx::query("UPDATE tracker.items SET updated_at = $2::timestamptz WHERE id = $1::uuid")
        .bind(&item.id)
        .bind(at)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn sort_updated_pages_across_ties_without_loss_or_repeat() {
    let f = fixture().await;
    let p = project(&f, "SRU", true).await;
    let pool = testdb::test_pool().await.unwrap();
    let made = made(&f, &p, 6).await;
    // 0, 2, 3 and 5 share one instant, which both page boundaries cut; 1 is a microsecond later.
    for (n, at) in [
        "2026-01-01T00:00:00.000001Z",
        "2026-01-01T00:00:00.000002Z",
        "2026-01-01T00:00:00.000001Z",
        "2026-01-01T00:00:00.000001Z",
        "2025-01-01T00:00:00Z",
        "2026-01-01T00:00:00.000001Z",
    ]
    .into_iter()
    .enumerate()
    {
        updated_at(&pool, &made[n], at).await;
    }
    assert_eq!(
        pages(&f, &p, "sort:updated", 2).await,
        paged(&made, &[1, 5, 3, 2, 0, 4])
    );
    assert_eq!(pages(&f, &p, "sort:new", 2).await, paged(&made, &[5, 4, 3, 2, 1, 0]));
}

#[tokio::test]
async fn an_item_updated_between_pages_is_skipped_not_repeated() {
    let f = fixture().await;
    let p = project(&f, "SRS", true).await;
    let pool = testdb::test_pool().await.unwrap();
    let made = made(&f, &p, 4).await;
    for (n, item) in made.iter().enumerate() {
        updated_at(&pool, item, &format!("2026-01-0{}T00:00:00Z", n + 1)).await;
    }
    let first = list_as(&f, ALICE, &p, "sort:updated", &[], "", 2).await.unwrap();
    updated_at(&pool, &made[1], "2026-02-01T00:00:00Z").await;
    let second = list_as(&f, ALICE, &p, "sort:updated", &[], &first.next, 2)
        .await
        .unwrap();
    let keys: Vec<String> = first
        .items
        .into_iter()
        .chain(second.items)
        .map(|item| item.key)
        .collect();
    assert_eq!(keys, [made[3].key.clone(), made[2].key.clone(), made[0].key.clone()]);
}

#[tokio::test]
async fn sort_priority_runs_by_position_with_an_archived_one_in_place_and_none_last() {
    let f = fixture().await;
    let p = project(&f, "SRP", true).await;
    let pool = testdb::test_pool().await.unwrap();
    sqlx::query(
        "INSERT INTO tracker.priorities (name, position, archived) VALUES ('test-archived', 99, true) \
         ON CONFLICT (name) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    let made = made(&f, &p, 7).await;
    for (item, priority) in made.iter().zip([
        Some("now"),
        None,
        Some("test-archived"),
        Some("now"),
        Some("later"),
        None,
        Some("now"),
    ]) {
        sqlx::query("UPDATE tracker.items SET priority = $2 WHERE id = $1::uuid")
            .bind(&item.id)
            .bind(priority)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(
        pages(&f, &p, "sort:priority", 2).await,
        paged(&made, &[6, 3, 0, 4, 2, 5, 1])
    );
}

#[tokio::test]
async fn a_cursor_of_another_sort_is_malformed_and_new_keeps_its_cursor() {
    let f = fixture().await;
    let p = project(&f, "SRC", true).await;
    made(&f, &p, 3).await;
    let sorts = ["sort:new", "sort:updated", "sort:priority"];
    assert_eq!(
        list_as(&f, ALICE, &p, sorts[0], &[], "", 2).await.unwrap().next,
        encode_cursor(&p, 2)
    );
    for wrote in sorts {
        let next = list_as(&f, ALICE, &p, wrote, &[], "", 2).await.unwrap().next;
        for reads in sorts.into_iter().filter(|reads| *reads != wrote) {
            assert_refused(
                list_as(&f, ALICE, &p, reads, &[], &next, 2).await,
                Status::Invalid,
                MALFORMED_CURSOR,
            );
        }
    }
}

#[tokio::test]
async fn boot_over_the_list_before_sorts_leaves_one_signature() {
    let _lock = DB_LOCK.lock().await;
    let pool = testdb::test_pool().await.expect("live Postgres required");
    migrate(&pool).await.unwrap();
    // The live host's last release.
    sqlx::query(
        "CREATE FUNCTION tracker.list_items(uuid, bigint, bigint, boolean, text[], text[], text[], text[], text[], \
         uuid[], uuid[], uuid[], uuid[], text[], text[], text[], text[], text[], bigint[], text, real, boolean, uuid[]) \
         RETURNS TABLE(out_n bigint) LANGUAGE sql AS 'SELECT 1::bigint'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let signatures = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT oid::int8 FROM pg_proc WHERE pronamespace = 'tracker'::regnamespace AND proname = 'list_items'",
        )
        .fetch_all(&pool)
    };
    assert_eq!(signatures().await.unwrap().len(), 2, "the old one is seeded");
    migrate(&pool).await.unwrap();
    assert_eq!(signatures().await.unwrap().len(), 1);
}
