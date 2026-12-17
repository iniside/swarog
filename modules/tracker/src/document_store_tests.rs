//! `tracker.sync_document` against the local Postgres: a first sync creates a task per step, a re-sync of an
//! unchanged file writes nothing, a step's task follows its text, a step gone from the file goes obsolete (one in
//! needs-decision is kept), a keyed step follows its text in any state, a new document is a draft whose status no
//! re-sync writes, and every
//! refusal or failing step leaves the database as it was.

use serde_json::{json, Value};
use sqlx::PgPool;
use trackerapi::{CLOSED_STATES, MAX_DOC_MENTIONS};

use crate::links::mentioned;
use crate::test_support::{fixture, new_item, ALICE};
use crate::vocabulary_tests::lock_waiter;

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

/// A plan step: id, the key its heading names ("" for none), title and text.
struct Step<'a>(&'a str, &'a str, &'a str, &'a str);

/// A plan body naming `intro` above its steps, and the steps as sync takes them, each text's byte range.
fn plan(intro: &str, steps: &[Step]) -> (String, Value) {
    let mut body = format!("# A plan\n\nStatus: draft\n\n{intro}\n\n## Steps\n\n");
    let mut out = Vec::new();
    for Step(id, key, title, text) in steps {
        let keyed = if key.is_empty() {
            String::new()
        } else {
            format!(" ({key})")
        };
        body.push_str(&format!("### Step {id}{keyed}: {title} [t]\n\n"));
        let start = body.len();
        body.push_str(text);
        let end = body.len();
        body.push_str("\n\n");
        out.push(json!({"id": id, "key": key, "title": title, "start": start, "end": end}));
    }
    (body, Value::Array(out))
}

#[derive(Debug)]
struct Synced {
    status: String,
    detail: Option<String>,
    version: Option<i64>,
    steps: Value,
    obsoleted: Vec<String>,
    kept: Vec<String>,
}

impl Synced {
    fn keys(&self) -> Vec<String> {
        self.steps
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["key"].as_str().unwrap().to_owned())
            .collect()
    }
}

/// The sync of `body` as ALICE with read on every project, stored as sent (no sections, as a sync before structured
/// plans); its mentions are the keys outside the step headings.
async fn sync_on<'e>(
    e: impl sqlx::PgExecutor<'e>,
    project: &str,
    slug: &str,
    body: &str,
    steps: &Value,
    expected: i64,
) -> Result<Synced, sqlx::Error> {
    sync_structured(e, project, slug, body, None, steps, expected).await
}

/// [`sync_on`] with `sections` (a jsonb array) making the plan structured; the body is its own render, so it needs
/// no new keys spliced in (`p_key_at` NULL).
async fn sync_structured<'e>(
    e: impl sqlx::PgExecutor<'e>,
    project: &str,
    slug: &str,
    body: &str,
    sections: Option<&Value>,
    steps: &Value,
    expected: i64,
) -> Result<Synced, sqlx::Error> {
    let text = body
        .lines()
        .filter(|l| !l.starts_with("### Step "))
        .collect::<Vec<_>>()
        .join("\n");
    let (keys, ns) = mentioned(&text, MAX_DOC_MENTIONS);
    type Row = (
        String,
        Option<String>,
        Option<i64>,
        Option<String>,
        Option<Vec<String>>,
        Option<Vec<String>>,
    );
    let row: Row = sqlx::query_as(
        "SELECT out_status, out_detail, out_version, out_steps::text, out_obsoleted, out_kept FROM tracker.sync_document(\
         $1::uuid, $2, 'plan', 'A plan', $3, $3, $3, $10::jsonb, NULL::integer[], $4::jsonb, $5, $6::uuid, NULL, \
         'test-model', NULL, NULL, $7::text[], $8::bigint[], true, '{}'::uuid[], $9::text[])",
    )
    .bind(project)
    .bind(slug)
    .bind(body)
    .bind(steps.to_string())
    .bind(expected)
    .bind(ALICE)
    .bind(keys)
    .bind(ns)
    .bind(CLOSED_STATES.to_vec())
    .bind(sections.map(Value::to_string))
    .fetch_one(e)
    .await?;
    Ok(Synced {
        status: row.0,
        detail: row.1,
        version: row.2,
        steps: row.3.map(|s| serde_json::from_str(&s).unwrap()).unwrap_or(Value::Null),
        obsoleted: row.4.unwrap_or_default(),
        kept: row.5.unwrap_or_default(),
    })
}

async fn sync(pool: &PgPool, project: &str, slug: &str, doc: &(String, Value), expected: i64) -> Synced {
    sync_on(pool, project, slug, &doc.0, &doc.1, expected).await.unwrap()
}

fn ok(s: &Synced, version: i64) {
    assert_eq!((s.status.as_str(), s.version), ("ok", Some(version)), "{s:?}");
}

fn refused(s: &Synced, status: &str, detail: &str) {
    assert_eq!(
        (s.status.as_str(), s.detail.as_deref()),
        (status, Some(detail)),
        "{s:?}"
    );
}

/// Row counts and version sums of every table a sync writes.
async fn snapshot(pool: &PgPool) -> Vec<i64> {
    let row: (i64, i64, i64, i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM tracker.items), (SELECT coalesce(sum(version), 0)::bigint FROM tracker.items), \
         (SELECT count(*) FROM tracker.item_history), (SELECT count(*) FROM tracker.links), \
         (SELECT count(*) FROM tracker.documents), (SELECT coalesce(sum(version), 0)::bigint FROM tracker.documents), \
         (SELECT count(*) FROM tracker.document_revisions), (SELECT count(*) FROM tracker.document_steps)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let plan: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM tracker.plan_prose), (SELECT count(*) FROM tracker.plan_steps), \
         (SELECT count(*) FROM tracker.plan_revisions)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    vec![
        row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, plan.0, plan.1, plan.2,
    ]
}

/// (title, body, state, version, claimed_by, type) of the item `key`.
async fn task(pool: &PgPool, key: &str) -> (String, String, String, i64, Option<String>, String) {
    sqlx::query_as(
        "SELECT i.title, i.body, i.state, i.version, i.claimed_by::text, i.type FROM tracker.items i \
         JOIN tracker.projects p ON p.id = i.project_id WHERE p.key || '-' || i.n = $1",
    )
    .bind(key)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn count(pool: &PgPool, sql: &str, bind: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .bind(bind)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn document_id(pool: &PgPool, slug: &str) -> String {
    sqlx::query_scalar("SELECT id::text FROM tracker.documents WHERE slug = $1")
        .bind(slug)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_first_sync_creates_a_task_per_step_without_a_similar_check_or_step_mentions() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "DOC", false).await.unwrap().id;
    let named = f.create_item(ALICE, new_item(&p, "1: Schema")).await.unwrap();
    let doc = plan(
        &format!("Fixes {}.", named.key),
        &[
            Step("1", "", "Schema", "The schema, see DOC-1."),
            Step("2", "", "Ops", "The ops."),
        ],
    );

    let synced = sync(&pool, &p, "a-plan", &doc, 0).await;
    ok(&synced, 1);
    assert_eq!(
        synced.steps,
        json!([{"id": "1", "key": "DOC-2"}, {"id": "2", "key": "DOC-3"}])
    );
    assert!(synced.obsoleted.is_empty());
    assert_eq!(
        task(&pool, "DOC-2").await,
        (
            "1: Schema".into(),
            "The schema, see DOC-1.".into(),
            "open".into(),
            1,
            None,
            "task".into()
        )
    );
    assert_eq!(task(&pool, "DOC-3").await.0, "2: Ops");
    let id = document_id(&pool, "a-plan").await;
    let part_of = "SELECT count(*) FROM tracker.links WHERE kind = 'part-of' AND to_kind = 'document' AND to_id = $1 AND source = 'sync'";
    assert_eq!(count(&pool, part_of, &id).await, 2);
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM tracker.document_steps WHERE document_id = $1::uuid",
            &id
        )
        .await,
        2
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM tracker.document_revisions WHERE document_id = $1::uuid",
            &id
        )
        .await,
        1
    );
    let addressed =
        "SELECT count(*) FROM tracker.links WHERE from_id = $1 AND kind = 'addresses' AND source = 'mention'";
    assert_eq!(
        count(&pool, addressed, &id).await,
        1,
        "the intro's key, not the step text's"
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM tracker.links WHERE kind = 'mentions' AND from_id <> $1",
            ""
        )
        .await,
        0
    );
    let history = "SELECT count(*) FROM tracker.item_history h JOIN tracker.items i ON i.id = h.item_id \
                   WHERE i.title = $1 AND h.reason = 'sync' AND h.version = 1";
    assert_eq!(count(&pool, history, "1: Schema").await, 1);
}

#[tokio::test]
async fn a_resync_of_an_unchanged_file_writes_nothing_and_a_renamed_step_updates_its_task_only() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "DOC", false).await.unwrap().id;
    let first = sync(
        &pool,
        &p,
        "a-plan",
        &plan("", &[Step("1", "", "Schema", "a"), Step("2", "", "Ops", "b")]),
        0,
    )
    .await;
    let [k1, k2] = <[String; 2]>::try_from(first.keys()).unwrap();
    let keyed = plan("", &[Step("1", &k1, "Schema", "a"), Step("2", &k2, "Ops", "b")]);
    let synced = sync(&pool, &p, "a-plan", &keyed, 1).await;
    ok(&synced, 2);
    let before = snapshot(&pool).await;

    let again = sync(&pool, &p, "a-plan", &keyed, 2).await;
    ok(&again, 2);
    assert_eq!(again.keys(), [k1.clone(), k2.clone()]);
    assert_eq!(
        snapshot(&pool).await,
        before,
        "an unchanged file creates and bumps nothing"
    );

    let renamed = sync(
        &pool,
        &p,
        "a-plan",
        &plan("", &[Step("1", &k1, "Schema", "a"), Step("2", &k2, "Wire ops", "b2")]),
        2,
    )
    .await;
    ok(&renamed, 3);
    assert_eq!(task(&pool, &k1).await.3, 1);
    let (title, body, _, version, ..) = task(&pool, &k2).await;
    assert_eq!((title.as_str(), body.as_str(), version), ("2: Wire ops", "b2", 2));
    let history = "SELECT count(*) FROM tracker.item_history h JOIN tracker.items i ON i.id = h.item_id \
                   JOIN tracker.projects p ON p.id = i.project_id WHERE p.key || '-' || i.n = $1";
    assert_eq!(count(&pool, history, &k2).await, 2);
    assert_eq!(count(&pool, history, &k1).await, 1);
}

/// (status, version) of the document `slug`.
async fn stored(pool: &PgPool, slug: &str) -> (String, i64) {
    sqlx::query_as("SELECT status, version FROM tracker.documents WHERE slug = $1")
        .bind(slug)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_new_document_is_a_draft_and_a_resync_never_writes_its_status() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "DOC", false).await.unwrap().id;
    let first = sync(&pool, &p, "a-plan", &plan("", &[Step("1", "", "Schema", "a")]), 0).await;
    ok(&first, 1);
    assert_eq!(stored(&pool, "a-plan").await, ("draft".into(), 1));
    sqlx::query("UPDATE tracker.documents SET status = 'in progress' WHERE slug = 'a-plan'")
        .execute(&pool)
        .await
        .unwrap();
    let keyed = plan("", &[Step("1", &first.keys()[0], "Schema", "a")]);
    ok(&sync(&pool, &p, "a-plan", &keyed, 1).await, 2);
    let before = snapshot(&pool).await;

    ok(&sync(&pool, &p, "a-plan", &keyed, 2).await, 2);
    assert_eq!(
        snapshot(&pool).await,
        before,
        "an unchanged file bumps nothing whatever the stored status"
    );
    assert_eq!(
        stored(&pool, "a-plan").await,
        ("in progress".into(), 2),
        "a new revision keeps the stored status"
    );
}

#[tokio::test]
async fn a_removed_claimed_step_goes_obsolete_with_its_claim_released_and_its_id_is_not_reused() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "DOC", false).await.unwrap().id;
    let steps = [
        Step("1", "", "A", "a"),
        Step("2", "", "B", "b"),
        Step("3", "", "C", "c"),
    ];
    let first = sync(&pool, &p, "a-plan", &plan("", &steps), 0).await;
    let [k1, k2, k3] = <[String; 3]>::try_from(first.keys()).unwrap();
    sqlx::query(
        "UPDATE tracker.items i SET state = 'in-progress', claim_token = gen_random_uuid(), claimed_by = $2::uuid, \
         claimed_for = $2::uuid, claim_model = 'm', claim_expires_at = now() + interval '1 hour' \
         FROM tracker.projects p WHERE p.id = i.project_id AND p.key || '-' || i.n = $1",
    )
    .bind(&k2)
    .bind(ALICE)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE tracker.items i SET state = 'done' FROM tracker.projects p WHERE p.id = i.project_id AND p.key || '-' || i.n = $1")
        .bind(&k3)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(task(&pool, &k2).await.4.as_deref(), Some(ALICE));

    let synced = sync(&pool, &p, "a-plan", &plan("", &[Step("1", &k1, "A", "a")]), 1).await;
    ok(&synced, 2);
    assert_eq!(synced.obsoleted, [k2.as_str()]);
    let (_, _, state, version, claimed, _) = task(&pool, &k2).await;
    assert_eq!((state.as_str(), version, claimed), ("obsolete", 2, None));
    let (_, _, state, version, ..) = task(&pool, &k3).await;
    assert_eq!((state.as_str(), version), ("done", 1), "a closed step stays as it is");
    let history = "SELECT count(*) FROM tracker.item_history h JOIN tracker.items i ON i.id = h.item_id \
                   JOIN tracker.projects p ON p.id = i.project_id \
                   WHERE p.key || '-' || i.n = $1 AND h.reason = 'sync' AND h.changes ? 'state' AND h.changes ? 'claimed_by'";
    assert_eq!(count(&pool, history, &k2).await, 1);

    let before = snapshot(&pool).await;
    let reused = sync(
        &pool,
        &p,
        "a-plan",
        &plan("", &[Step("1", &k1, "A", "a"), Step("2", "", "B again", "b")]),
        2,
    )
    .await;
    refused(&reused, "obsolete", "2");
    assert_eq!(snapshot(&pool).await, before);
    let keyed = sync(
        &pool,
        &p,
        "a-plan",
        &plan("", &[Step("1", &k1, "A", "a"), Step("2", &k2, "B", "b")]),
        2,
    )
    .await;
    ok(&keyed, 3);
    assert_eq!(
        task(&pool, &k2).await.2,
        "obsolete",
        "a keyed step back in the file leaves its task's state"
    );
}

/// Sets the state of the item `key` by hand, with `subject` as its decision subject.
async fn set_state(pool: &PgPool, key: &str, state: &str, subject: Option<&str>) {
    sqlx::query(
        "UPDATE tracker.items i SET state = $2, decision_subject = $3 \
         FROM tracker.projects p WHERE p.id = i.project_id AND p.key || '-' || i.n = $1",
    )
    .bind(key)
    .bind(state)
    .bind(subject)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_removed_step_in_needs_decision_is_kept_with_its_subject() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "DOC", false).await.unwrap().id;
    let first = sync(
        &pool,
        &p,
        "a-plan",
        &plan("", &[Step("1", "", "A", "a"), Step("2", "", "B", "b")]),
        0,
    )
    .await;
    let [k1, k2] = <[String; 2]>::try_from(first.keys()).unwrap();
    set_state(&pool, &k2, "needs-decision", Some("which schema")).await;

    let synced = sync(&pool, &p, "a-plan", &plan("", &[Step("1", &k1, "A", "a")]), 1).await;
    ok(&synced, 2);
    assert!(synced.obsoleted.is_empty(), "{synced:?}");
    assert_eq!(synced.kept, [k2.as_str()]);
    let (_, _, state, version, ..) = task(&pool, &k2).await;
    assert_eq!((state.as_str(), version), ("needs-decision", 1));
    let subject: Option<String> = sqlx::query_scalar(
        "SELECT i.decision_subject FROM tracker.items i JOIN tracker.projects p ON p.id = i.project_id \
         WHERE p.key || '-' || i.n = $1",
    )
    .bind(&k2)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(subject.as_deref(), Some("which schema"));
    let history = "SELECT count(*) FROM tracker.item_history h JOIN tracker.items i ON i.id = h.item_id \
                   JOIN tracker.projects p ON p.id = i.project_id WHERE p.key || '-' || i.n = $1";
    assert_eq!(
        count(&pool, history, &k2).await,
        1,
        "no sync history row for the kept task"
    );
}

#[tokio::test]
async fn a_keyed_step_of_a_closed_task_follows_its_text_and_a_keyless_reuse_of_an_obsolete_id_is_refused() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "DOC", false).await.unwrap().id;
    let first = sync(
        &pool,
        &p,
        "a-plan",
        &plan("", &[Step("1", "", "A", "a"), Step("2", "", "B", "b")]),
        0,
    )
    .await;
    let [k1, k2] = <[String; 2]>::try_from(first.keys()).unwrap();
    set_state(&pool, &k1, "obsolete", None).await;
    set_state(&pool, &k2, "duplicate", None).await;

    let synced = sync(
        &pool,
        &p,
        "a-plan",
        &plan("", &[Step("1", &k1, "A2", "a2"), Step("2", &k2, "B2", "b2")]),
        1,
    )
    .await;
    ok(&synced, 2);
    let (title, body, state, version, ..) = task(&pool, &k1).await;
    assert_eq!(
        (title.as_str(), body.as_str(), state.as_str(), version),
        ("1: A2", "a2", "obsolete", 2)
    );
    let (title, _, state, version, ..) = task(&pool, &k2).await;
    assert_eq!((title.as_str(), state.as_str(), version), ("2: B2", "duplicate", 2));

    let before = snapshot(&pool).await;
    let reused = sync(
        &pool,
        &p,
        "a-plan",
        &plan("", &[Step("1", "", "A3", "a"), Step("2", &k2, "B2", "b2")]),
        2,
    )
    .await;
    refused(&reused, "obsolete", "1");
    let behind = sync(
        &pool,
        &p,
        "a-plan",
        &plan("", &[Step("1", &k1, "A2", "a2"), Step("2", "", "B3", "b2")]),
        2,
    )
    .await;
    refused(&behind, "behind", "2");
    assert_eq!(snapshot(&pool).await, before);
}

#[tokio::test]
async fn a_key_of_another_document_or_step_is_refused_and_a_keyless_step_with_a_row_is_behind() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "DOC", false).await.unwrap().id;
    let a = sync(
        &pool,
        &p,
        "plan-a",
        &plan("", &[Step("1", "", "A", "a"), Step("2", "", "B", "b")]),
        0,
    )
    .await;
    let b = sync(&pool, &p, "plan-b", &plan("", &[Step("1", "", "A", "a")]), 0).await;
    let (a1, a2, b1) = (a.keys()[0].clone(), a.keys()[1].clone(), b.keys()[0].clone());
    let before = snapshot(&pool).await;

    let foreign = sync(
        &pool,
        &p,
        "plan-a",
        &plan("", &[Step("1", &b1, "A", "a"), Step("2", &a2, "B", "b")]),
        1,
    )
    .await;
    refused(&foreign, "key", &format!("{b1} is not step 1 of this document"));
    let swapped = sync(
        &pool,
        &p,
        "plan-a",
        &plan("", &[Step("1", &a2, "A", "a"), Step("2", &a1, "B", "b")]),
        1,
    )
    .await;
    refused(&swapped, "key", &format!("{a2} is not step 1 of this document"));
    let behind = sync(
        &pool,
        &p,
        "plan-a",
        &plan("", &[Step("1", &a1, "A", "a"), Step("2", "", "B", "b")]),
        1,
    )
    .await;
    refused(&behind, "behind", "2");
    assert_eq!(snapshot(&pool).await, before, "a refusal writes nothing");
}

#[tokio::test]
async fn a_stale_version_or_a_bad_range_is_refused_with_nothing_written() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "DOC", false).await.unwrap().id;
    let doc = plan("", &[Step("1", "", "A", "a")]);
    ok(&sync(&pool, &p, "a-plan", &doc, 0).await, 1);
    let before = snapshot(&pool).await;

    refused(&sync(&pool, &p, "a-plan", &doc, 0).await, "stale", "1");
    refused(&sync(&pool, &p, "a-plan", &doc, 5).await, "stale", "1");
    refused(&sync(&pool, &p, "no-plan", &doc, 1).await, "stale", "0");
    let body = "# A plan\n\nStatus: draft\n\n### Step 1: A [t]\n\nzażółć\n".to_owned();
    let inside = body.find('ż').unwrap() + 1;
    let cut = json!([{"id": "1", "key": "", "title": "A", "start": inside, "end": body.len()}]);
    refused(
        &sync_on(&pool, &p, "b-plan", &body, &cut, 0).await.unwrap(),
        "range",
        "1",
    );
    let past = json!([{"id": "1", "key": "", "title": "A", "start": 0, "end": body.len() + 1}]);
    refused(
        &sync_on(&pool, &p, "b-plan", &body, &past, 0).await.unwrap(),
        "range",
        "1",
    );
    assert_eq!(snapshot(&pool).await, before);
}

#[tokio::test]
async fn a_failing_step_rolls_the_whole_sync_back() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "DOC", false).await.unwrap().id;
    let long = "x".repeat(300);
    let before = snapshot(&pool).await;
    let failed = sync_on(
        &pool,
        &p,
        "a-plan",
        &plan("", &[Step("1", "", "A", "a"), Step("2", "", &long, "b")]).0,
        &plan("", &[Step("1", "", "A", "a"), Step("2", "", &long, "b")]).1,
        0,
    )
    .await;
    let constraint = failed
        .unwrap_err()
        .as_database_error()
        .and_then(|d| d.constraint().map(str::to_owned));
    assert_eq!(constraint.as_deref(), Some("items_title_check"));
    assert_eq!(
        snapshot(&pool).await,
        before,
        "no document, task, link or step row of the failed sync"
    );

    let first = sync(&pool, &p, "a-plan", &plan("", &[Step("1", "", "A", "a")]), 0).await;
    let k1 = first.keys()[0].clone();
    let before = snapshot(&pool).await;
    let doc = plan(
        "",
        &[
            Step("1", &k1, "A renamed", "a"),
            Step("2", "", "B", "b"),
            Step("3", "", &long, "c"),
        ],
    );
    assert!(sync_on(&pool, &p, "a-plan", &doc.0, &doc.1, 1).await.is_err());
    assert_eq!(
        snapshot(&pool).await,
        before,
        "the revision, the rename and the step before the failing one roll back"
    );
}

#[tokio::test]
async fn generic_step_titles_in_two_plans_both_create() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "DOC", false).await.unwrap().id;
    let steps = [Step("1", "", "tests", "t"), Step("2", "", "docs", "d")];
    let a = sync(&pool, &p, "plan-a", &plan("", &steps), 0).await;
    let b = sync(&pool, &p, "plan-b", &plan("", &steps), 0).await;
    assert_eq!(
        (a.keys(), b.keys()),
        (
            vec!["DOC-1".to_owned(), "DOC-2".to_owned()],
            vec!["DOC-3".to_owned(), "DOC-4".to_owned()]
        )
    );
    for key in ["DOC-1", "DOC-3"] {
        assert_eq!(task(&pool, key).await.0, "1: tests");
    }
}

#[tokio::test]
async fn a_body_naming_201_keys_addresses_the_first_200_through_the_sync() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "DOC", false).await.unwrap().id;
    let r = f.create(ALICE, "REF", false).await.unwrap().id;
    sqlx::query("INSERT INTO tracker.items (id, project_id, n, title, type) SELECT gen_random_uuid(), $1::uuid, g, 't', 'task' FROM generate_series(1, 201) g")
        .bind(&r)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE tracker.projects SET next_n = 201 WHERE id = $1::uuid")
        .bind(&r)
        .execute(&pool)
        .await
        .unwrap();
    let intro = (1..=201).map(|n| format!("REF-{n}")).collect::<Vec<_>>().join(" ");
    ok(
        &sync(&pool, &p, "a-plan", &plan(&intro, &[Step("1", "", "A", "a")]), 0).await,
        1,
    );
    let id = document_id(&pool, "a-plan").await;
    let addressed =
        "SELECT count(*) FROM tracker.links WHERE from_id = $1 AND kind = 'addresses' AND source = 'mention'";
    assert_eq!(count(&pool, addressed, &id).await, MAX_DOC_MENTIONS as i64);
    let last = "SELECT count(*) FROM tracker.links l JOIN tracker.items i ON i.id::text = l.to_id WHERE l.from_id = $1 AND i.n = 201";
    assert_eq!(count(&pool, last, &id).await, 0);
}

/// A sync and a project delete on one project wait for each other on the project row, in either order, and
/// neither deadlocks: a delete waiting for a sync deletes what it wrote, a sync waiting for a delete is `gone`.
#[tokio::test]
async fn a_sync_and_a_project_delete_wait_for_each_other_without_deadlock() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "DOC", false).await.unwrap().id;
    let first = sync(&pool, &p, "a-plan", &plan("", &[Step("1", "", "A", "a")]), 0).await;
    let k1 = first.keys()[0].clone();

    let mut syncer = pool.begin().await.unwrap();
    let doc = plan("", &[Step("1", &k1, "A", "a2"), Step("2", "", "B", "b")]);
    ok(
        &sync_on(&mut *syncer, &p, "a-plan", &doc.0, &doc.1, 1).await.unwrap(),
        2,
    );
    let deleter = tokio::spawn({
        let (pool, p) = (pool.clone(), p.clone());
        async move {
            sqlx::query_scalar::<_, bool>("SELECT tracker.delete_project($1::uuid)")
                .bind(&p)
                .fetch_one(&pool)
                .await
                .map_err(|e| e.to_string())
        }
    });
    lock_waiter("tracker.delete_project").await;
    syncer.commit().await.unwrap();
    assert_eq!(deleter.await.unwrap(), Ok(true));
    assert_eq!(snapshot(&pool).await, vec![0; 11]);

    let p = f.create(ALICE, "DOCB", false).await.unwrap().id;
    ok(
        &sync(&pool, &p, "a-plan", &plan("", &[Step("1", "", "A", "a")]), 0).await,
        1,
    );
    let mut deleting = pool.begin().await.unwrap();
    let deleted: bool = sqlx::query_scalar("SELECT tracker.delete_project($1::uuid)")
        .bind(&p)
        .fetch_one(&mut *deleting)
        .await
        .unwrap();
    assert!(deleted);
    let syncing = tokio::spawn({
        let (pool, p) = (pool.clone(), p.clone());
        async move {
            let doc = plan("", &[Step("1", "", "A", "a")]);
            sync_on(&pool, &p, "a-plan", &doc.0, &doc.1, 1)
                .await
                .map(|s| s.status)
                .map_err(|e| e.to_string())
        }
    });
    lock_waiter("tracker.sync_document").await;
    deleting.commit().await.unwrap();
    assert_eq!(syncing.await.unwrap(), Ok("gone".to_owned()));
}

#[tokio::test]
async fn an_approved_legacy_plan_takes_one_structured_sync_and_is_then_refused() {
    let f = fixture().await;
    let pool = pool().await;
    let p = f.create(ALICE, "SWG", false).await.unwrap().id;
    // A plan synced before structured plans: no sections, no plan_prose row, then approved.
    let legacy = plan("", &[Step("1", "", "A", "a")]);
    ok(&sync(&pool, &p, "a-plan", &legacy, 0).await, 1);
    sqlx::query("UPDATE tracker.documents SET status = 'in progress' WHERE slug = 'a-plan'")
        .execute(&pool)
        .await
        .unwrap();
    let prose: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.plan_prose")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(prose, 0);

    // The same file with its sections is accepted once and stored structured, a new version even with the body
    // unchanged.
    let doc = plan("", &[Step("1", "SWG-1", "A", "a")]);
    let sections = json!([{"title": "Steps", "body": ""}]);
    ok(
        &sync_structured(&pool, &p, "a-plan", &doc.0, Some(&sections), &doc.1, 1)
            .await
            .unwrap(),
        2,
    );
    let stored: (String, i64, i64, i64) = sqlx::query_as(
        "SELECT d.status, (SELECT count(*) FROM tracker.plan_prose pp WHERE pp.document_id = d.id), \
                (SELECT count(*) FROM tracker.plan_steps ps WHERE ps.document_id = d.id), \
                (SELECT count(*) FROM tracker.plan_revisions pr WHERE pr.document_id = d.id AND pr.version = 2) \
         FROM tracker.documents d WHERE d.slug = 'a-plan'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored, ("in progress".into(), 1, 1, 1));

    // Now structured and approved: refused before the version check, nothing written.
    let before = snapshot(&pool).await;
    let refused_sync = sync_structured(&pool, &p, "a-plan", &doc.0, Some(&sections), &doc.1, 2)
        .await
        .unwrap();
    assert_eq!(
        (refused_sync.status.as_str(), refused_sync.detail.as_deref()),
        ("approved", None),
        "{refused_sync:?}"
    );
    let stale = sync_structured(&pool, &p, "a-plan", &doc.0, Some(&sections), &doc.1, 1)
        .await
        .unwrap();
    assert_eq!(stale.status, "approved", "{stale:?}");
    assert_eq!(snapshot(&pool).await, before);
}

#[tokio::test]
async fn migrate_leaves_only_the_structured_sync_signature() {
    fixture().await;
    let pool = pool().await;
    // A database migrated once already lacks the 17-argument overload: seed it, so migrate's DROP is what removes it.
    sqlx::query(
        "CREATE FUNCTION tracker.sync_document(uuid, text, text, text, text, jsonb, bigint, uuid, uuid, text, text, text, \
                                               text[], bigint[], boolean, uuid[], text[]) \
         RETURNS integer LANGUAGE sql AS 'SELECT 1'",
    )
    .execute(&pool)
    .await
    .unwrap();
    crate::schema::migrate(&pool).await.unwrap();
    let (old, new): (bool, bool) = sqlx::query_as(
        "SELECT to_regprocedure('tracker.sync_document(uuid,text,text,text,text,jsonb,bigint,uuid,uuid,text,text,text,\
                                text[],bigint[],boolean,uuid[],text[])') IS NULL, \
                to_regprocedure('tracker.sync_document(uuid,text,text,text,text,text,text,jsonb,integer[],jsonb,bigint,uuid,\
                                uuid,text,text,text,text[],bigint[],boolean,uuid[],text[])') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((old, new), (true, true));
    let overloads: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
         WHERE n.nspname = 'tracker' AND p.proname = 'sync_document'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(overloads, 1);
}
