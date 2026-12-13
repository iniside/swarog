//! The document sync op (`documents.rs`) against the local Postgres: every input rule refused with its field before
//! any I/O, the write permission, the statuses of `tracker.sync_document` as op errors, and the mentions taken
//! from the body outside its step headings.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{
    DocStep, DocumentSynced, Items, StepTask, CONTRIBUTOR_ROLE, MAX_BODY_BYTES, MAX_DOC_BODY_BYTES, MAX_DOC_STEPS, MAX_HANDLE_BYTES,
    MAX_MODEL_BYTES, VIEWER_ROLE,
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
        status: "draft".into(),
        title: "A plan".into(),
        body,
        steps,
        expected_version: 0,
        on_behalf_of: String::new(),
        model: "test-model".into(),
    }
}

async fn sync(f: &Fixture, user: &str, d: SyncDocument) -> Result<DocumentSynced, Error> {
    let items: &dyn Items = &f.projects;
    let SyncDocument { project, slug, doc_type, status, title, body, steps, expected_version, on_behalf_of, model } = d;
    items.sync_document(who(user), project, slug, doc_type, status, title, body, steps, expected_version, on_behalf_of, model).await
}

async fn documents(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tracker.documents").fetch_one(pool).await.unwrap()
}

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
    let cases: Vec<(&str, Box<dyn Fn(&mut SyncDocument)>, String)> = vec![
        ("empty slug", Box::new(|d| d.slug = String::new()), MALFORMED_SLUG.into()),
        ("upper slug", Box::new(|d| d.slug = "A-plan".into()), MALFORMED_SLUG.into()),
        ("dash first", Box::new(|d| d.slug = "-plan".into()), MALFORMED_SLUG.into()),
        ("long slug", Box::new(|d| d.slug = "a".repeat(257)), MALFORMED_SLUG.into()),
        ("status", Box::new(|d| d.status = "Draft".into()), "status: not one of draft, waiting for approval, in progress, done".into()),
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
