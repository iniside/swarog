//! The milestone and duplicate pair schema against the local Postgres: a project delete takes its milestones, their
//! history and links, its pairs and its dedupe run and leaves another project's; the purge sweep clears a user from a
//! milestone, its history and a pair; the sweep and a project delete lock milestones before documents; the title is
//! unique per project case-insensitively, the text caps are trackerapi's, and a pair is once per project, lower id first.

use sqlx::PgPool;
use trackerapi::{MAX_MILESTONE_DESCRIPTION_BYTES, MAX_MILESTONE_TITLE_BYTES};

use crate::purge::{sweep_tx, PER_FIRE};
use crate::test_support::{fixture, ALICE};
use crate::vocabulary_tests::lock_waiter;

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

async fn scalar(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_one(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

async fn project(pool: &PgPool, key: &str) -> String {
    sqlx::query_scalar(
        "INSERT INTO tracker.projects (id, key, name, registered_by, granted) \
         VALUES (gen_random_uuid(), $1, 'n', $2::uuid, true) RETURNING id::text",
    )
    .bind(key)
    .bind(ALICE)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn item(pool: &PgPool, project: &str, n: i64) -> String {
    sqlx::query_scalar(
        "INSERT INTO tracker.items (id, project_id, n, title, type) \
         VALUES (gen_random_uuid(), $1::uuid, $2, 't', 'task') RETURNING id::text",
    )
    .bind(project)
    .bind(n)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn constraint(e: sqlx::Error) -> String {
    e.as_database_error()
        .and_then(|d| d.constraint())
        .unwrap_or_default()
        .to_owned()
}

async fn milestone(pool: &PgPool, project: &str, title: &str, by: &str) -> Result<String, String> {
    sqlx::query_scalar(
        "INSERT INTO tracker.milestones (id, project_id, title, created_by) \
         VALUES (gen_random_uuid(), $1::uuid, $2, $3::uuid) RETURNING id::text",
    )
    .bind(project)
    .bind(title)
    .bind(by)
    .fetch_one(pool)
    .await
    .map_err(constraint)
}

async fn history(pool: &PgPool, milestone: &str, version: i64, by: &str) {
    sqlx::query(
        "INSERT INTO tracker.milestone_history (milestone_id, version, actor, on_behalf_of, reason, changes) \
         VALUES ($1::uuid, $2, $3::uuid, $3::uuid, 'edit', '{}')",
    )
    .bind(milestone)
    .bind(version)
    .bind(by)
    .execute(pool)
    .await
    .unwrap();
}

/// Links item `item` to milestone `milestone`, as the milestone ops will.
async fn on_milestone(pool: &PgPool, item: &str, milestone: &str) {
    sqlx::query(
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
         VALUES (gen_random_uuid(), 'item', $1, 'milestone', 'milestone', $2, 'manual')",
    )
    .bind(item)
    .bind(milestone)
    .execute(pool)
    .await
    .unwrap();
}

/// `a` and `b` lower id first, the order a pair row takes them in.
fn ordered(a: String, b: String) -> (String, String) {
    match a < b {
        true => (a, b),
        false => (b, a),
    }
}

async fn pair(pool: &PgPool, project: &str, lower: &str, higher: &str, by: Option<&str>) -> Result<String, String> {
    sqlx::query_scalar(
        "INSERT INTO tracker.duplicate_pairs (id, project_id, lower_item, higher_item, similarity, state, resolved_by) \
         VALUES (gen_random_uuid(), $1::uuid, $2::uuid, $3::uuid, 0.5, \
                 CASE WHEN $4::uuid IS NULL THEN 'pending' ELSE 'later' END, $4::uuid) RETURNING id::text",
    )
    .bind(project)
    .bind(lower)
    .bind(higher)
    .bind(by)
    .fetch_one(pool)
    .await
    .map_err(constraint)
}

async fn dedupe_run(pool: &PgPool, project: &str) {
    sqlx::query("INSERT INTO tracker.dedupe_runs (project_id, scanned_at) VALUES ($1::uuid, now())")
        .bind(project)
        .execute(pool)
        .await
        .unwrap();
}

/// Milestones, history, milestone links, pairs and the dedupe run of project `p` (its items' links).
async fn held_by(pool: &PgPool, p: &str) -> [i64; 5] {
    [
        scalar(
            pool,
            &format!("SELECT count(*) FROM tracker.milestones WHERE project_id = '{p}'"),
        )
        .await,
        scalar(
            pool,
            &format!(
                "SELECT count(*) FROM tracker.milestone_history h JOIN tracker.milestones m ON m.id = h.milestone_id \
                 WHERE m.project_id = '{p}'"
            ),
        )
        .await,
        scalar(
            pool,
            &format!(
                "SELECT count(*) FROM tracker.links l WHERE l.kind = 'milestone' AND l.to_id IN \
                 (SELECT id::text FROM tracker.milestones WHERE project_id = '{p}')"
            ),
        )
        .await,
        scalar(
            pool,
            &format!("SELECT count(*) FROM tracker.duplicate_pairs WHERE project_id = '{p}'"),
        )
        .await,
        scalar(
            pool,
            &format!("SELECT count(*) FROM tracker.dedupe_runs WHERE project_id = '{p}'"),
        )
        .await,
    ]
}

#[tokio::test]
async fn a_project_delete_takes_its_milestones_history_links_pairs_and_run_and_keeps_another_projects() {
    let _f = fixture().await;
    let pool = pool().await;
    let gone = project(&pool, "MSGONE").await;
    let kept = project(&pool, "MSKEPT").await;
    for p in [&gone, &kept] {
        let (a, b) = ordered(item(&pool, p, 1).await, item(&pool, p, 2).await);
        let m = milestone(&pool, p, "v1", ALICE).await.unwrap();
        history(&pool, &m, 1, ALICE).await;
        history(&pool, &m, 2, ALICE).await;
        on_milestone(&pool, &a, &m).await;
        on_milestone(&pool, &b, &m).await;
        pair(&pool, p, &a, &b, None).await.unwrap();
        dedupe_run(&pool, p).await;
    }
    assert_eq!(held_by(&pool, &gone).await, [1, 2, 2, 1, 1]);

    let deleted: bool = sqlx::query_scalar("SELECT tracker.delete_project($1::uuid)")
        .bind(&gone)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(deleted);
    assert_eq!(
        held_by(&pool, &gone).await,
        [0, 0, 0, 0, 0],
        "the deleted project leaves nothing"
    );
    assert_eq!(
        scalar(&pool, "SELECT count(*) FROM tracker.links WHERE kind = 'milestone'").await,
        2,
        "only the kept project's milestone links are left"
    );
    assert_eq!(
        held_by(&pool, &kept).await,
        [1, 2, 2, 1, 1],
        "the other project keeps its rows"
    );

    // An item delete takes the pairs it is in.
    sqlx::query("DELETE FROM tracker.items WHERE project_id = $1::uuid AND n = 2")
        .bind(&kept)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(held_by(&pool, &kept).await[3], 0, "a pair goes with either item");
}

#[tokio::test]
async fn the_purge_sweep_clears_a_user_from_milestones_their_history_and_pairs() {
    const PURGED: &str = "00000000-0000-0000-0000-000000000002";
    let _f = fixture().await;
    let pool = pool().await;
    let p = project(&pool, "MSPURGE").await;
    let (a, b) = ordered(item(&pool, &p, 1).await, item(&pool, &p, 2).await);
    let m = milestone(&pool, &p, "v1", PURGED).await.unwrap();
    let other = milestone(&pool, &p, "v2", ALICE).await.unwrap();
    history(&pool, &m, 1, PURGED).await;
    history(&pool, &other, 1, ALICE).await;
    pair(&pool, &p, &a, &b, Some(PURGED)).await.unwrap();
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(PURGED)
        .execute(&pool)
        .await
        .unwrap();

    let mut tx = pool.begin().await.unwrap();
    for _ in 0..10 {
        if sweep_tx(&mut tx, PER_FIRE).await.unwrap() == 0 {
            break;
        }
    }
    tx.commit().await.unwrap();

    for sql in [
        format!("SELECT count(*) FROM tracker.milestones WHERE created_by = '{PURGED}'"),
        format!("SELECT count(*) FROM tracker.milestone_history WHERE actor = '{PURGED}' OR on_behalf_of = '{PURGED}'"),
        format!("SELECT count(*) FROM tracker.duplicate_pairs WHERE resolved_by = '{PURGED}'"),
    ] {
        assert_eq!(scalar(&pool, &sql).await, 0, "{sql}: the user is still there");
    }
    assert_eq!(
        scalar(
            &pool,
            &format!("SELECT count(*) FROM tracker.milestones WHERE id = '{m}' AND created_by IS NULL")
        )
        .await,
        1,
        "the milestone stays, its creator cleared"
    );
    assert_eq!(
        scalar(
            &pool,
            &format!(
                "SELECT count(*) FROM tracker.milestone_history WHERE milestone_id = '{m}' \
                 AND actor IS NULL AND on_behalf_of IS NULL AND on_behalf_of_deleted"
            )
        )
        .await,
        1,
        "the history row stays with its actor cleared and its on_behalf_of marked deleted"
    );
    assert_eq!(
        scalar(
            &pool,
            &format!(
                "SELECT count(*) FROM tracker.milestone_history WHERE milestone_id = '{other}' AND actor = '{ALICE}'"
            )
        )
        .await,
        1,
        "another user's history is left"
    );
    assert_eq!(
        scalar(
            &pool,
            "SELECT count(*) FROM tracker.purged_users WHERE swept_at IS NOT NULL"
        )
        .await,
        1,
        "the tombstone is swept"
    );
}

/// Waits until `waiter` blocks on a lock, then reports whether document `doc` is free: a statement that locks
/// milestones before documents holds no document while it waits for a milestone.
async fn document_free_while_waiting_for_a_milestone(pool: &PgPool, doc: &str, waiter: &str) -> bool {
    lock_waiter(waiter).await;
    let locked = sqlx::query("SELECT 1 FROM tracker.documents WHERE id = $1::uuid FOR UPDATE NOWAIT")
        .bind(doc)
        .execute(pool)
        .await;
    match locked {
        Ok(_) => true,
        Err(e) if e.as_database_error().and_then(|d| d.code()).as_deref() == Some("55P03") => false,
        Err(e) => panic!("document lock probe: {e}"),
    }
}

#[tokio::test]
async fn the_purge_sweep_and_a_project_delete_lock_milestones_before_documents() {
    // Sorts before any other tombstone, so a fire of two takes it.
    const PURGED: &str = "00000000-0000-0000-0000-000000000001";
    let _f = fixture().await;
    let pool = pool().await;
    let p = project(&pool, "MSLOCKS").await;
    let m = milestone(&pool, &p, "v1", PURGED).await.unwrap();
    let doc: String = sqlx::query_scalar(
        "INSERT INTO tracker.documents (id, project_id, slug, doc_type, title, created_by) \
         VALUES (gen_random_uuid(), $1::uuid, 'lock-order', 'plan', 't', $2::uuid) RETURNING id::text",
    )
    .bind(&p)
    .bind(PURGED)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(PURGED)
        .execute(&pool)
        .await
        .unwrap();

    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.milestones WHERE id = $1::uuid FOR UPDATE")
        .bind(&m)
        .execute(&mut *holder)
        .await
        .unwrap();
    let sweeper = tokio::spawn({
        let pool = pool.clone();
        async move {
            let mut tx = pool.begin().await.unwrap();
            let swept = sweep_tx(&mut tx, 2).await.map(|_| ()).map_err(|e| e.to_string());
            tx.rollback().await.unwrap();
            swept
        }
    });
    let sweep_free = document_free_while_waiting_for_a_milestone(&pool, &doc, "sweep_purged_users").await;
    holder.rollback().await.unwrap();
    assert_eq!(sweeper.await.unwrap(), Ok(()));
    assert!(sweep_free, "the sweep waiting for a milestone holds no document");
    sqlx::query("DELETE FROM tracker.purged_users WHERE user_id = $1::uuid")
        .bind(PURGED)
        .execute(&pool)
        .await
        .unwrap();

    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.milestones WHERE id = $1::uuid FOR UPDATE")
        .bind(&m)
        .execute(&mut *holder)
        .await
        .unwrap();
    let deleter = tokio::spawn({
        let pool = pool.clone();
        let p = p.clone();
        async move {
            let mut tx = pool.begin().await.unwrap();
            let deleted = sqlx::query_scalar::<_, bool>("SELECT tracker.delete_project($1::uuid)")
                .bind(&p)
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| e.to_string());
            tx.rollback().await.unwrap();
            deleted
        }
    });
    let delete_free = document_free_while_waiting_for_a_milestone(&pool, &doc, "tracker.delete_project").await;
    holder.rollback().await.unwrap();
    assert_eq!(deleter.await.unwrap(), Ok(true));
    assert!(
        delete_free,
        "a project delete waiting for a milestone holds no document"
    );
}

#[tokio::test]
async fn a_milestone_title_is_unique_per_project_case_insensitively_and_a_pair_once() {
    let _f = fixture().await;
    let pool = pool().await;
    let p = project(&pool, "MSUNIQ").await;
    let q = project(&pool, "MSUNIQB").await;
    milestone(&pool, &p, "Beta", ALICE).await.unwrap();
    assert_eq!(
        milestone(&pool, &p, "beta", ALICE).await,
        Err("milestones_project_title_idx".to_owned())
    );
    milestone(&pool, &q, "beta", ALICE)
        .await
        .expect("another project takes the title");
    assert_eq!(
        milestone(&pool, &p, "", ALICE).await,
        Err("milestones_title_check".to_owned())
    );
    assert_eq!(
        milestone(&pool, &p, &"t".repeat(MAX_MILESTONE_TITLE_BYTES + 1), ALICE).await,
        Err("milestones_title_check".to_owned())
    );
    let long = sqlx::query("UPDATE tracker.milestones SET description = $2 WHERE project_id = $1::uuid")
        .bind(&p)
        .bind("d".repeat(MAX_MILESTONE_DESCRIPTION_BYTES + 1))
        .execute(&pool)
        .await
        .map_err(constraint);
    assert_eq!(long.map(|_| ()), Err("milestones_description_check".to_owned()));

    let (a, b) = ordered(item(&pool, &p, 1).await, item(&pool, &p, 2).await);
    assert_eq!(
        pair(&pool, &p, &b, &a, None).await,
        Err("duplicate_pairs_order_check".to_owned()),
        "a pair takes its lower id first"
    );
    pair(&pool, &p, &a, &b, None).await.unwrap();
    assert_eq!(
        pair(&pool, &p, &a, &b, None).await,
        Err("duplicate_pairs_pair_key".to_owned())
    );
    assert_eq!(
        pair(&pool, &p, &a, &a, None).await,
        Err("duplicate_pairs_distinct_check".to_owned())
    );
    let bad_state = sqlx::query("UPDATE tracker.duplicate_pairs SET state = 'open' WHERE lower_item = $1::uuid")
        .bind(&a)
        .execute(&pool)
        .await
        .map_err(constraint);
    assert_eq!(bad_state.map(|_| ()), Err("duplicate_pairs_state_check".to_owned()));
}
