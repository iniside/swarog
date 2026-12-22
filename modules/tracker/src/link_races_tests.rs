//! Links and creates racing a project delete or each other, against the local Postgres.

use std::time::Duration;

use sqlx::PgPool;

use crate::links_tests::{item, link_rows, pool};
use crate::test_support::{fixture, ALICE, BOB};

/// Waits until the backend `pid` waits on a lock while `task` runs.
async fn wait_for_lock<T>(pool: &PgPool, pid: i32, task: &tokio::task::JoinHandle<T>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let wait: Option<String> = sqlx::query_scalar("SELECT wait_event_type FROM pg_stat_activity WHERE pid = $1")
            .bind(pid)
            .fetch_optional(pool)
            .await
            .unwrap()
            .flatten();
        if wait.as_deref() == Some("Lock") {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the write never waited on a lock"
        );
        assert!(!task.is_finished(), "the write finished without waiting");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A link and a create naming an item of a project being deleted, and a create, comment and link
/// in that project itself, wait on that project's row lock and, once the delete commits, store no
/// item, comment or link in or to it: the create's `FOR NO KEY UPDATE` and the item writes' `FOR KEY
/// SHARE` of their own project both wait for the delete's `FOR UPDATE`.
#[tokio::test]
async fn a_link_or_create_racing_a_project_delete_waits_and_leaves_no_orphan() {
    let f = fixture().await;
    let pool = pool().await;
    let keep = f.create(ALICE, "KEEP", false).await.unwrap().id;
    let kept = item(&f, &keep, "kept", "").await;

    for write in ["link", "create", "own-create", "own-comment", "own-link"] {
        let gone = f.create(ALICE, "GONE", false).await.unwrap().id;
        let doomed = item(&f, &gone, "doomed", "").await;
        assert_eq!(doomed.key, "GONE-1");
        let mut delete = pool.begin().await.unwrap();
        sqlx::query("SELECT tracker.delete_project($1::uuid)")
            .bind(&gone)
            .execute(&mut *delete)
            .await
            .unwrap();
        let gone_id = gone.clone();
        let (racer, from, keep) = (pool.clone(), kept.id.clone(), keep.clone());
        let (pid_tx, pid_rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let mut conn = racer.acquire().await.unwrap();
            let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            pid_tx.send(pid).unwrap();
            let sql = match write {
                "link" => "SELECT out_status FROM tracker.add_link($1::uuid, $2::uuid, 'blocks', 'item', $3, $4::uuid, \
                           $5::uuid, NULL, '')",
                "create" => "SELECT out_status FROM tracker.create_item($2::uuid, 'racer', '', 'bug', NULL, '{}', NULL, \
                             $5::uuid, NULL, $5::uuid, NULL, '', 'distinct', '{}', 0.3, 5, ARRAY['GONE'], ARRAY[1::bigint], \
                             false, ARRAY[$4::uuid], NULL::uuid, NULL::uuid) WHERE $1::text <> $3::text",
                "own-create" => "SELECT out_status FROM tracker.create_item($4::uuid, 'racer', '', 'bug', NULL, '{}', NULL, \
                                 $5::uuid, NULL, $5::uuid, NULL, '', 'distinct', '{}', 0.3, 5, '{}', '{}', false, '{}', NULL::uuid, NULL::uuid) \
                                 WHERE $1::text <> $2::text AND $3::text <> ''",
                "own-comment" => "SELECT out_status FROM tracker.add_comment($3::uuid, $4::uuid, 'racer', $5::uuid, NULL, '', \
                                  ARRAY['KEEP'], ARRAY[1::bigint], false, ARRAY[$2::uuid]) WHERE $1::text <> ''",
                _ => "SELECT out_status FROM tracker.add_link($3::uuid, $4::uuid, 'blocks', 'item', $1, $2::uuid, $5::uuid, \
                      NULL, '')",
            };
            let status: String = sqlx::query_scalar(sql)
                .bind(&from)
                .bind(&keep)
                .bind(&doomed.id)
                .bind(&gone)
                .bind(ALICE)
                .fetch_one(&mut *conn)
                .await
                .unwrap();
            status
        });
        let pid = pid_rx.await.unwrap();
        wait_for_lock(&pool, pid, &task).await;
        delete.commit().await.unwrap();
        let status = task.await.unwrap();
        let expected = match write {
            "link" => "gone-to",
            "create" => "ok",
            _ => "gone",
        };
        assert_eq!(status, expected, "{write}");
        assert_eq!(link_rows(&pool).await, 0, "{write} left a link to a deleted item");
        let (items, comments): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM tracker.items WHERE project_id = $1::uuid), (SELECT count(*) FROM tracker.comments)",
        )
        .bind(&gone_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            (items, comments),
            (0, 0),
            "{write} left an item or comment in a deleted project"
        );
    }
}

/// A create in project `$1` by `$3` whose body mentions item 1 of the project keyed `$2`, read through global read.
const MENTIONING_CREATE: &str =
    "SELECT out_status FROM tracker.create_item($1::uuid, 'mentioner', 'see', 'bug', NULL, '{}', NULL, \
                                 $3::uuid, NULL, $3::uuid, NULL, '', 'distinct', '{}', 0.3, 5, ARRAY[$2::text], \
                                 ARRAY[1::bigint], true, '{}', NULL::uuid, NULL::uuid)";

/// Two creates whose bodies mention an item of each other's project never wait on each other: the
/// first, still open, holds its own project `FOR NO KEY UPDATE` and the other's `FOR KEY SHARE`, and the
/// second takes the same locks the other way round without a lock wait. The creators differ: two
/// writes of one user queue on that user's lock before any project lock.
#[tokio::test]
async fn creates_mentioning_each_others_projects_do_not_wait_on_each_other() {
    let f = fixture().await;
    let pool = pool().await;
    let east = f.create(ALICE, "EAST", false).await.unwrap().id;
    let west = f.create(ALICE, "WEST", false).await.unwrap().id;
    item(&f, &east, "east", "").await;
    item(&f, &west, "west", "").await;

    let mut first = pool.begin().await.unwrap();
    let status: String = sqlx::query_scalar(MENTIONING_CREATE)
        .bind(&east)
        .bind("WEST")
        .bind(ALICE)
        .fetch_one(&mut *first)
        .await
        .unwrap();
    assert_eq!(status, "ok");

    let (racer, west_id) = (pool.clone(), west.clone());
    let (pid_tx, pid_rx) = tokio::sync::oneshot::channel();
    let second = tokio::spawn(async move {
        let mut conn = racer.acquire().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        pid_tx.send(pid).unwrap();
        let status: String = sqlx::query_scalar(MENTIONING_CREATE)
            .bind(&west_id)
            .bind("EAST")
            .bind(BOB)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        status
    });
    let pid = pid_rx.await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !second.is_finished() {
        let wait: Option<String> = sqlx::query_scalar("SELECT wait_event_type FROM pg_stat_activity WHERE pid = $1")
            .bind(pid)
            .fetch_optional(&pool)
            .await
            .unwrap()
            .flatten();
        assert_ne!(
            wait.as_deref(),
            Some("Lock"),
            "the second create waited on the first one's lock"
        );
        assert!(
            tokio::time::Instant::now() < deadline,
            "the second create never finished"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(second.await.unwrap(), "ok");
    first.commit().await.unwrap();
    assert_eq!(link_rows(&pool).await, 2);
}
