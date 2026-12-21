//! The roadmap schema against the local Postgres: a project delete takes its roadmaps and their history and leaves
//! another project's; the purge sweep clears a user from a roadmap and its history; the sweep and a project delete lock
//! roadmaps before milestones; the name is unique per project case-insensitively and the text caps are trackerapi's.

use sqlx::PgPool;
use trackerapi::{MAX_ROADMAP_DESCRIPTION_BYTES, MAX_ROADMAP_NAME_BYTES};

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

fn constraint(e: sqlx::Error) -> String {
    e.as_database_error()
        .and_then(|d| d.constraint())
        .unwrap_or_default()
        .to_owned()
}

async fn roadmap(pool: &PgPool, project: &str, name: &str, by: &str) -> Result<String, String> {
    sqlx::query_scalar(
        "INSERT INTO tracker.roadmaps (id, project_id, name, created_by) \
         VALUES (gen_random_uuid(), $1::uuid, $2, $3::uuid) RETURNING id::text",
    )
    .bind(project)
    .bind(name)
    .bind(by)
    .fetch_one(pool)
    .await
    .map_err(constraint)
}

async fn history(pool: &PgPool, roadmap: &str, version: i64, by: &str) {
    sqlx::query(
        "INSERT INTO tracker.roadmap_history (roadmap_id, version, actor, on_behalf_of, reason, changes) \
         VALUES ($1::uuid, $2, $3::uuid, $3::uuid, 'edit', '{}')",
    )
    .bind(roadmap)
    .bind(version)
    .bind(by)
    .execute(pool)
    .await
    .unwrap();
}

async fn milestone(pool: &PgPool, project: &str, title: &str, by: &str, roadmap: Option<&str>) -> String {
    sqlx::query_scalar(
        "INSERT INTO tracker.milestones (id, project_id, title, created_by, roadmap_id) \
         VALUES (gen_random_uuid(), $1::uuid, $2, $3::uuid, $4::uuid) RETURNING id::text",
    )
    .bind(project)
    .bind(title)
    .bind(by)
    .bind(roadmap)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Roadmaps, their history and milestones of project `p`.
async fn held_by(pool: &PgPool, p: &str) -> [i64; 3] {
    [
        scalar(
            pool,
            &format!("SELECT count(*) FROM tracker.roadmaps WHERE project_id = '{p}'"),
        )
        .await,
        scalar(
            pool,
            &format!(
                "SELECT count(*) FROM tracker.roadmap_history h JOIN tracker.roadmaps r ON r.id = h.roadmap_id \
                 WHERE r.project_id = '{p}'"
            ),
        )
        .await,
        scalar(
            pool,
            &format!("SELECT count(*) FROM tracker.milestones WHERE project_id = '{p}'"),
        )
        .await,
    ]
}

#[tokio::test]
async fn a_project_delete_takes_its_roadmaps_and_their_history_and_keeps_another_projects() {
    let _f = fixture().await;
    let pool = pool().await;
    let gone = project(&pool, "RMGONE").await;
    let kept = project(&pool, "RMKEPT").await;
    for p in [&gone, &kept] {
        let r = roadmap(&pool, p, "2027", ALICE).await.unwrap();
        roadmap(&pool, p, "later", ALICE).await.unwrap();
        history(&pool, &r, 1, ALICE).await;
        history(&pool, &r, 2, ALICE).await;
        milestone(&pool, p, "v1", ALICE, Some(&r)).await;
        milestone(&pool, p, "v2", ALICE, None).await;
    }
    assert_eq!(held_by(&pool, &gone).await, [2, 2, 2]);

    let deleted: bool = sqlx::query_scalar("SELECT tracker.delete_project($1::uuid)")
        .bind(&gone)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(deleted);
    assert_eq!(
        held_by(&pool, &gone).await,
        [0, 0, 0],
        "the deleted project leaves nothing"
    );
    assert_eq!(
        held_by(&pool, &kept).await,
        [2, 2, 2],
        "the other project keeps its rows"
    );
}

#[tokio::test]
async fn the_purge_sweep_clears_a_user_from_roadmaps_and_their_history() {
    const PURGED: &str = "00000000-0000-0000-0000-000000000002";
    let _f = fixture().await;
    let pool = pool().await;
    let p = project(&pool, "RMPURGE").await;
    let r = roadmap(&pool, &p, "2027", PURGED).await.unwrap();
    let other = roadmap(&pool, &p, "later", ALICE).await.unwrap();
    history(&pool, &r, 1, PURGED).await;
    history(&pool, &other, 1, ALICE).await;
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

    assert_eq!(
        scalar(
            &pool,
            &format!("SELECT count(*) FROM tracker.roadmaps WHERE id = '{r}' AND created_by IS NULL")
        )
        .await,
        1,
        "the roadmap stays, its creator cleared"
    );
    assert_eq!(
        scalar(
            &pool,
            &format!(
                "SELECT count(*) FROM tracker.roadmap_history WHERE roadmap_id = '{r}' \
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
                "SELECT count(*) FROM tracker.roadmaps r JOIN tracker.roadmap_history h ON h.roadmap_id = r.id \
                 WHERE r.id = '{other}' AND r.created_by = '{ALICE}' AND h.actor = '{ALICE}'"
            )
        )
        .await,
        1,
        "another user's roadmap and history are left"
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

/// Waits until `waiter` blocks on a lock, then reports whether milestone `m` is free: a statement that locks
/// roadmaps before milestones holds no milestone while it waits for a roadmap.
async fn milestone_free_while_waiting_for_a_roadmap(pool: &PgPool, m: &str, waiter: &str) -> bool {
    lock_waiter(waiter).await;
    let locked = sqlx::query("SELECT 1 FROM tracker.milestones WHERE id = $1::uuid FOR UPDATE NOWAIT")
        .bind(m)
        .execute(pool)
        .await;
    match locked {
        Ok(_) => true,
        Err(e) if e.as_database_error().and_then(|d| d.code()).as_deref() == Some("55P03") => false,
        Err(e) => panic!("milestone lock probe: {e}"),
    }
}

#[tokio::test]
async fn the_purge_sweep_and_a_project_delete_lock_roadmaps_before_milestones() {
    // Sorts before any other tombstone, so a fire of two takes it.
    const PURGED: &str = "00000000-0000-0000-0000-000000000001";
    let _f = fixture().await;
    let pool = pool().await;
    let p = project(&pool, "RMLOCKS").await;
    let r = roadmap(&pool, &p, "2027", PURGED).await.unwrap();
    let m = milestone(&pool, &p, "v1", PURGED, Some(&r)).await;
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(PURGED)
        .execute(&pool)
        .await
        .unwrap();

    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.roadmaps WHERE id = $1::uuid FOR UPDATE")
        .bind(&r)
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
    let sweep_free = milestone_free_while_waiting_for_a_roadmap(&pool, &m, "sweep_purged_users").await;
    holder.rollback().await.unwrap();
    assert_eq!(sweeper.await.unwrap(), Ok(()));
    assert!(sweep_free, "the sweep waiting for a roadmap holds no milestone");
    sqlx::query("DELETE FROM tracker.purged_users WHERE user_id = $1::uuid")
        .bind(PURGED)
        .execute(&pool)
        .await
        .unwrap();

    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.roadmaps WHERE id = $1::uuid FOR UPDATE")
        .bind(&r)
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
    let delete_free = milestone_free_while_waiting_for_a_roadmap(&pool, &m, "tracker.delete_project").await;
    holder.rollback().await.unwrap();
    assert_eq!(deleter.await.unwrap(), Ok(true));
    assert!(delete_free, "a project delete waiting for a roadmap holds no milestone");
}

#[tokio::test]
async fn a_roadmap_name_is_unique_per_project_case_insensitively_and_the_caps_are_trackerapis() {
    let _f = fixture().await;
    let pool = pool().await;
    let p = project(&pool, "RMUNIQ").await;
    let q = project(&pool, "RMUNIQB").await;
    roadmap(&pool, &p, "Beta", ALICE).await.unwrap();
    assert_eq!(
        roadmap(&pool, &p, "beta", ALICE).await,
        Err("roadmaps_project_name_idx".to_owned())
    );
    roadmap(&pool, &q, "beta", ALICE)
        .await
        .expect("another project takes the name");
    assert_eq!(
        roadmap(&pool, &p, "", ALICE).await,
        Err("roadmaps_name_check".to_owned())
    );
    roadmap(&pool, &p, &"n".repeat(MAX_ROADMAP_NAME_BYTES), ALICE)
        .await
        .expect("a name of the cap");
    assert_eq!(
        roadmap(&pool, &p, &"t".repeat(MAX_ROADMAP_NAME_BYTES + 1), ALICE).await,
        Err("roadmaps_name_check".to_owned())
    );
    let update = |sql: &'static str, value: String| {
        let pool = pool.clone();
        let p = p.clone();
        async move {
            sqlx::query(sql)
                .bind(&p)
                .bind(value)
                .execute(&pool)
                .await
                .map(|_| ())
                .map_err(constraint)
        }
    };
    let description = "UPDATE tracker.roadmaps SET description = $2 WHERE project_id = $1::uuid";
    update(description, "d".repeat(MAX_ROADMAP_DESCRIPTION_BYTES))
        .await
        .expect("a description of the cap");
    assert_eq!(
        update(description, "d".repeat(MAX_ROADMAP_DESCRIPTION_BYTES + 1)).await,
        Err("roadmaps_description_check".to_owned())
    );
    let state = "UPDATE tracker.roadmaps SET state = $2 WHERE project_id = $1::uuid";
    update(state, "archived".to_owned()).await.expect("archived is a state");
    assert_eq!(
        update(state, "closed".to_owned()).await,
        Err("roadmaps_state_check".to_owned())
    );
}
