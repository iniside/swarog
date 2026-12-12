//! The duplicate check of `Items::create_item` against the local Postgres.

use std::time::Duration;

use sqlx::PgPool;
use trackerapi::{CreateResult, CONTRIBUTOR_ROLE, MAX_CANDIDATES};

use crate::test_support::{fixture, new_item, Fixture, ALICE, BOB};

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

/// A granted project of ALICE keyed `key` in which BOB contributes; its id.
async fn project(f: &Fixture, key: &str) -> String {
    let id = f.create(ALICE, key, false).await.unwrap().id;
    f.authz.grants(BOB, &id, CONTRIBUTOR_ROLE);
    id
}

async fn create(f: &Fixture, project: &str, title: &str, body: &str, distinct_because: &str) -> CreateResult {
    let mut new = new_item(project, title);
    new.body = body.into();
    new.distinct_because = distinct_because.into();
    f.create_checked(ALICE, new).await.unwrap()
}

fn keys(result: &CreateResult) -> Vec<&str> {
    result.candidates.iter().map(|c| c.key.as_str()).collect()
}

async fn item_count(pool: &PgPool, project: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tracker.items WHERE project_id = $1::uuid")
        .bind(project)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_near_duplicate_title_answers_candidates_and_writes_nothing() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    let other = project(&f, "OTH").await;
    let first = create(&f, &swg, "Gateway drops the socket on reconnect", "", "").await.created.unwrap();
    create(&f, &other, "Gateway drops the socket on reconnect", "", "").await.created.expect("another project's item is no candidate");

    let again = create(&f, &swg, "Gateway drops socket on reconnect", "", "").await;
    assert_eq!(again.created, None);
    assert_eq!(keys(&again), ["SWG-1"]);
    let candidate = &again.candidates[0];
    assert_eq!((candidate.title.as_str(), candidate.state.as_str()), (first.title.as_str(), "open"));
    assert!(candidate.score > 0.3 && candidate.score <= 1.0, "{}", candidate.score);
    assert_eq!(item_count(&pool, &swg).await, 1);

    let unrelated = create(&f, &swg, "Wallet credit rounds down", "", "").await;
    assert_eq!(unrelated.created.expect("an unrelated title creates").key, "SWG-2", "a refused create takes no number");
}

#[tokio::test]
async fn a_title_whose_words_another_items_body_holds_is_a_candidate() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    create(&f, &swg, "Login fails", "the refresh token rotation loses the family", "").await.created.unwrap();
    let reworded = create(&f, &swg, "token family rotation", "", "").await;
    assert_eq!(reworded.created, None);
    assert_eq!(keys(&reworded), ["SWG-1"]);
    assert!(reworded.candidates[0].score < 0.3, "found through the body, not the title");
}

#[tokio::test]
async fn closed_items_are_no_candidates() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    for state in ["done", "obsolete", "duplicate"] {
        let item = create(&f, &swg, "Purge sweep misses the history rows", "", "x").await.created.unwrap();
        sqlx::query("UPDATE tracker.items SET state = $2 WHERE id = $1::uuid")
            .bind(&item.id)
            .bind(state)
            .execute(&pool)
            .await
            .unwrap();
    }
    let created = create(&f, &swg, "Purge sweep misses the history rows", "", "").await;
    assert!(created.candidates.is_empty(), "{:?}", created.candidates);
    assert_eq!(created.created.unwrap().key, "SWG-4");
}

#[tokio::test]
async fn distinct_because_creates_and_is_the_reason_of_history_row_one() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    create(&f, &swg, "Lease renew races the takeover", "", "").await.created.unwrap();
    let reason = "the takeover path, not the renew path";
    let forced = create(&f, &swg, "Lease renew races the takeover", "", reason).await;
    assert!(forced.candidates.is_empty());
    let item = forced.created.expect("distinct_because skips the check");
    let row_one: String = sqlx::query_scalar("SELECT reason FROM tracker.item_history WHERE item_id = $1::uuid AND version = 1")
        .bind(&item.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row_one, reason);
}

#[tokio::test]
async fn candidates_are_capped_and_most_similar_first() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    for title in [
        "Config cache misses a revision",
        "Config cache misses a revision on boot",
        "Config cache misses a revision on boot after restart",
        "Config cache misses revisions on boot after a slow restart",
        "Config cache misses revisions on boot after a slow restart in split",
        "Config cache misses revisions on boot after a slow restart in split mode today",
    ] {
        create(&f, &swg, title, "", "seed").await.created.unwrap();
    }
    let result = create(&f, &swg, "Config cache misses a revision", "", "").await;
    assert_eq!(result.candidates.len(), MAX_CANDIDATES);
    assert_eq!(result.candidates[0].key, "SWG-1");
    assert!(result.candidates.windows(2).all(|w| w[0].score >= w[1].score), "{:?}", result.candidates);
}

const RAW_CREATE: &str = "SELECT out_status, out_key FROM tracker.create_item($1::uuid, $2, '', 'bug', NULL, '{}'::text[], \
                          NULL, $3::uuid, NULL, $3::uuid, NULL, '', NULL)";

/// Two users create one title in two open transactions: the second waits on the project row the
/// first locked, then reads the committed first item as its candidate.
#[tokio::test]
async fn a_create_waiting_on_the_project_lock_sees_the_first_create() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    let (first_pool, second_pool) = (pool().await, pool().await);
    let title = "Scheduler tick skips a due schedule";
    let mut first = first_pool.begin().await.unwrap();
    let rows: Vec<(String, String)> =
        sqlx::query_as(RAW_CREATE).bind(&swg).bind(title).bind(ALICE).fetch_all(&mut *first).await.unwrap();
    assert_eq!(rows, [("ok".to_string(), "SWG-1".to_string())]);

    let (project, waiting) = (swg.clone(), title.to_string());
    let second = tokio::spawn(async move {
        let mut tx = second_pool.begin().await.unwrap();
        let rows: Vec<(String, Option<String>)> =
            sqlx::query_as(RAW_CREATE).bind(&project).bind(&waiting).bind(BOB).fetch_all(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        rows
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!second.is_finished(), "the second create waits for the project row");
    first.commit().await.unwrap();
    let rows = second.await.unwrap();
    assert_eq!(rows, [("similar".to_string(), Some("SWG-1".to_string()))]);
}
