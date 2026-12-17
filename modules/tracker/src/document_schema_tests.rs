//! The documents schema against the local Postgres: its CHECKs repeat the contract caps (the plan tables'
//! included), a decision names an item or a document, a project delete takes its documents with their revisions,
//! steps, plan rows and links, and the purge sweep and a project delete lock documents before items.

use sqlx::PgPool;
use trackerapi::{DOC_TYPES, MAX_DOC_BODY_BYTES, MAX_STEP_TAGS, MAX_TAG_BYTES};

use crate::purge::sweep_tx;
use crate::test_support::{fixture, ALICE};
use crate::vocabulary_tests::lock_waiter;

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
    e.as_database_error()
        .and_then(|d| d.constraint())
        .unwrap_or_default()
        .to_owned()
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
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The 4-letter part with index `i` (base 26), distinct for every `i` below 26^4.
fn part(i: usize) -> String {
    (0..4)
        .map(|d| (b'a' + (i / 26usize.pow(d) % 26) as u8) as char)
        .collect()
}

/// A body of exactly `bytes` bytes of distinct 4-letter parts joined by hyphens in chains of 300, the chains
/// apart by spaces: the most lexemes and positions per byte, as `simple` indexes each part and each chain.
fn hyphen_chains(bytes: usize) -> (String, usize) {
    let mut body = String::with_capacity(bytes);
    let mut i = 0;
    loop {
        let sep = if i == 0 {
            ""
        } else if i % 300 == 0 {
            " "
        } else {
            "-"
        };
        if body.len() + sep.len() + 4 > bytes {
            break;
        }
        body.push_str(sep);
        body.push_str(&part(i));
        i += 1;
    }
    body.push_str(&" ".repeat(bytes - body.len()));
    (body, i)
}

#[tokio::test]
async fn document_checks_match_the_contract_caps_and_the_seed_matches_doc_types() {
    let _f = fixture().await;
    let pool = pool().await;
    let types: Vec<String> =
        sqlx::query_scalar("SELECT name FROM tracker.doc_types WHERE NOT archived ORDER BY position")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(types, DOC_TYPES);

    let p = project(&pool, "DOCS").await;
    let other = project(&pool, "OTHER").await;
    document(&pool, &p, "tracker-f3-documents", "draft", "").await.unwrap();
    assert_eq!(
        document(&pool, &p, "tracker-f3-documents", "draft", "")
            .await
            .unwrap_err(),
        "documents_project_slug_key"
    );
    document(&pool, &other, "tracker-f3-documents", "draft", "")
        .await
        .unwrap();
    for slug in ["", "-a", "A", "a_b", "a b", "a.b"] {
        assert_eq!(
            document(&pool, &p, slug, "draft", "").await.unwrap_err(),
            "documents_slug_check",
            "{slug:?}"
        );
    }
    for (i, status) in ["draft", "waiting for approval", "in progress", "done"]
        .into_iter()
        .enumerate()
    {
        document(&pool, &p, &format!("s{i}"), status, "").await.unwrap();
    }
    assert_eq!(
        document(&pool, &p, "bad", "in-progress", "").await.unwrap_err(),
        "documents_status_check"
    );

    let (body, parts) = hyphen_chains(MAX_DOC_BODY_BYTES);
    assert_eq!(body.len(), MAX_DOC_BODY_BYTES);
    let id = document(&pool, &p, "big", "draft", &body)
        .await
        .expect("a body at the cap inserts");
    let search = |word: String| {
        let sql = format!("SELECT count(*) FROM tracker.documents WHERE search @@ '{word}'::tsquery AND id = '{id}'");
        let pool = pool.clone();
        async move { count(&pool, &sql).await }
    };
    // Part 1000 starts at byte 5000, inside the indexed first 256 KiB; the last part lies past it.
    assert_eq!(
        search(part(1000)).await,
        1,
        "a word in the first 256 KiB of a body at the cap is found"
    );
    assert_eq!(
        search(part(parts - 1)).await,
        0,
        "a word past the first 256 KiB is not indexed"
    );
    let over = "b".repeat(MAX_DOC_BODY_BYTES + 1);
    assert_eq!(
        document(&pool, &p, "over", "draft", &over).await.unwrap_err(),
        "documents_body_check"
    );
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
            sqlx::query(
                "INSERT INTO tracker.document_steps (document_id, step_id, item_id) VALUES ($1::uuid, $2, $3::uuid)",
            )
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
        assert_eq!(
            step(bad, second.clone()).await.unwrap_err(),
            "document_steps_step_id_check",
            "{bad:?}"
        );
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
    assert_eq!(
        constraint(decide(None, None).await.unwrap_err()),
        "decisions_target_check"
    );
    assert_eq!(
        constraint(decide(Some(&task), Some(&doc)).await.unwrap_err()),
        "decisions_target_check"
    );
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
    sqlx::query(
        "INSERT INTO tracker.document_revisions (document_id, version, title, body) VALUES ($1::uuid, 1, 't', 'b')",
    )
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
    for sql in [
        "INSERT INTO tracker.plan_prose (document_id, sections) VALUES ($1::uuid, '[]')",
        "INSERT INTO tracker.plan_steps (document_id, step_id, position, tags) VALUES ($1::uuid, '1', 1, '{t}')",
        "INSERT INTO tracker.plan_revisions (document_id, version, snapshot) VALUES ($1::uuid, 1, '{}')",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&doc)
            .execute(&pool)
            .await
            .unwrap();
    }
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
    sqlx::query("SELECT tracker.delete_project($1::uuid)")
        .bind(&gone)
        .execute(&pool)
        .await
        .unwrap();
    let named = format!("'{doc}'");
    assert_eq!(
        count(
            &pool,
            &format!("SELECT count(*) FROM tracker.documents WHERE id = {named}")
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &pool,
            &format!("SELECT count(*) FROM tracker.document_revisions WHERE document_id = {named}")
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &pool,
            &format!("SELECT count(*) FROM tracker.document_steps WHERE document_id = {named}")
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &pool,
            &format!("SELECT count(*) FROM tracker.decisions WHERE document_id = {named}")
        )
        .await,
        0
    );
    for table in ["plan_prose", "plan_steps", "plan_revisions"] {
        assert_eq!(
            count(
                &pool,
                &format!("SELECT count(*) FROM tracker.{table} WHERE document_id = {named}")
            )
            .await,
            0,
            "{table}"
        );
    }
    assert_eq!(
        count(&pool, &format!("SELECT count(*) FROM tracker.links WHERE from_id IN ({named}, '{task}') OR to_id IN ({named}, '{task}')")).await,
        0,
        "no link names a deleted document or item"
    );
    assert_eq!(
        count(&pool, "SELECT count(*) FROM tracker.links").await,
        1,
        "the other project's own link stays"
    );
    assert_eq!(
        count(
            &pool,
            &format!("SELECT count(*) FROM tracker.documents WHERE id = '{kept_doc}'")
        )
        .await,
        1
    );
}

/// Waits until `waiter` blocks on a lock of document `doc`, then reports whether item `item` is free: a statement
/// that locks documents before items holds no item while it waits for a document.
async fn item_free_while_waiting_for_a_document(pool: &PgPool, doc: &str, item: &str, waiter: &str) -> bool {
    lock_waiter(waiter).await;
    let locked = sqlx::query("SELECT 1 FROM tracker.items WHERE id = $1::uuid FOR UPDATE NOWAIT")
        .bind(item)
        .execute(pool)
        .await;
    match locked {
        Ok(_) => true,
        Err(e) if e.as_database_error().and_then(|d| d.code()).as_deref() == Some("55P03") => false,
        Err(e) => panic!("item lock probe: {e} ({doc})"),
    }
}

#[tokio::test]
async fn the_purge_sweep_and_a_project_delete_lock_documents_before_items() {
    // Sorts before any other tombstone, so a fire of two takes it.
    const PURGED: &str = "00000000-0000-0000-0000-000000000001";
    let _f = fixture().await;
    let pool = pool().await;
    let p = project(&pool, "LOCKS").await;
    let task = item(&pool, &p, 1).await;
    let doc = document(&pool, &p, "lock-order", "draft", "").await.unwrap();
    sqlx::query("UPDATE tracker.items SET owner = $1::uuid WHERE id = $2::uuid")
        .bind(PURGED)
        .bind(&task)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE tracker.documents SET created_by = $1::uuid WHERE id = $2::uuid")
        .bind(PURGED)
        .bind(&doc)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(PURGED)
        .execute(&pool)
        .await
        .unwrap();

    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.documents WHERE id = $1::uuid FOR UPDATE")
        .bind(&doc)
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
    let sweep_free = item_free_while_waiting_for_a_document(&pool, &doc, &task, "sweep_purged_users").await;
    holder.rollback().await.unwrap();
    let swept = sweeper.await.unwrap();
    sqlx::query("DELETE FROM tracker.purged_users WHERE user_id = $1::uuid")
        .bind(PURGED)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(swept, Ok(()));
    assert!(sweep_free, "the sweep waiting for a document holds no item");

    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM tracker.documents WHERE id = $1::uuid FOR UPDATE")
        .bind(&doc)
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
    let delete_free = item_free_while_waiting_for_a_document(&pool, &doc, &task, "tracker.delete_project").await;
    holder.rollback().await.unwrap();
    assert_eq!(deleter.await.unwrap(), Ok(true));
    assert!(delete_free, "a project delete waiting for a document holds no item");
}

/// The constraint a statement on the plan tables of document `doc` breaks, "" when it inserts.
async fn plan_row(pool: &PgPool, sql: &str, doc: &str) -> String {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
        .bind(doc)
        .execute(pool)
        .await
        .map(|_| String::new())
        .unwrap_or_else(constraint)
}

#[tokio::test]
async fn the_plan_tables_check_the_contract_caps_and_name_a_step_and_a_revision_of_their_document() {
    let _f = fixture().await;
    let pool = pool().await;
    let p = project(&pool, "PLANS").await;
    let doc = document(&pool, &p, "a-plan", "draft", "").await.unwrap();
    for (n, step) in [(1, "1"), (2, "2"), (3, "3")] {
        let task = item(&pool, &p, n).await;
        sqlx::query(
            "INSERT INTO tracker.document_steps (document_id, step_id, item_id) VALUES ($1::uuid, $2, $3::uuid)",
        )
        .bind(&doc)
        .bind(step)
        .bind(&task)
        .execute(&pool)
        .await
        .unwrap();
    }

    let prose = |sections: String| {
        format!("INSERT INTO tracker.plan_prose (document_id, sections) VALUES ($1::uuid, '{sections}')")
    };
    assert_eq!(
        plan_row(&pool, &prose("{}".into()), &doc).await,
        "plan_prose_sections_check",
        "not an array"
    );
    let over = format!(
        "[{{\"title\": \"a\", \"body\": \"{}\"}}]",
        "b".repeat(MAX_DOC_BODY_BYTES + 1)
    );
    assert_eq!(
        plan_row(&pool, &prose(over), &doc).await,
        "plan_prose_sections_check",
        "bodies over the cap"
    );
    let long = format!(
        "INSERT INTO tracker.plan_prose (document_id, priority, sections) VALUES ($1::uuid, '{}', '[]')",
        "p".repeat(256)
    );
    assert_eq!(plan_row(&pool, &long, &doc).await, "plan_prose_priority_check");
    let at_cap = format!(
        "[{{\"title\": \"a\", \"body\": \"{}\"}}]",
        "b".repeat(MAX_DOC_BODY_BYTES)
    );
    assert_eq!(plan_row(&pool, &prose(at_cap), &doc).await, "");

    let step = |id: &str, position: i32, tags: &str| {
        format!("INSERT INTO tracker.plan_steps (document_id, step_id, position, tags) VALUES ($1::uuid, '{id}', {position}, '{tags}')")
    };
    let many = format!("{{{}}}", ["t"; MAX_STEP_TAGS + 1].join(","));
    assert_eq!(
        plan_row(&pool, &step("1", 1, &many), &doc).await,
        "plan_steps_tags_check"
    );
    let long_tag = format!("{{{}}}", "t".repeat(MAX_TAG_BYTES + 1));
    assert_eq!(
        plan_row(&pool, &step("1", 1, &long_tag), &doc).await,
        "plan_steps_tags_check"
    );
    assert_eq!(
        plan_row(&pool, &step("1", 1, "{\"\"}"), &doc).await,
        "plan_steps_tags_check",
        "an empty tag"
    );
    assert_eq!(
        plan_row(&pool, &step("1", 0, "{t}"), &doc).await,
        "plan_steps_position_check"
    );
    assert_eq!(
        plan_row(&pool, &step("9", 1, "{t}"), &doc).await,
        "plan_steps_step_fkey",
        "a step the document lacks"
    );
    let at_tag_cap = format!(
        "{{{}}}",
        std::iter::repeat_n("t".repeat(MAX_TAG_BYTES), MAX_STEP_TAGS)
            .collect::<Vec<_>>()
            .join(",")
    );
    assert_eq!(plan_row(&pool, &step("1", 1, &at_tag_cap), &doc).await, "");
    assert_eq!(
        plan_row(&pool, &step("2", 1, "{t}"), &doc).await,
        "plan_steps_position_key"
    );
    // The position key is deferred: a swap in one statement passes.
    let swap =
        "UPDATE tracker.plan_steps SET position = CASE step_id WHEN '1' THEN 2 ELSE 1 END WHERE document_id = $1::uuid";
    assert_eq!(plan_row(&pool, &step("2", 2, "{}"), &doc).await, "");
    assert_eq!(plan_row(&pool, swap, &doc).await, "");

    let revision = |version: i64| {
        format!(
            "INSERT INTO tracker.plan_revisions (document_id, version, snapshot) VALUES ($1::uuid, {version}, '{{}}')"
        )
    };
    assert_eq!(
        plan_row(&pool, &revision(1), &doc).await,
        "plan_revisions_revision_fkey",
        "no document revision 1"
    );
    sqlx::query(
        "INSERT INTO tracker.document_revisions (document_id, version, title, body) VALUES ($1::uuid, 1, 't', 'b')",
    )
    .bind(&doc)
    .execute(&pool)
    .await
    .unwrap();
    let array = "INSERT INTO tracker.plan_revisions (document_id, version, snapshot) VALUES ($1::uuid, 1, '[]')";
    assert_eq!(plan_row(&pool, array, &doc).await, "plan_revisions_snapshot_check");
    assert_eq!(plan_row(&pool, &revision(1), &doc).await, "");
}
