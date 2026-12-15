//! The document sync op (`documents.rs`) against the local Postgres: every input rule refused with its field before
//! any I/O, the write permission, the statuses of `tracker.sync_document` as op errors, and the mentions taken
//! from the body outside its step headings.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{
    DocStep, DocumentSynced, Items, StepTask, CONTRIBUTOR_ROLE, MAX_BODY_BYTES, MAX_DOC_BODY_BYTES, MAX_DOC_STEPS, MAX_HANDLE_BYTES,
    MAX_MODEL_BYTES, MAX_TITLE_BYTES, User, VIEWER_ROLE,
};

use crate::documents::{MALFORMED_SLUG, MALFORMED_STEP_ID, NEGATIVE_VERSION, SyncDocument, TASK_TYPE_ARCHIVED};
use crate::items::MAY_NOT_WRITE;
use crate::service::UNKNOWN_PROJECT;
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, ALICE, BOB, CAROL};

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

/// A plan body of `steps` (id, key, title, text), and the steps as the op takes them.
fn plan(steps: &[(&str, &str, &str, &str)]) -> (String, Vec<DocStep>) {
    let mut body = "# A plan\n\nStatus: draft\n\n## Steps\n\n".to_string();
    let mut out = Vec::new();
    for (id, key, title, text) in steps {
        let keyed = if key.is_empty() { String::new() } else { format!(" ({key})") };
        body.push_str(&format!("### Step {id}{keyed}: {title} [t]\n\n"));
        let start = body.len() as i64;
        body.push_str(text);
        let end = body.len() as i64;
        body.push_str("\n\n");
        out.push(DocStep { id: (*id).into(), key: (*key).into(), title: (*title).into(), start, end });
    }
    (body, out)
}

/// A first sync of a one-step plan into `project`; each test changes one field.
fn doc(project: &str) -> SyncDocument {
    let (body, steps) = plan(&[("1", "", "First", "do the first thing")]);
    SyncDocument {
        project: project.into(),
        slug: "a-plan".into(),
        doc_type: "plan".into(),
        title: "A plan".into(),
        body,
        steps,
        expected_version: 0,
        on_behalf_of: String::new(),
        model: "test-model".into(),
        priority: String::new(),
        area: String::new(),
    }
}

/// The sync of `d` sending the empty status the CLI sends.
async fn sync(f: &Fixture, user: &str, d: SyncDocument) -> Result<DocumentSynced, Error> {
    sync_status(f, user, d, "").await
}

async fn sync_status(f: &Fixture, user: &str, d: SyncDocument, status: &str) -> Result<DocumentSynced, Error> {
    let items: &dyn Items = &f.projects;
    let SyncDocument { project, slug, doc_type, title, body, steps, expected_version, on_behalf_of, model, priority, area } = d;
    items
        .sync_document(who(user), project, slug, doc_type, status.into(), title, body, steps, expected_version, on_behalf_of, model, priority, area)
        .await
}

async fn documents(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tracker.documents").fetch_one(pool).await.unwrap()
}

/// A case name, the change to a valid sync and the refusal it gets.
type Case<'a> = (&'a str, Box<dyn Fn(&mut SyncDocument) + 'a>, String);

#[tokio::test]
async fn every_input_rule_is_refused_with_its_field() {
    let f = fixture().await;
    let pool = pool().await;
    f.create(ALICE, "SWG", false).await.unwrap();
    let step = |id: &str, key: &str, title: &str, start: i64, end: i64| DocStep {
        id: id.into(),
        key: key.into(),
        title: title.into(),
        start,
        end,
    };
    let long_title = "t".repeat(252);
    let cases: Vec<Case<'_>> = vec![
        ("empty slug", Box::new(|d| d.slug = String::new()), MALFORMED_SLUG.into()),
        ("upper slug", Box::new(|d| d.slug = "A-plan".into()), MALFORMED_SLUG.into()),
        ("dash first", Box::new(|d| d.slug = "-plan".into()), MALFORMED_SLUG.into()),
        ("long slug", Box::new(|d| d.slug = "a".repeat(257)), MALFORMED_SLUG.into()),
        ("empty title", Box::new(|d| d.title = String::new()), "title: 1 to 255 bytes".into()),
        ("long title", Box::new(|d| d.title = "t".repeat(256)), "title: 1 to 255 bytes".into()),
        ("body", Box::new(|d| d.body = "b".repeat(MAX_DOC_BODY_BYTES + 1)), format!("body: at most {MAX_DOC_BODY_BYTES} bytes")),
        ("version", Box::new(|d| d.expected_version = -1), NEGATIVE_VERSION.into()),
        ("model", Box::new(|d| d.model = "m".repeat(MAX_MODEL_BYTES + 1)), format!("model: at most {MAX_MODEL_BYTES} bytes")),
        (
            "on behalf of",
            Box::new(|d| d.on_behalf_of = "h".repeat(MAX_HANDLE_BYTES + 1)),
            format!("on_behalf_of: at most {MAX_HANDLE_BYTES} bytes"),
        ),
        ("letter id", Box::new(|d| d.steps[0].id = "a".into()), MALFORMED_STEP_ID.into()),
        ("two letters", Box::new(|d| d.steps[0].id = "1ab".into()), MALFORMED_STEP_ID.into()),
        ("empty id", Box::new(|d| d.steps[0].id = String::new()), MALFORMED_STEP_ID.into()),
        ("huge id", Box::new(|d| d.steps[0].id = "99999999999".into()), MALFORMED_STEP_ID.into()),
        ("leading zero", Box::new(|d| d.steps[0].id = "01".into()), MALFORMED_STEP_ID.into()),
        ("zero padded", Box::new(|d| d.steps[0].id = format!("{}1", "0".repeat(299))), MALFORMED_STEP_ID.into()),
        (
            "too many steps",
            Box::new(move |d| d.steps = (1..=MAX_DOC_STEPS + 1).map(|n| step(&n.to_string(), "", "t", 0, 0)).collect()),
            format!("steps: at most {MAX_DOC_STEPS}"),
        ),
        (
            "repeated id",
            Box::new(|d| d.steps = vec![step("1", "", "A", 0, 1), step("1", "", "B", 2, 3)]),
            "steps: step 1 follows step 1; step ids are unique and ascending".into(),
        ),
        (
            "descending ids",
            Box::new(|d| d.steps = vec![step("2", "", "A", 0, 1), step("1a", "", "B", 2, 3)]),
            "steps: step 1a follows step 2; step ids are unique and ascending".into(),
        ),
        (
            "letter before plain",
            Box::new(|d| d.steps = vec![step("3a", "", "A", 0, 1), step("3", "", "B", 2, 3)]),
            "steps: step 3 follows step 3a; step ids are unique and ascending".into(),
        ),
        ("key", Box::new(|d| d.steps[0].key = "swg-1".into()), "steps: the key of step 1 is not an item key".into()),
        ("empty step title", Box::new(|d| d.steps[0].title = String::new()), "steps: the title of step 1 is 1 to 252 bytes".into()),
        (
            "step title with its prefix",
            Box::new(move |d| {
                d.steps[0].id = "10".into();
                d.steps[0].title = long_title.clone();
            }),
            "steps: the title of step 10 is 1 to 251 bytes".into(),
        ),
        (
            "range past the body",
            Box::new(|d| d.steps[0].end = d.body.len() as i64 + 1),
            "steps: the text of step 1 is not a range of the body on character boundaries".into(),
        ),
        (
            "negative start",
            Box::new(|d| d.steps[0].start = -1),
            "steps: the text of step 1 is not a range of the body on character boundaries".into(),
        ),
        (
            "end before start",
            Box::new(|d| d.steps[0].end = d.steps[0].start - 1),
            "steps: the text of step 1 is not a range of the body on character boundaries".into(),
        ),
        (
            "inside a character",
            Box::new(|d| {
                d.body = "zażółć".into();
                d.steps[0].start = 0;
                d.steps[0].end = 3;
            }),
            "steps: the text of step 1 is not a range of the body on character boundaries".into(),
        ),
        (
            "step text",
            Box::new(|d| {
                d.body = "s".repeat(MAX_BODY_BYTES + 1);
                d.steps[0].start = 0;
                d.steps[0].end = MAX_BODY_BYTES as i64 + 1;
            }),
            format!("steps: the text of step 1 is over {MAX_BODY_BYTES} bytes"),
        ),
        (
            "overlap",
            Box::new(|d| d.steps = vec![step("1", "", "A", 0, 10), step("2", "", "B", 9, 12)]),
            "steps: the texts of step 1 and step 2 overlap".into(),
        ),
        (
            "overlap out of order",
            Box::new(|d| d.steps = vec![step("1", "", "A", 20, 30), step("2", "", "B", 0, 21)]),
            "steps: the texts of step 2 and step 1 overlap".into(),
        ),
    ];
    for (name, set, msg) in cases {
        let mut d = doc("SWG");
        set(&mut d);
        let err = sync(&f, ALICE, d).await.unwrap_err();
        assert_eq!((err.status, err.msg.as_str()), (Status::Invalid, msg.as_str()), "{name}");
    }
    // The checks run before any I/O: an unknown project still answers Invalid.
    let mut d = doc("NOPE");
    d.slug = String::new();
    assert_refused(sync(&f, ALICE, d).await, Status::Invalid, MALFORMED_SLUG);
    assert_eq!(documents(&pool).await, 0);
    // At the step cap the checks pass: an unknown project answers NotFound. Step 0 is a step id.
    let mut d = doc("NOPE");
    d.steps = (0..MAX_DOC_STEPS).map(|n| step(&n.to_string(), "", "t", 0, 0)).collect();
    assert_refused(sync(&f, ALICE, d).await, Status::NotFound, UNKNOWN_PROJECT);
    // Adjacent texts and an empty one at a boundary pass, as does a step title at its cap.
    let mut d = doc("SWG");
    d.steps = vec![step("1", "", "A", 0, 10), step("2", "", "B", 10, 10), step("2a", "", &"t".repeat(251), 10, 12)];
    let synced = sync(&f, ALICE, d).await.unwrap();
    assert_eq!(synced.steps.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["1", "2", "2a"]);
}

#[tokio::test]
async fn a_body_at_the_cap_syncs_end_to_end() {
    let f = fixture().await;
    let pool = pool().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap();
    let mut d = doc(&project.id);
    let text = "x".repeat(MAX_BODY_BYTES);
    let head = "# A plan\n\n### Step 1: Big [t]\n\n";
    let mut body = format!("{head}{text}\n");
    body.push_str(&"word ".repeat((MAX_DOC_BODY_BYTES - body.len()) / 5));
    body.push_str(&"y".repeat(MAX_DOC_BODY_BYTES - body.len()));
    assert_eq!(body.len(), MAX_DOC_BODY_BYTES);
    d.steps = vec![DocStep { id: "1".into(), key: String::new(), title: "Big".into(), start: head.len() as i64, end: (head.len() + text.len()) as i64 }];
    d.body = body;
    let synced = sync(&f, ALICE, d).await.unwrap();
    assert_eq!(synced, DocumentSynced { version: 1, steps: vec![StepTask { id: "1".into(), key: "SWG-1".into() }], obsoleted: vec![], kept: vec![] });
    let (stored, task): (i32, i32) = sqlx::query_as(
        "SELECT octet_length(d.body), octet_length(i.body) FROM tracker.documents d \
         JOIN tracker.document_steps ds ON ds.document_id = d.id JOIN tracker.items i ON i.id = ds.item_id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((stored as usize, task as usize), (MAX_DOC_BODY_BYTES, MAX_BODY_BYTES));
}

/// (status, version) of the document `a-plan`.
async fn stored(pool: &PgPool) -> (String, i64) {
    sqlx::query_as("SELECT status, version FROM tracker.documents WHERE slug = 'a-plan'").fetch_one(pool).await.unwrap()
}

#[tokio::test]
async fn a_sync_creates_a_draft_and_never_writes_the_status_it_sends() {
    let f = fixture().await;
    let pool = pool().await;
    f.create(ALICE, "SWG", false).await.unwrap();
    let mut d = doc("SWG");
    d.steps.clear();
    assert_eq!(sync_status(&f, ALICE, d.clone(), "done").await.unwrap().version, 1);
    assert_eq!(stored(&pool).await, ("draft".into(), 1), "a new document is a draft whatever the request sends");

    d.expected_version = 1;
    for status in ["in progress", "", "Not a status"] {
        assert_eq!(sync_status(&f, ALICE, d.clone(), status).await.unwrap().version, 1, "{status:?}");
        assert_eq!(stored(&pool).await, ("draft".into(), 1), "a status alone writes nothing: {status:?}");
    }
    sqlx::query("UPDATE tracker.documents SET status = 'waiting for approval' WHERE slug = 'a-plan'").execute(&pool).await.unwrap();
    d.body.push_str("More text.\n");
    assert_eq!(sync_status(&f, ALICE, d.clone(), "draft").await.unwrap().version, 2);
    assert_eq!(stored(&pool).await, ("waiting for approval".into(), 2), "a new revision keeps the stored status");
}

#[tokio::test]
async fn a_caller_without_write_is_refused() {
    let f = fixture().await;
    let pool = pool().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap();
    assert_refused(sync(&f, BOB, doc("SWG")).await, Status::NotFound, UNKNOWN_PROJECT);
    f.authz.grants(BOB, &project.id, VIEWER_ROLE);
    assert_refused(sync(&f, BOB, doc("SWG")).await, Status::Forbidden, MAY_NOT_WRITE);
    assert_refused(sync(&f, BOB, doc(&project.id)).await, Status::Forbidden, MAY_NOT_WRITE);
    assert_eq!(documents(&pool).await, 0);
    f.authz.grants(CAROL, &project.id, CONTRIBUTOR_ROLE);
    assert_eq!(sync(&f, CAROL, doc("SWG")).await.unwrap().version, 1);
}

#[tokio::test]
async fn the_sync_refusals_are_op_errors() {
    let f = fixture().await;
    f.create(ALICE, "SWG", false).await.unwrap();
    assert_eq!(sync(&f, ALICE, doc("SWG")).await.unwrap().steps, vec![StepTask { id: "1".into(), key: "SWG-1".into() }]);
    assert_refused(sync(&f, ALICE, doc("SWG")).await, Status::Conflict, "expected_version: the document is at version 1");
    let mut behind = doc("SWG");
    behind.expected_version = 1;
    assert_refused(
        sync(&f, ALICE, behind).await,
        Status::Conflict,
        "steps: the file is behind; step 1 has a task its heading does not name",
    );
    let mut wrong_key = doc("SWG");
    wrong_key.expected_version = 1;
    wrong_key.steps[0].key = "SWG-7".into();
    assert_refused(sync(&f, ALICE, wrong_key).await, Status::Invalid, "steps: SWG-7 is not step 1 of this document");
    let mut doc_type = doc("SWG");
    doc_type.slug = "another".into();
    doc_type.doc_type = "nope".into();
    assert_refused(sync(&f, ALICE, doc_type).await, Status::Invalid, "doc_type: not one of plan, research, reference");
    let mut removed = doc("SWG");
    removed.expected_version = 1;
    removed.steps.clear();
    assert_eq!(sync(&f, ALICE, removed).await.unwrap().obsoleted, vec!["SWG-1".to_string()]);
    let mut reused = doc("SWG");
    reused.expected_version = 1;
    assert_refused(
        sync(&f, ALICE, reused).await,
        Status::Invalid,
        "steps: step 1 was removed and its task is obsolete; give the step a new id",
    );
}

#[tokio::test]
async fn the_body_links_the_keys_it_names_outside_its_step_headings() {
    let f = fixture().await;
    let pool = pool().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap();
    let named = f.create_item(ALICE, new_item(&project.id, "named")).await.unwrap();
    assert_eq!(named.key, "SWG-1");
    let first = sync(&f, ALICE, doc("SWG")).await.unwrap();
    assert_eq!(first.steps[0].key, "SWG-2");
    let (mut body, mut steps) = plan(&[("1", "SWG-2", "First", "do the first thing")]);
    body.push_str("This addresses SWG-1.\n");
    steps[0].key = "SWG-2".into();
    let mut d = doc("SWG");
    d.body = body;
    d.steps = steps;
    d.expected_version = 1;
    assert_eq!(sync(&f, ALICE, d).await.unwrap().version, 2);
    let linked: Vec<String> = sqlx::query_scalar(
        "SELECT p.key || '-' || i.n FROM tracker.links l JOIN tracker.items i ON i.id::text = l.to_id \
         JOIN tracker.projects p ON p.id = i.project_id WHERE l.kind = 'addresses' ORDER BY i.n",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(linked, ["SWG-1"]);
}

#[tokio::test]
async fn an_archived_task_type_refuses_a_keyless_step_naming_the_type() {
    let f = fixture().await;
    let pool = pool().await;
    f.create(ALICE, "SWG", false).await.unwrap();
    sqlx::query("UPDATE tracker.types SET archived = true WHERE name = 'task'").execute(&pool).await.unwrap();
    let got = sync(&f, ALICE, doc("SWG")).await;
    sqlx::query("UPDATE tracker.types SET archived = false WHERE name = 'task'").execute(&pool).await.unwrap();
    assert_refused(got, Status::Invalid, TASK_TYPE_ARCHIVED);
    assert_eq!(documents(&pool).await, 0);
}

/// The owner, priority, area and version of the task of `key`, ids as text.
async fn task_fields(pool: &PgPool, key: &str) -> (Option<String>, Option<String>, Option<String>, i64) {
    let n: i64 = key.rsplit('-').next().unwrap().parse().unwrap();
    sqlx::query_as(
        "SELECT i.owner::text, i.priority, i.area_id::text, i.version FROM tracker.items i \
         JOIN tracker.projects p ON p.id = i.project_id WHERE p.key = $1 AND i.n = $2",
    )
    .bind(key.split('-').next().unwrap())
    .bind(n)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The history changes of version `version` of the task of `key`.
async fn task_changes(pool: &PgPool, key: &str, version: i64) -> serde_json::Value {
    let n: i64 = key.rsplit('-').next().unwrap().parse().unwrap();
    sqlx::query_scalar(
        "SELECT h.changes FROM tracker.item_history h JOIN tracker.items i ON i.id = h.item_id \
         JOIN tracker.projects p ON p.id = i.project_id WHERE p.key = $1 AND i.n = $2 AND h.version = $3",
    )
    .bind(key.split('-').next().unwrap())
    .bind(n)
    .bind(version)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn items_of(pool: &PgPool, project: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tracker.items WHERE project_id = $1::uuid")
        .bind(project)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The first sync of `doc` in `project` with `priority` and `area`, its one step's task keyed for a re-sync.
fn keyed(project: &str, key: &str) -> SyncDocument {
    let mut d = doc(project);
    d.expected_version = 1;
    d.steps[0].key = key.into();
    d
}

#[tokio::test]
async fn a_new_step_task_gets_the_owner_priority_and_area_of_the_sync() {
    let f = fixture().await;
    let pool = pool().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap();
    f.authz.grants(BOB, &project.id, CONTRIBUTOR_ROLE);
    let core = f.projects.add_area(who(ALICE), project.id.clone(), "core".into()).await.unwrap();

    let mut d = doc("SWG");
    d.on_behalf_of = "Bob#0002".into();
    d.priority = "now".into();
    d.area = "core".into();
    assert_eq!(sync(&f, ALICE, d).await.unwrap().steps[0].key, "SWG-1");
    assert_eq!(task_fields(&pool, "SWG-1").await, (Some(BOB.into()), Some("now".into()), Some(core.id.clone()), 1));
    let changes = task_changes(&pool, "SWG-1", 1).await;
    assert_eq!(changes["owner"], serde_json::json!([null, BOB]));
    assert_eq!(changes["priority"], serde_json::json!([null, "now"]));
    assert_eq!(changes["area"], serde_json::json!([null, core.id]));

    // A request without the new fields still syncs; the caller owns the task.
    let mut plain = doc("SWG");
    plain.slug = "b-plan".into();
    assert_eq!(sync(&f, ALICE, plain).await.unwrap().steps[0].key, "SWG-2");
    assert_eq!(task_fields(&pool, "SWG-2").await, (Some(ALICE.into()), None, None, 1));
}

#[tokio::test]
async fn a_resync_fills_an_empty_owner_and_brings_no_priority_or_area_back() {
    let f = fixture().await;
    let pool = pool().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap();
    f.authz.grants(BOB, &project.id, CONTRIBUTOR_ROLE);
    f.projects.add_area(who(ALICE), project.id.clone(), "core".into()).await.unwrap();
    let mut d = doc("SWG");
    d.priority = "now".into();
    d.area = "core".into();
    sync(&f, ALICE, d).await.unwrap();
    // Cleared by hand, then the owner emptied as a task synced before sync set owners.
    let none = String::new;
    let clear = vec!["priority".to_string(), "area".to_string()];
    let items: &dyn Items = &f.projects;
    items
        .set_fields(who(ALICE), "SWG-1".into(), 1, none(), none(), none(), none(), Vec::new(), none(), none(), none(), clear, none(), none())
        .await
        .unwrap();
    sqlx::query("UPDATE tracker.items SET owner = NULL WHERE project_id = $1::uuid").bind(&project.id).execute(&pool).await.unwrap();
    assert_eq!(task_fields(&pool, "SWG-1").await, (None, None, None, 2));

    let mut again = keyed("SWG", "SWG-1");
    again.on_behalf_of = "Bob#0002".into();
    again.priority = "next".into();
    again.area = "core".into();
    assert_eq!(sync(&f, ALICE, again).await.unwrap().version, 1);
    assert_eq!(task_fields(&pool, "SWG-1").await, (Some(BOB.into()), None, None, 3));
    assert_eq!(task_changes(&pool, "SWG-1", 3).await, serde_json::json!({"owner": [null, BOB]}));

    // A filled owner is never replaced, and an unchanged step is no change.
    sync(&f, ALICE, keyed("SWG", "SWG-1")).await.unwrap();
    assert_eq!(task_fields(&pool, "SWG-1").await, (Some(BOB.into()), None, None, 3));
}

#[tokio::test]
async fn an_unknown_or_archived_priority_or_area_is_refused_with_no_write() {
    let f = fixture().await;
    let pool = pool().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap();
    let other = f.create(ALICE, "OTH", false).await.unwrap();
    let core = f.projects.add_area(who(ALICE), project.id.clone(), "core".into()).await.unwrap();
    let gone = f.projects.add_area(who(ALICE), project.id.clone(), "gone".into()).await.unwrap();
    f.projects.archive_area(who(ALICE), project.id.clone(), gone.id.clone()).await.unwrap();
    f.projects.add_area(who(ALICE), other.id.clone(), "elsewhere".into()).await.unwrap();
    let live = format!("{} (core)", core.id);

    for (priority, area, message) in [
        ("", "nope", format!("area: not one of {live}")),
        ("", "Core", format!("area: not one of {live}")),
        ("", "elsewhere", format!("area: not one of {live}")),
        ("", "gone", format!("area: archived; one of {live}")),
        ("urgent", "core", "priority: not one of ".to_string()),
    ] {
        let mut d = doc("SWG");
        d.priority = priority.into();
        d.area = area.into();
        let err = sync(&f, ALICE, d).await.unwrap_err();
        assert_eq!(err.status, Status::Invalid, "{priority}/{area}: {err:?}");
        assert!(err.msg.starts_with(&message), "{priority}/{area}: {} is not {message}", err.msg);
    }
    let mut long = doc("SWG");
    long.area = "a".repeat(MAX_TITLE_BYTES + 1);
    assert_refused(sync(&f, ALICE, long).await, Status::Invalid, &format!("area: at most {MAX_TITLE_BYTES} bytes"));
    let mut long = doc("SWG");
    long.priority = "p".repeat(MAX_TITLE_BYTES + 1);
    assert_refused(sync(&f, ALICE, long).await, Status::Invalid, &format!("priority: at most {MAX_TITLE_BYTES} bytes"));
    assert_eq!((documents(&pool).await, items_of(&pool, &project.id).await), (0, 0));
}

#[tokio::test]
async fn an_archived_area_blocks_only_a_sync_that_creates_a_step() {
    let f = fixture().await;
    let pool = pool().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap();
    let core = f.projects.add_area(who(ALICE), project.id.clone(), "core".into()).await.unwrap();
    let mut d = doc("SWG");
    d.area = "core".into();
    sync(&f, ALICE, d).await.unwrap();
    f.projects.archive_area(who(ALICE), project.id.clone(), core.id.clone()).await.unwrap();

    let mut again = keyed("SWG", "SWG-1");
    again.area = "core".into();
    again.steps[0].title = "First, renamed".into();
    assert_eq!(sync(&f, ALICE, again).await.unwrap().version, 1);
    assert_eq!(task_fields(&pool, "SWG-1").await, (Some(ALICE.into()), None, Some(core.id.clone()), 2));

    let (body, steps) = plan(&[("1", "SWG-1", "First, renamed", "do the first thing"), ("2", "", "Second", "then this")]);
    let mut grown = keyed("SWG", "SWG-1");
    grown.body = body;
    grown.steps = steps;
    grown.area = "core".into();
    assert_refused(sync(&f, ALICE, grown).await, Status::Invalid, "area: archived; one of none");
    assert_eq!(items_of(&pool, &project.id).await, 1);
}
