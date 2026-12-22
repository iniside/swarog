//! The duplicate check of `Items::create_item` against the local Postgres.

use std::time::Duration;

use sqlx::PgPool;
use trackerapi::{
    CreateResult, CLOSED_STATES, CONTRIBUTOR_ROLE, MAX_CANDIDATES, SIMILARITY_THRESHOLD, STATES, STATE_NEEDS_DECISION,
};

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
    let first = create(&f, &swg, "Gateway drops the socket on reconnect", "", "")
        .await
        .created
        .unwrap();
    create(&f, &other, "Gateway drops the socket on reconnect", "", "")
        .await
        .created
        .expect("another project's item is no candidate");

    // Misspelled so that no word matches and only the trigram operator finds the first.
    let again = create(&f, &swg, "Gatway drop sockets reconect", "", "").await;
    assert_eq!(again.created, None);
    assert_eq!(keys(&again), ["SWG-1"]);
    let candidate = &again.candidates[0];
    assert_eq!(
        (candidate.title.as_str(), candidate.state.as_str()),
        (first.title.as_str(), "open")
    );
    assert!(
        candidate.score >= SIMILARITY_THRESHOLD && candidate.score <= 1.0,
        "{}",
        candidate.score
    );
    assert_eq!(item_count(&pool, &swg).await, 1);

    let unrelated = create(&f, &swg, "Wallet credit rounds down", "", "").await;
    assert_eq!(
        unrelated.created.expect("an unrelated title creates").key,
        "SWG-2",
        "a refused create takes no number"
    );
}

#[tokio::test]
async fn a_title_whose_words_another_items_body_holds_is_a_candidate() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    create(
        &f,
        &swg,
        "Login fails",
        "the refresh token rotation loses the family",
        "",
    )
    .await
    .created
    .unwrap();
    let reworded = create(&f, &swg, "token family rotation", "", "").await;
    assert_eq!(reworded.created, None);
    assert_eq!(keys(&reworded), ["SWG-1"]);
    assert!(
        reworded.candidates[0].score < SIMILARITY_THRESHOLD,
        "found through the body, not the title"
    );
}

/// Per state, a project whose one item is in it: a create of the same title answers it as a
/// candidate exactly when the state is not closed.
#[tokio::test]
async fn an_item_is_a_candidate_exactly_while_its_state_is_not_closed() {
    let f = fixture().await;
    let pool = pool().await;
    let title = "Purge sweep misses the history rows";
    for (i, state) in STATES.iter().enumerate() {
        let key = format!("ST{}", char::from(b'A' + i as u8));
        let p = project(&f, &key).await;
        let item = create(&f, &p, title, "", "seed").await.created.unwrap();
        let subject = (*state == STATE_NEEDS_DECISION).then_some("which sweep owns it");
        sqlx::query("UPDATE tracker.items SET state = $2, decision_subject = $3 WHERE id = $1::uuid")
            .bind(&item.id)
            .bind(state)
            .bind(subject)
            .execute(&pool)
            .await
            .unwrap();
        let again = create(&f, &p, title, "", "").await;
        if CLOSED_STATES.contains(state) {
            assert!(again.candidates.is_empty(), "{state}: {:?}", again.candidates);
            assert_eq!(
                again.created.expect("a closed item is no candidate").key,
                format!("{key}-2")
            );
        } else {
            assert_eq!(again.created, None, "{state}");
            assert_eq!(keys(&again), [format!("{key}-1")], "{state}");
            assert_eq!(again.candidates[0].state, *state);
        }
    }
}

#[tokio::test]
async fn distinct_because_creates_and_is_recorded_in_history_row_one() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    create(&f, &swg, "Lease renew races the takeover", "", "")
        .await
        .created
        .unwrap();
    let reason = "the takeover path, not the renew path";
    let forced = create(&f, &swg, "Lease renew races the takeover", "", reason).await;
    assert!(forced.candidates.is_empty());
    let item = forced.created.expect("distinct_because skips the check");
    assert_eq!(
        row_one(&pool, &item.id).await,
        ("create".to_string(), Some(format!("[null, \"{reason}\"]")))
    );

    let unchecked = create(&f, &swg, "Lease renew races the takeover", "", "").await;
    assert_eq!(unchecked.created, None, "the check still runs without distinct_because");
}

/// The reason and the `distinct_because` change of `item`'s history row 1.
async fn row_one(pool: &PgPool, item: &str) -> (String, Option<String>) {
    sqlx::query_as("SELECT reason, (changes -> 'distinct_because')::text FROM tracker.item_history WHERE item_id = $1::uuid AND version = 1")
        .bind(item)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The reason tags are the server's: a caller's `distinct_because` naming one stays data.
#[tokio::test]
async fn a_distinct_because_naming_a_reason_tag_leaves_the_reason_create() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    let item = create(&f, &swg, "Purge sweep skips a tombstone", "", "purge")
        .await
        .created
        .unwrap();
    assert_eq!(
        row_one(&pool, &item.id).await,
        ("create".to_string(), Some(r#"[null, "purge"]"#.to_string()))
    );
    let plain = create(&f, &swg, "Wallet credit rounds down", "", "")
        .await
        .created
        .unwrap();
    assert_eq!(row_one(&pool, &plain.id).await, ("create".to_string(), None));
}

#[tokio::test]
async fn candidates_are_capped_and_most_similar_first() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    // Least similar first, so the heap order is the reverse of the ranking and only ORDER BY puts
    // the exact title first.
    for title in [
        "Config cache misses revisions on boot after a slow restart in split mode today",
        "Config cache misses revisions on boot after a slow restart in split",
        "Config cache misses revisions on boot after a slow restart",
        "Config cache misses a revision on boot after restart",
        "Config cache misses a revision on boot",
        "Config cache misses a revision",
    ] {
        create(&f, &swg, title, "", "seed").await.created.unwrap();
    }
    let result = create(&f, &swg, "Config cache misses a revision", "", "").await;
    assert_eq!(result.candidates.len(), MAX_CANDIDATES);
    assert_eq!(result.candidates[0].key, "SWG-6");
    assert_eq!(result.candidates[1].key, "SWG-5");
    assert!(
        result.candidates.windows(2).all(|w| w[0].score >= w[1].score),
        "{:?}",
        result.candidates
    );
}

const RAW_CREATE: &str =
    "SELECT out_status, out_key FROM tracker.create_item($1::uuid, $2, '', 'bug', NULL, '{}'::text[], \
                          NULL, $3::uuid, NULL, $3::uuid, NULL, '', NULL, $4::text[], $5::real, $6::integer, \
                          '{}'::text[], '{}'::bigint[], false, '{}'::uuid[], NULL::uuid, NULL::uuid)";

/// [`RAW_CREATE`] of `title` in `project` by `user` on `conn`.
async fn raw_create(
    conn: &mut sqlx::PgConnection,
    project: &str,
    title: &str,
    user: &str,
) -> Vec<(String, Option<String>)> {
    sqlx::query_as(RAW_CREATE)
        .bind(project)
        .bind(title)
        .bind(user)
        .bind(CLOSED_STATES.to_vec())
        .bind(SIMILARITY_THRESHOLD)
        .bind(i32::try_from(MAX_CANDIDATES).unwrap())
        .fetch_all(conn)
        .await
        .unwrap()
}

/// A session threshold above the candidate's similarity does not hide it: the create sets its own.
#[tokio::test]
async fn a_session_similarity_threshold_does_not_change_detection() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = project(&f, "SWG").await;
    create(&f, &swg, "Gateway drops the socket on reconnect", "", "")
        .await
        .created
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query("SET pg_trgm.similarity_threshold = 0.95")
        .execute(&mut *conn)
        .await
        .unwrap();
    let rows = raw_create(&mut conn, &swg, "Gatway drop sockets reconect", ALICE).await;
    assert_eq!(rows, [("similar".to_string(), Some("SWG-1".to_string()))]);
    sqlx::query("RESET pg_trgm.similarity_threshold")
        .execute(&mut *conn)
        .await
        .unwrap();
}

/// Two users create one title in two open transactions: the second waits on the project row the
/// first locked, then reads the committed first item as its candidate.
#[tokio::test]
async fn a_create_waiting_on_the_project_lock_sees_the_first_create() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    let (first_pool, second_pool) = (pool().await, pool().await);
    let title = "Scheduler tick skips a due schedule";
    let mut first = first_pool.begin().await.unwrap();
    let rows = raw_create(&mut first, &swg, title, ALICE).await;
    assert_eq!(rows, [("ok".to_string(), Some("SWG-1".to_string()))]);

    let (project, waiting) = (swg.clone(), title.to_string());
    let (pid_tx, pid_rx) = tokio::sync::oneshot::channel();
    let second = tokio::spawn(async move {
        let mut tx = second_pool.begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        pid_tx.send(pid).unwrap();
        let rows = raw_create(&mut tx, &project, &waiting, BOB).await;
        tx.commit().await.unwrap();
        rows
    });
    let pid = pid_rx.await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let wait: Option<String> = sqlx::query_scalar("SELECT wait_event_type FROM pg_stat_activity WHERE pid = $1")
            .bind(pid)
            .fetch_optional(&first_pool)
            .await
            .unwrap()
            .flatten();
        if wait.as_deref() == Some("Lock") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the second create never waited on a lock"
        );
        assert!(!second.is_finished(), "the second create finished without waiting");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    first.commit().await.unwrap();
    let rows = second.await.unwrap();
    assert_eq!(rows, [("similar".to_string(), Some("SWG-1".to_string()))]);
}
