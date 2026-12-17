//! The closing intents table and `tracker.close_item`, the automatic close, against the local
//! Postgres, the in-memory authz and directory.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{Item, Items, CONTRIBUTOR_ROLE, STATE_DONE};

use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE, BOB};

const REPOSITORY: &str = "0123456789abcdef0123456789abcdef";
const BRANCH: &str = "fedcba9876543210fedcba9876543210";

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

fn items(f: &Fixture) -> &dyn Items {
    &f.projects
}

/// A project `SWG` of ALICE in which BOB contributes, and one item of it.
async fn project_item(f: &Fixture) -> (String, Item) {
    let project = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &project, CONTRIBUTOR_ROLE);
    let mut new = new_item(&project, "closing marmot");
    new.distinct_because = "a test item".into();
    let item = f.create_item(ALICE, new).await.unwrap();
    (project, item)
}

async fn close(pool: &PgPool, project: &str, item: &Item, actor: &str, reason: &str) -> (String, Option<String>) {
    sqlx::query_as("SELECT out_status, out_detail FROM tracker.close_item($1::uuid, $2::uuid, $3::uuid, 'abc123', $4)")
        .bind(&item.id)
        .bind(project)
        .bind(actor)
        .bind(reason)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// (state, version, claim token) of the item as stored.
async fn stored(pool: &PgPool, item: &Item) -> (String, i64, Option<String>) {
    sqlx::query_as("SELECT state, version, claim_token::text FROM tracker.items WHERE id = $1::uuid")
        .bind(&item.id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// (actor, reason, changes) of the item's newest history row.
async fn last_history(pool: &PgPool, item: &Item) -> (Option<String>, String, serde_json::Value) {
    sqlx::query_as(
        "SELECT actor::text, reason, changes FROM tracker.item_history WHERE item_id = $1::uuid ORDER BY version DESC LIMIT 1",
    )
    .bind(&item.id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn close_item_closes_bumps_the_version_and_writes_history() {
    let (f, pool) = (fixture().await, pool().await);
    let (project, item) = project_item(&f).await;
    assert_eq!(
        close(&pool, &project, &item, BOB, "commit-close").await,
        ("ok".into(), None)
    );
    assert_eq!(stored(&pool, &item).await, (STATE_DONE.into(), item.version + 1, None));
    let (actor, reason, changes) = last_history(&pool, &item).await;
    assert_eq!((actor.as_deref(), reason.as_str()), (Some(BOB), "commit-close"));
    assert_eq!(changes["state"], serde_json::json!(["open", "done"]), "{changes}");
    assert_eq!(changes["source_ref"], serde_json::json!([null, "abc123"]), "{changes}");

    let mut new = new_item(&project, "review marmot");
    new.distinct_because = "another test item".into();
    let other = f.create_item(ALICE, new).await.unwrap();
    assert_eq!(close(&pool, &project, &other, ALICE, "review-close").await.0, "ok");
    assert_eq!(last_history(&pool, &other).await.1, "review-close");
}

#[tokio::test]
async fn close_item_skips_closed_and_undecided_items() {
    let (f, pool) = (fixture().await, pool().await);
    let (project, item) = project_item(&f).await;
    for state in ["done", "obsolete", "duplicate", "needs-decision"] {
        sqlx::query(
            "UPDATE tracker.items SET state = $2, decision_subject = CASE WHEN $2 = 'needs-decision' THEN 'q' END \
             WHERE id = $1::uuid",
        )
        .bind(&item.id)
        .bind(state)
        .execute(&pool)
        .await
        .unwrap();
        let before = stored(&pool, &item).await;
        assert_eq!(
            close(&pool, &project, &item, BOB, "commit-close").await,
            ("skipped".into(), Some(state.into()))
        );
        assert_eq!(stored(&pool, &item).await, before, "{state}");
    }
    for state in ["needs-check", "blocked"] {
        sqlx::query("UPDATE tracker.items SET state = $2, decision_subject = NULL WHERE id = $1::uuid")
            .bind(&item.id)
            .bind(state)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            close(&pool, &project, &item, BOB, "commit-close").await.0,
            "ok",
            "{state}"
        );
        assert_eq!(stored(&pool, &item).await.0, STATE_DONE);
    }
}

#[tokio::test]
async fn close_item_ends_a_live_claim() {
    let (f, pool) = (fixture().await, pool().await);
    let (project, item) = project_item(&f).await;
    let claim = items(&f)
        .claim(who(BOB), item.key.clone(), String::new(), "opus".into(), 0)
        .await
        .unwrap();
    assert!(stored(&pool, &item).await.2.is_some());
    assert_eq!(close(&pool, &project, &item, ALICE, "commit-close").await.0, "ok");
    let ended: (String, Option<String>, Option<String>, String, Option<String>) = sqlx::query_as(
        "SELECT state, claimed_by::text, claimed_for::text, claim_model, claim_token::text FROM tracker.items WHERE id = $1::uuid",
    )
    .bind(&item.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(ended, (STATE_DONE.into(), None, None, String::new(), None));
    let renewed = items(&f).renew(who(BOB), item.key.clone(), claim.token, 0).await;
    assert_eq!(renewed.unwrap_err().status, Status::Conflict);
}

#[tokio::test]
async fn a_human_write_that_read_the_item_before_the_close_is_stale() {
    let (f, pool) = (fixture().await, pool().await);
    let (project, item) = project_item(&f).await;
    assert_eq!(close(&pool, &project, &item, BOB, "commit-close").await.0, "ok");
    let none = String::new;
    let written: Result<Item, Error> = items(&f)
        .set_state(
            who(ALICE),
            item.key.clone(),
            item.version,
            "open".into(),
            none(),
            none(),
            none(),
            none(),
            none(),
            none(),
        )
        .await;
    assert_refused(
        written,
        Status::Conflict,
        &format!("expected_version: the item is at version {}", item.version + 1),
    );
    assert_eq!(stored(&pool, &item).await.0, STATE_DONE);
}

#[tokio::test]
async fn close_item_waits_for_a_human_write_holding_the_row_and_still_closes() {
    let (f, pool) = (fixture().await, pool().await);
    let (project, item) = project_item(&f).await;
    let mut human = pool.begin().await.unwrap();
    sqlx::query("UPDATE tracker.items SET title = 'renamed', version = version + 1 WHERE id = $1::uuid")
        .bind(&item.id)
        .execute(&mut *human)
        .await
        .unwrap();
    let closing = {
        let (pool, project, item) = (pool.clone(), project.clone(), item.clone());
        tokio::spawn(async move { close(&pool, &project, &item, BOB, "commit-close").await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!closing.is_finished(), "close_item takes the row lock");
    human.commit().await.unwrap();
    assert_eq!(closing.await.unwrap().0, "ok");
    assert_eq!(stored(&pool, &item).await, (STATE_DONE.into(), item.version + 2, None));
}

#[tokio::test]
async fn close_item_refuses_an_unknown_reason() {
    let (f, pool) = (fixture().await, pool().await);
    let (project, item) = project_item(&f).await;
    let refused = sqlx::query("SELECT * FROM tracker.close_item($1::uuid, $2::uuid, $3::uuid, 'abc123', 'set-state')")
        .bind(&item.id)
        .bind(&project)
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("close_item reason set-state"), "{refused}");
    assert_eq!(stored(&pool, &item).await.0, "open");
}

/// An intent insert; the refusing constraint's name on error.
async fn intent(pool: &PgPool, project: &str, item: &Item, branch: &str, source_ref: &str) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO tracker.close_intents (item_id, project_id, repository, branch, source_ref) \
         VALUES ($1::uuid, $2::uuid, $3, $4, $5)",
    )
    .bind(&item.id)
    .bind(project)
    .bind(REPOSITORY)
    .bind(branch)
    .bind(source_ref)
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

#[tokio::test]
async fn an_intent_names_a_branch_id_once_per_source_and_branch_and_goes_with_its_item() {
    let (f, pool) = (fixture().await, pool().await);
    let (project, item) = project_item(&f).await;
    intent(&pool, &project, &item, BRANCH, "abc123").await.unwrap();
    assert_eq!(
        intent(&pool, &project, &item, BRANCH, "abc123").await.unwrap_err(),
        "close_intents_pkey"
    );
    intent(&pool, &project, &item, &"4".repeat(32), "abc123").await.unwrap();
    intent(&pool, &project, &item, BRANCH, "def456").await.unwrap();
    assert_eq!(
        intent(&pool, &project, &item, "main", "ghi789").await.unwrap_err(),
        "close_intents_branch_check"
    );
    assert_eq!(
        intent(&pool, &project, &item, BRANCH, "").await.unwrap_err(),
        "close_intents_source_ref_check"
    );
    let applied: Option<String> = sqlx::query_scalar("SELECT applied_at::text FROM tracker.close_intents LIMIT 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(applied, None);

    sqlx::query("SELECT tracker.delete_project($1::uuid)")
        .bind(&project)
        .execute(&pool)
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.close_intents")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}
