//! The documents schema against the local Postgres: its CHECKs repeat the contract caps, a decision names an item
//! or a document, and a project delete takes its documents with their revisions, steps and links.

use sqlx::PgPool;
use trackerapi::{DOC_TYPES, MAX_DOC_BODY_BYTES};

use crate::test_support::{fixture, ALICE};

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
    e.as_database_error().and_then(|d| d.constraint()).unwrap_or_default().to_owned()
}

async fn document(pool: &PgPool, project: &str, slug: &str, status: &str, body: &str) -> Result<String, String> {
    sqlx::query_scalar(
        "INSERT INTO tracker.documents (id, project_id, slug, doc_type, status, title, body, created_by) \
         VALUES (gen_random_uuid(), $1::uuid, $2, 'plan', $3, 't', $4, $5::uuid) RETURNING id::text",
    )
    .bind(project)
    .bind(slug)
    .bind(status)
    .bind(body)
    .bind(ALICE)
    .fetch_one(pool)
    .await
    .map_err(constraint)
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned())).fetch_one(pool).await.unwrap()
}

/// A body of distinct words, the most lexemes a body of `bytes` can carry.
fn distinct_words(bytes: usize) -> String {
    let mut body = String::with_capacity(bytes);
    let mut i = 0u64;
    loop {
        let word = format!("w{i:x} ");
        if body.len() + word.len() > bytes {
            break;
        }
        body.push_str(&word);
        i += 1;
    }
    body.push_str(&"x".repeat(bytes - body.len()));
    body
}

#[tokio::test]
async fn document_checks_match_the_contract_caps_and_the_seed_matches_doc_types() {
    let _f = fixture().await;
    let pool = pool().await;
    let types: Vec<String> = sqlx::query_scalar("SELECT name FROM tracker.doc_types WHERE NOT archived ORDER BY position")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(types, DOC_TYPES);

    let p = project(&pool, "DOCS").await;
    let other = project(&pool, "OTHER").await;
    document(&pool, &p, "tracker-f3-documents", "draft", "").await.unwrap();
    assert_eq!(document(&pool, &p, "tracker-f3-documents", "draft", "").await.unwrap_err(), "documents_project_slug_key");
    document(&pool, &other, "tracker-f3-documents", "draft", "").await.unwrap();
    for slug in ["", "-a", "A", "a_b", "a b", "a.b"] {
        assert_eq!(document(&pool, &p, slug, "draft", "").await.unwrap_err(), "documents_slug_check", "{slug:?}");
    }
    for (i, status) in ["draft", "waiting for approval", "in progress", "done"].into_iter().enumerate() {
        document(&pool, &p, &format!("s{i}"), status, "").await.unwrap();
    }
    assert_eq!(document(&pool, &p, "bad", "in-progress", "").await.unwrap_err(), "documents_status_check");

    let body = distinct_words(MAX_DOC_BODY_BYTES);
    assert_eq!(body.len(), MAX_DOC_BODY_BYTES);
    let id = document(&pool, &p, "big", "draft", &body).await.unwrap();
    let found = count(&pool, &format!("SELECT count(*) FROM tracker.documents WHERE search @@ 'w1f'::tsquery AND id = '{id}'")).await;
    assert_eq!(found, 1, "a body at the cap is searchable");
    let over = "b".repeat(MAX_DOC_BODY_BYTES + 1);
    assert_eq!(document(&pool, &p, "over", "draft", &over).await.unwrap_err(), "documents_body_check");
    let revision = sqlx::query(
        "INSERT INTO tracker.document_revisions (document_id, version, title, body) VALUES ($1::uuid, 1, 't', $2)",
    )
    .bind(&id)
    .bind(&over)
    .execute(&pool)
    .await
    .map_err(constraint)
    .unwrap_err();
    assert_eq!(revision, "document_revisions_body_check");

    let task = item(&pool, &p, 1).await;
    let step = |step: &'static str, item: String| {
        let pool = pool.clone();
        let id = id.clone();
        async move {
            sqlx::query("INSERT INTO tracker.document_steps (document_id, step_id, item_id) VALUES ($1::uuid, $2, $3::uuid)")
                .bind(&id)
                .bind(step)
                .bind(&item)
                .execute(&pool)
                .await
                .map(|_| ())
                .map_err(constraint)
        }
    };
    step("5a", task.clone()).await.unwrap();
    assert_eq!(step("6", task.clone()).await.unwrap_err(), "document_steps_item_key");
    let second = item(&pool, &p, 2).await;
    assert_eq!(step("5a", second.clone()).await.unwrap_err(), "document_steps_pkey");
    for bad in ["", "a", "1A", "2.1", "5ab", "Step 1"] {
        assert_eq!(step(bad, second.clone()).await.unwrap_err(), "document_steps_step_id_check", "{bad:?}");
    }
}

#[tokio::test]
async fn a_decision_names_exactly_one_of_an_item_and_a_document() {
    let _f = fixture().await;
    let pool = pool().await;
    let p = project(&pool, "DECS").await;
    let task = item(&pool, &p, 1).await;
    let doc = document(&pool, &p, "plan", "draft", "").await.unwrap();
    let decide = |item: Option<&str>, document: Option<&str>| {
        sqlx::query(
            "INSERT INTO tracker.decisions (id, project_id, item_id, document_id, decided_at, what) \
             VALUES (gen_random_uuid(), $1::uuid, $2::uuid, $3::uuid, now(), 'w')",
        )
        .bind(p.clone())
        .bind(item.map(str::to_owned))
        .bind(document.map(str::to_owned))
        .execute(&pool)
    };
    decide(Some(&task), None).await.unwrap();
    decide(None, Some(&doc)).await.unwrap();
    assert_eq!(constraint(decide(None, None).await.unwrap_err()), "decisions_target_check");
    assert_eq!(constraint(decide(Some(&task), Some(&doc)).await.unwrap_err()), "decisions_target_check");
}

#[tokio::test]
async fn a_project_delete_takes_its_documents_revisions_steps_and_their_links() {
    let _f = fixture().await;
    let pool = pool().await;
    let gone = project(&pool, "GONE").await;
    let keep = project(&pool, "KEEP").await;
    let doc = document(&pool, &gone, "plan", "draft", "").await.unwrap();
    let kept_doc = document(&pool, &keep, "plan", "draft", "").await.unwrap();
    let task = item(&pool, &gone, 1).await;
    let kept = item(&pool, &keep, 1).await;
    sqlx::query("INSERT INTO tracker.document_revisions (document_id, version, title, body) VALUES ($1::uuid, 1, 't', 'b')")
        .bind(&doc)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO tracker.document_steps (document_id, step_id, item_id) VALUES ($1::uuid, '1', $2::uuid)")
        .bind(&doc)
        .bind(&task)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tracker.decisions (id, project_id, document_id, decided_at, what) \
         VALUES (gen_random_uuid(), $1::uuid, $2::uuid, now(), 'w')",
    )
    .bind(&gone)
    .bind(&doc)
    .execute(&pool)
    .await
    .unwrap();
    for (from_kind, from, to_kind, to) in [
        ("document", doc.as_str(), "item", task.as_str()),
        ("document", doc.as_str(), "item", kept.as_str()),
        ("item", kept.as_str(), "document", doc.as_str()),
        ("document", kept_doc.as_str(), "document", doc.as_str()),
        ("document", kept_doc.as_str(), "item", kept.as_str()),
    ] {
        sqlx::query(
            "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
             VALUES (gen_random_uuid(), $1, $2, 'relates', $3, $4, 'manual')",
        )
        .bind(from_kind)
        .bind(from)
        .bind(to_kind)
        .bind(to)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query("SELECT tracker.delete_project($1::uuid)").bind(&gone).execute(&pool).await.unwrap();
    let named = format!("'{doc}'");
    assert_eq!(count(&pool, &format!("SELECT count(*) FROM tracker.documents WHERE id = {named}")).await, 0);
    assert_eq!(count(&pool, &format!("SELECT count(*) FROM tracker.document_revisions WHERE document_id = {named}")).await, 0);
    assert_eq!(count(&pool, &format!("SELECT count(*) FROM tracker.document_steps WHERE document_id = {named}")).await, 0);
    assert_eq!(count(&pool, &format!("SELECT count(*) FROM tracker.decisions WHERE document_id = {named}")).await, 0);
    assert_eq!(
        count(&pool, &format!("SELECT count(*) FROM tracker.links WHERE from_id IN ({named}, '{task}') OR to_id IN ({named}, '{task}')")).await,
        0,
        "no link names a deleted document or item"
    );
    assert_eq!(count(&pool, "SELECT count(*) FROM tracker.links").await, 1, "the other project's own link stays");
    assert_eq!(count(&pool, &format!("SELECT count(*) FROM tracker.documents WHERE id = '{kept_doc}'")).await, 1);
}
