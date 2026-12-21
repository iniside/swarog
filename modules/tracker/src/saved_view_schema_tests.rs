//! The saved view schema against the local Postgres: a project delete takes its views and leaves another project's; the
//! purge sweep deletes a user's private views and keeps the shared ones, their creator cleared; names are unique per
//! scope and the CHECKs are trackerapi's caps.

use sqlx::PgPool;
use trackerapi::{MAX_QUERY_BYTES, MAX_VIEW_COLUMNS, MAX_VIEW_NAME_BYTES};

use crate::purge::{sweep_tx, PER_FIRE};
use crate::test_support::{fixture, ALICE, BOB};

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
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

/// A view of `by`, private unless `shared`; the error is the constraint it breaks.
async fn view(pool: &PgPool, project: &str, by: &str, shared: bool, name: &str) -> Result<(), String> {
    row(pool, project, by, shared, name, "", 0).await
}

async fn row(
    pool: &PgPool,
    project: &str,
    by: &str,
    shared: bool,
    name: &str,
    query: &str,
    columns: usize,
) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO tracker.saved_views (id, project_id, owner_user_id, name, query, columns, created_by) \
         VALUES (gen_random_uuid(), $1::uuid, CASE WHEN $3 THEN NULL ELSE $2::uuid END, $4, $5, $6, $2::uuid)",
    )
    .bind(project)
    .bind(by)
    .bind(shared)
    .bind(name)
    .bind(query)
    .bind(vec!["title"; columns])
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(|e| {
        e.as_database_error()
            .and_then(|d| d.constraint())
            .unwrap_or_default()
            .to_owned()
    })
}

/// `project`'s views as (name, owner, creator), by name.
async fn views(pool: &PgPool, project: &str) -> Vec<(String, Option<String>, Option<String>)> {
    sqlx::query_as(
        "SELECT name, owner_user_id::text, created_by::text FROM tracker.saved_views \
         WHERE project_id = $1::uuid ORDER BY name",
    )
    .bind(project)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_project_delete_takes_its_views_and_keeps_another_projects() {
    let _f = fixture().await;
    let pool = pool().await;
    let gone = project(&pool, "SVGONE").await;
    let kept = project(&pool, "SVKEPT").await;
    for p in [&gone, &kept] {
        view(&pool, p, ALICE, true, "shared").await.unwrap();
        view(&pool, p, BOB, false, "private").await.unwrap();
    }
    let deleted: bool = sqlx::query_scalar("SELECT tracker.delete_project($1::uuid)")
        .bind(&gone)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(deleted);
    assert_eq!(views(&pool, &gone).await, []);
    assert_eq!(views(&pool, &kept).await.len(), 2);
}

#[tokio::test]
async fn the_purge_deletes_a_users_private_views_and_keeps_the_shared_ones_with_no_creator() {
    let _f = fixture().await;
    let pool = pool().await;
    let p = project(&pool, "SVPURGE").await;
    view(&pool, &p, BOB, false, "a private").await.unwrap();
    view(&pool, &p, BOB, true, "b shared").await.unwrap();
    view(&pool, &p, ALICE, false, "c alice's").await.unwrap();
    view(&pool, &p, ALICE, true, "d alice's shared").await.unwrap();
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        sweep_tx(&mut tx, PER_FIRE).await.unwrap(),
        2,
        "one delete and one clear"
    );
    tx.commit().await.unwrap();

    let alice = || Some(ALICE.to_owned());
    assert_eq!(
        views(&pool, &p).await,
        [
            ("b shared".to_owned(), None, None),
            ("c alice's".to_owned(), alice(), alice()),
            ("d alice's shared".to_owned(), None, alice()),
        ]
    );
    let swept: bool = sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM tracker.purged_users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(swept, "the tombstone is swept");
}

#[tokio::test]
async fn view_names_are_unique_per_scope_and_the_checks_are_trackerapis_caps() {
    let _f = fixture().await;
    let pool = pool().await;
    let p = project(&pool, "SVUNIQ").await;
    let other = project(&pool, "SVUNIQB").await;
    view(&pool, &p, ALICE, true, "Bugs").await.unwrap();
    for (project, by) in [(&p, ALICE), (&p, BOB), (&other, ALICE)] {
        view(&pool, project, by, false, "bugs")
            .await
            .expect("each scope holds the name");
    }
    for (shared, index) in [
        (true, "saved_views_shared_name_idx"),
        (false, "saved_views_private_name_idx"),
    ] {
        assert_eq!(view(&pool, &p, ALICE, shared, "BUGS").await, Err(index.to_owned()));
    }

    let name = "n".repeat(MAX_VIEW_NAME_BYTES);
    let query = "q".repeat(MAX_QUERY_BYTES);
    row(&pool, &p, ALICE, true, &name, &query, MAX_VIEW_COLUMNS)
        .await
        .expect("every cap is admitted");
    let refused = [
        (String::new(), String::new(), 0, "saved_views_name_check"),
        (format!("{name}n"), String::new(), 0, "saved_views_name_check"),
        ("a\tb".into(), String::new(), 0, "saved_views_name_control_check"),
        ("a\u{85}b".into(), String::new(), 0, "saved_views_name_control_check"),
        ("q".into(), format!("{query}q"), 0, "saved_views_query_check"),
        (
            "c".into(),
            String::new(),
            MAX_VIEW_COLUMNS + 1,
            "saved_views_columns_check",
        ),
    ];
    for (name, query, columns, check) in refused {
        let got = row(&pool, &p, ALICE, true, &name, &query, columns).await;
        assert_eq!(got, Err(check.to_owned()), "{name:?}");
    }
    view(&pool, &p, ALICE, true, "Błędy – ważne")
        .await
        .expect("a letter outside ASCII is no control character");
}
