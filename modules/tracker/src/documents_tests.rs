//! The document sync op (`documents.rs`) against the local Postgres: every input rule refused with its field before
//! any I/O, the write permission, the statuses of `tracker.sync_document` as op errors, and the mentions taken
//! from the body outside its step headings.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{
    DocSection, DocStep, DocumentSynced, Items, StepTask, User, CONTRIBUTOR_ROLE, MAX_BODY_BYTES, MAX_DOC_BODY_BYTES,
    MAX_DOC_SECTIONS, MAX_DOC_STEPS, MAX_HANDLE_BYTES, MAX_MODEL_BYTES, MAX_STEP_TAGS, MAX_TAG_BYTES, MAX_TITLE_BYTES,
    VIEWER_ROLE,
};

use crate::documents::{
    SyncDocument, MALFORMED_SLUG, MALFORMED_STEP_ID, NEGATIVE_VERSION, PLAN_APPROVED, PLAN_FORMAT_DIFFERS,
    PLAN_UNREADABLE, SECTIONS_MISSING, TASK_TYPE_ARCHIVED,
};
use crate::items::MAY_NOT_WRITE;
use crate::service::UNKNOWN_PROJECT;
use crate::test_support::{assert_refused, fixture, new_item, plan_body, who, Fixture, ALICE, BOB, CAROL};

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

/// The one step of [`doc`].
const FIRST: (&str, &str, &str, &str) = ("1", "", "First", "do the first thing");

/// A first sync into `project` of the plan `A plan` with `priority`, `area`, the `Steps` intro `intro` and `steps`
/// (id, key, title, text), its body the render the server compares it with.
fn plan_doc(
    project: &str,
    priority: &str,
    area: &str,
    intro: &str,
    steps: &[(&str, &str, &str, &str)],
) -> SyncDocument {
    let (body, steps, sections) = plan_body("A plan", priority, area, intro, steps);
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
        priority: priority.into(),
        area: area.into(),
        sections,
    }
}

/// A first sync of a one-step plan into `project`; each test changes one field.
fn doc(project: &str) -> SyncDocument {
    plan_doc(project, "", "", "", &[FIRST])
}

/// The sync of `d` sending the empty status the CLI sends.
async fn sync(f: &Fixture, user: &str, d: SyncDocument) -> Result<DocumentSynced, Error> {
    sync_status(f, user, d, "").await
}

async fn sync_status(f: &Fixture, user: &str, d: SyncDocument, status: &str) -> Result<DocumentSynced, Error> {
    let items: &dyn Items = &f.projects;
    let SyncDocument {
        project,
        slug,
        doc_type,
        title,
        body,
        steps,
        expected_version,
        on_behalf_of,
        model,
        priority,
        area,
        sections,
    } = d;
    items
        .sync_document(
            who(user),
            project,
            slug,
            doc_type,
            status.into(),
            title,
            body,
            steps,
            expected_version,
            on_behalf_of,
            model,
            priority,
            area,
            sections,
        )
        .await
}

async fn documents(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tracker.documents")
        .fetch_one(pool)
        .await
        .unwrap()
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
        tags: vec!["t".into()],
    };
    let long_title = "t".repeat(252);
    let cases: Vec<Case<'_>> = vec![
        (
            "empty slug",
            Box::new(|d| d.slug = String::new()),
            MALFORMED_SLUG.into(),
        ),
        (
            "upper slug",
            Box::new(|d| d.slug = "A-plan".into()),
            MALFORMED_SLUG.into(),
        ),
        (
            "dash first",
            Box::new(|d| d.slug = "-plan".into()),
            MALFORMED_SLUG.into(),
        ),
        (
            "long slug",
            Box::new(|d| d.slug = "a".repeat(257)),
            MALFORMED_SLUG.into(),
        ),
        (
            "empty title",
            Box::new(|d| d.title = String::new()),
            "title: 1 to 255 bytes".into(),
        ),
        (
            "long title",
            Box::new(|d| d.title = "t".repeat(256)),
            "title: 1 to 255 bytes".into(),
        ),
        (
            "body",
            Box::new(|d| d.body = "b".repeat(MAX_DOC_BODY_BYTES + 1)),
            format!("body: at most {MAX_DOC_BODY_BYTES} bytes"),
        ),
        (
            "version",
            Box::new(|d| d.expected_version = -1),
            NEGATIVE_VERSION.into(),
        ),
        (
            "model",
            Box::new(|d| d.model = "m".repeat(MAX_MODEL_BYTES + 1)),
            format!("model: at most {MAX_MODEL_BYTES} bytes"),
        ),
        (
            "on behalf of",
            Box::new(|d| d.on_behalf_of = "h".repeat(MAX_HANDLE_BYTES + 1)),
            format!("on_behalf_of: at most {MAX_HANDLE_BYTES} bytes"),
        ),
        (
            "letter id",
            Box::new(|d| d.steps[0].id = "a".into()),
            MALFORMED_STEP_ID.into(),
        ),
        (
            "two letters",
            Box::new(|d| d.steps[0].id = "1ab".into()),
            MALFORMED_STEP_ID.into(),
        ),
        (
            "empty id",
            Box::new(|d| d.steps[0].id = String::new()),
            MALFORMED_STEP_ID.into(),
        ),
        (
            "huge id",
            Box::new(|d| d.steps[0].id = "99999999999".into()),
            MALFORMED_STEP_ID.into(),
        ),
        (
            "leading zero",
            Box::new(|d| d.steps[0].id = "01".into()),
            MALFORMED_STEP_ID.into(),
        ),
        (
            "zero padded",
            Box::new(|d| d.steps[0].id = format!("{}1", "0".repeat(299))),
            MALFORMED_STEP_ID.into(),
        ),
        (
            "too many steps",
            Box::new(move |d| {
                d.steps = (1..=MAX_DOC_STEPS + 1)
                    .map(|n| step(&n.to_string(), "", "t", 0, 0))
                    .collect()
            }),
            format!("steps: at most {MAX_DOC_STEPS}"),
        ),
        (
            "repeated id",
            Box::new(|d| d.steps = vec![step("1", "", "A", 0, 1), step("1", "", "B", 2, 3)]),
            "steps: step 1 appears twice; step ids are unique".into(),
        ),
        (
            "too many tags",
            Box::new(|d| d.steps[0].tags = vec!["t".to_string(); MAX_STEP_TAGS + 1]),
            format!("steps: step 1 has more than {MAX_STEP_TAGS} tags"),
        ),
        (
            "tag with a space",
            Box::new(|d| d.steps[0].tags = vec!["a b".into()]),
            format!("steps: a tag of step 1 is 1 to {MAX_TAG_BYTES} ASCII letters, digits, '.', '_' or '-'"),
        ),
        (
            "long tag",
            Box::new(|d| d.steps[0].tags = vec!["t".repeat(MAX_TAG_BYTES + 1)]),
            format!("steps: a tag of step 1 is 1 to {MAX_TAG_BYTES} ASCII letters, digits, '.', '_' or '-'"),
        ),
        (
            "too many sections",
            Box::new(|d| {
                d.sections = (0..=MAX_DOC_SECTIONS)
                    .map(|n| DocSection {
                        title: n.to_string(),
                        body: String::new(),
                    })
                    .collect()
            }),
            format!("sections: at most {MAX_DOC_SECTIONS}"),
        ),
        (
            "empty section title",
            Box::new(|d| d.sections[0].title = String::new()),
            format!("sections: a title is 1 to {MAX_TITLE_BYTES} bytes"),
        ),
        (
            "repeated section title",
            Box::new(|d| {
                d.sections.push(DocSection {
                    title: "Steps".into(),
                    body: String::new(),
                })
            }),
            "sections: section titles are unique".into(),
        ),
        (
            "key",
            Box::new(|d| d.steps[0].key = "swg-1".into()),
            "steps: the key of step 1 is not an item key".into(),
        ),
        (
            "empty step title",
            Box::new(|d| d.steps[0].title = String::new()),
            "steps: the title of step 1 is 1 to 252 bytes".into(),
        ),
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
        assert_eq!(
            (err.status, err.msg.as_str()),
            (Status::Invalid, msg.as_str()),
            "{name}"
        );
    }
    // The checks run before any I/O: an unknown project still answers Invalid.
    let mut d = doc("NOPE");
    d.slug = String::new();
    assert_refused(sync(&f, ALICE, d).await, Status::Invalid, MALFORMED_SLUG);
    assert_eq!(documents(&pool).await, 0);
    // At the step cap the checks pass: an unknown project answers NotFound. Step 0 is a step id. A research
    // document is stored as sent, so its steps need not render.
    let mut d = doc("NOPE");
    d.doc_type = "research".into();
    d.steps = (0..MAX_DOC_STEPS)
        .map(|n| step(&n.to_string(), "", "t", 0, 0))
        .collect();
    assert_refused(sync(&f, ALICE, d).await, Status::NotFound, UNKNOWN_PROJECT);
    // Adjacent texts and an empty one at a boundary pass, as does a step title at its cap.
    let mut d = doc("SWG");
    d.doc_type = "research".into();
    d.steps = vec![
        step("1", "", "A", 0, 10),
        step("2", "", "B", 10, 10),
        step("2a", "", &"t".repeat(251), 10, 12),
    ];
    let synced = sync(&f, ALICE, d).await.unwrap();
    assert_eq!(
        synced.steps.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        ["1", "2", "2a"]
    );
    // Ids in any order pass, a plan's included.
    let mut d = plan_doc(
        "SWG",
        "",
        "",
        "",
        &[("2", "", "A", "a"), ("1a", "", "B", "b"), ("1", "", "C", "c")],
    );
    d.slug = "b-plan".into();
    let synced = sync(&f, ALICE, d).await.unwrap();
    assert_eq!(
        synced.steps.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        ["2", "1a", "1"]
    );
}

#[tokio::test]
async fn a_body_at_the_cap_syncs_end_to_end() {
    let f = fixture().await;
    let pool = pool().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap();
    // A research document: a plan's render adds its `Version:` line, over the cap.
    let mut d = doc(&project.id);
    d.doc_type = "research".into();
    let text = "x".repeat(MAX_BODY_BYTES);
    let head = "# A plan\n\n### Step 1: Big [t]\n\n";
    let mut body = format!("{head}{text}\n");
    body.push_str(&"word ".repeat((MAX_DOC_BODY_BYTES - body.len()) / 5));
    body.push_str(&"y".repeat(MAX_DOC_BODY_BYTES - body.len()));
    assert_eq!(body.len(), MAX_DOC_BODY_BYTES);
    d.steps = vec![DocStep {
        id: "1".into(),
        key: String::new(),
        title: "Big".into(),
        start: head.len() as i64,
        end: (head.len() + text.len()) as i64,
        tags: Vec::new(),
    }];
    d.body = body;
    let synced = sync(&f, ALICE, d).await.unwrap();
    assert_eq!(
        synced,
        DocumentSynced {
            version: 1,
            steps: vec![StepTask {
                id: "1".into(),
                key: "SWG-1".into()
            }],
            obsoleted: vec![],
            kept: vec![]
        }
    );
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
    sqlx::query_as("SELECT status, version FROM tracker.documents WHERE slug = 'a-plan'")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_sync_creates_a_draft_and_never_writes_the_status_it_sends() {
    let f = fixture().await;
    let pool = pool().await;
    f.create(ALICE, "SWG", false).await.unwrap();
    let mut d = plan_doc("SWG", "", "", "", &[]);
    assert_eq!(sync_status(&f, ALICE, d.clone(), "done").await.unwrap().version, 1);
    assert_eq!(
        stored(&pool).await,
        ("draft".into(), 1),
        "a new document is a draft whatever the request sends"
    );

    d.expected_version = 1;
    for status in ["in progress", "", "Not a status"] {
        assert_eq!(
            sync_status(&f, ALICE, d.clone(), status).await.unwrap().version,
            1,
            "{status:?}"
        );
        assert_eq!(
            stored(&pool).await,
            ("draft".into(), 1),
            "a status alone writes nothing: {status:?}"
        );
    }
    sqlx::query("UPDATE tracker.documents SET status = 'waiting for approval' WHERE slug = 'a-plan'")
        .execute(&pool)
        .await
        .unwrap();
    let more = plan_doc("SWG", "", "", "More text.", &[]);
    (d.body, d.sections) = (more.body, more.sections);
    assert_eq!(sync_status(&f, ALICE, d.clone(), "draft").await.unwrap().version, 2);
    assert_eq!(
        stored(&pool).await,
        ("waiting for approval".into(), 2),
        "a new revision keeps the stored status"
    );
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
    assert_eq!(
        sync(&f, ALICE, doc("SWG")).await.unwrap().steps,
        vec![StepTask {
            id: "1".into(),
            key: "SWG-1".into()
        }]
    );
    assert_refused(
        sync(&f, ALICE, doc("SWG")).await,
        Status::Conflict,
        "expected_version: the document is at version 1",
    );
    let mut behind = doc("SWG");
    behind.expected_version = 1;
    assert_refused(
        sync(&f, ALICE, behind).await,
        Status::Conflict,
        "steps: the file is behind; step 1 has a task its heading does not name",
    );
    let mut wrong_key = plan_doc("SWG", "", "", "", &[("1", "SWG-7", "First", "do the first thing")]);
    wrong_key.expected_version = 1;
    assert_refused(
        sync(&f, ALICE, wrong_key).await,
        Status::Invalid,
        "steps: SWG-7 is not step 1 of this document",
    );
    let mut doc_type = doc("SWG");
    doc_type.slug = "another".into();
    doc_type.doc_type = "nope".into();
    assert_refused(
        sync(&f, ALICE, doc_type).await,
        Status::Invalid,
        "doc_type: not one of plan, research, reference",
    );
    let mut removed = plan_doc("SWG", "", "", "", &[]);
    removed.expected_version = 1;
    assert_eq!(
        sync(&f, ALICE, removed).await.unwrap().obsoleted,
        vec!["SWG-1".to_string()]
    );
    // The plan without its step is a new version.
    let mut reused = doc("SWG");
    reused.expected_version = 2;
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
    let mut d = plan_doc(
        "SWG",
        "",
        "",
        "This addresses SWG-1.",
        &[("1", "SWG-2", "First", "do the first thing")],
    );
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
    sqlx::query("UPDATE tracker.types SET archived = true WHERE name = 'task'")
        .execute(&pool)
        .await
        .unwrap();
    let got = sync(&f, ALICE, doc("SWG")).await;
    sqlx::query("UPDATE tracker.types SET archived = false WHERE name = 'task'")
        .execute(&pool)
        .await
        .unwrap();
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

/// [`doc`] at version 1 with `priority` and `area`, its one step's task keyed `key` and titled `title`.
fn keyed(project: &str, priority: &str, area: &str, key: &str, title: &str) -> SyncDocument {
    let mut d = plan_doc(project, priority, area, "", &[("1", key, title, "do the first thing")]);
    d.expected_version = 1;
    d
}

#[tokio::test]
async fn a_new_step_task_gets_the_owner_priority_and_area_of_the_sync() {
    let f = fixture().await;
    let pool = pool().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap();
    f.authz.grants(BOB, &project.id, CONTRIBUTOR_ROLE);
    let core = f
        .projects
        .add_area(who(ALICE), project.id.clone(), "core".into())
        .await
        .unwrap();

    let mut d = plan_doc("SWG", "now", "core", "", &[FIRST]);
    d.on_behalf_of = "Bob#0002".into();
    assert_eq!(sync(&f, ALICE, d).await.unwrap().steps[0].key, "SWG-1");
    assert_eq!(
        task_fields(&pool, "SWG-1").await,
        (Some(BOB.into()), Some("now".into()), Some(core.id.clone()), 1)
    );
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
    f.projects
        .add_area(who(ALICE), project.id.clone(), "core".into())
        .await
        .unwrap();
    sync(&f, ALICE, plan_doc("SWG", "now", "core", "", &[FIRST]))
        .await
        .unwrap();
    // Cleared by hand, then the owner emptied as a task synced before sync set owners.
    let none = String::new;
    let clear = vec!["priority".to_string(), "area".to_string()];
    let items: &dyn Items = &f.projects;
    items
        .set_fields(
            who(ALICE),
            "SWG-1".into(),
            1,
            none(),
            none(),
            none(),
            none(),
            Vec::new(),
            none(),
            none(),
            none(),
            clear,
            none(),
            none(),
        )
        .await
        .unwrap();
    sqlx::query("UPDATE tracker.items SET owner = NULL WHERE project_id = $1::uuid")
        .bind(&project.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(task_fields(&pool, "SWG-1").await, (None, None, None, 2));

    // The plan's own priority and area are unchanged, so the document is too.
    let mut again = keyed("SWG", "now", "core", "SWG-1", "First");
    again.on_behalf_of = "Bob#0002".into();
    assert_eq!(sync(&f, ALICE, again).await.unwrap().version, 1);
    assert_eq!(task_fields(&pool, "SWG-1").await, (Some(BOB.into()), None, None, 3));
    assert_eq!(
        task_changes(&pool, "SWG-1", 3).await,
        serde_json::json!({"owner": [null, BOB]})
    );

    // A filled owner is never replaced, and an unchanged step is no change.
    sync(&f, ALICE, keyed("SWG", "now", "core", "SWG-1", "First"))
        .await
        .unwrap();
    assert_eq!(task_fields(&pool, "SWG-1").await, (Some(BOB.into()), None, None, 3));
}

#[tokio::test]
async fn an_unknown_or_archived_priority_or_area_is_refused_with_no_write() {
    let f = fixture().await;
    let pool = pool().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap();
    let other = f.create(ALICE, "OTH", false).await.unwrap();
    let core = f
        .projects
        .add_area(who(ALICE), project.id.clone(), "core".into())
        .await
        .unwrap();
    let gone = f
        .projects
        .add_area(who(ALICE), project.id.clone(), "gone".into())
        .await
        .unwrap();
    f.projects
        .archive_area(who(ALICE), project.id.clone(), gone.id.clone())
        .await
        .unwrap();
    f.projects
        .add_area(who(ALICE), other.id.clone(), "elsewhere".into())
        .await
        .unwrap();
    let live = format!("{} (core)", core.id);

    for (priority, area, message) in [
        ("", "nope", format!("area: not one of {live}")),
        ("", "Core", format!("area: not one of {live}")),
        ("", "elsewhere", format!("area: not one of {live}")),
        ("", "gone", format!("area: archived; one of {live}")),
        ("urgent", "core", "priority: not one of ".to_string()),
    ] {
        let d = plan_doc("SWG", priority, area, "", &[FIRST]);
        let err = sync(&f, ALICE, d).await.unwrap_err();
        assert_eq!(err.status, Status::Invalid, "{priority}/{area}: {err:?}");
        assert!(
            err.msg.starts_with(&message),
            "{priority}/{area}: {} is not {message}",
            err.msg
        );
    }
    let mut long = doc("SWG");
    long.area = "a".repeat(MAX_TITLE_BYTES + 1);
    assert_refused(
        sync(&f, ALICE, long).await,
        Status::Invalid,
        &format!("area: at most {MAX_TITLE_BYTES} bytes"),
    );
    let mut long = doc("SWG");
    long.priority = "p".repeat(MAX_TITLE_BYTES + 1);
    assert_refused(
        sync(&f, ALICE, long).await,
        Status::Invalid,
        &format!("priority: at most {MAX_TITLE_BYTES} bytes"),
    );
    assert_eq!((documents(&pool).await, items_of(&pool, &project.id).await), (0, 0));
}

#[tokio::test]
async fn an_archived_area_blocks_only_a_sync_that_creates_a_step() {
    let f = fixture().await;
    let pool = pool().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap();
    let core = f
        .projects
        .add_area(who(ALICE), project.id.clone(), "core".into())
        .await
        .unwrap();
    sync(&f, ALICE, plan_doc("SWG", "", "core", "", &[FIRST]))
        .await
        .unwrap();
    f.projects
        .archive_area(who(ALICE), project.id.clone(), core.id.clone())
        .await
        .unwrap();

    // The renamed heading is a new version of the plan.
    let again = keyed("SWG", "", "core", "SWG-1", "First, renamed");
    assert_eq!(sync(&f, ALICE, again).await.unwrap().version, 2);
    assert_eq!(
        task_fields(&pool, "SWG-1").await,
        (Some(ALICE.into()), None, Some(core.id.clone()), 2)
    );

    let mut grown = plan_doc(
        "SWG",
        "",
        "core",
        "",
        &[
            ("1", "SWG-1", "First, renamed", "do the first thing"),
            ("2", "", "Second", "then this"),
        ],
    );
    grown.expected_version = 2;
    assert_refused(
        sync(&f, ALICE, grown).await,
        Status::Invalid,
        "area: archived; one of none",
    );
    assert_eq!(items_of(&pool, &project.id).await, 1);
}

/// (version, revisions, plan revisions) of the document `a-plan`.
async fn versions(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT d.version, (SELECT count(*) FROM tracker.document_revisions r WHERE r.document_id = d.id), \
                (SELECT count(*) FROM tracker.plan_revisions r WHERE r.document_id = d.id) \
         FROM tracker.documents d WHERE d.slug = 'a-plan'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_plan_that_does_not_render_as_sent_is_refused_before_any_io() {
    let f = fixture().await;
    let pool = pool().await;
    f.create(ALICE, "SWG", false).await.unwrap();
    // An unknown project: each refusal comes before the project is read.
    let mut d = doc("NOPE");
    d.sections.clear();
    assert_refused(sync(&f, ALICE, d).await, Status::Invalid, SECTIONS_MISSING);
    let mut d = doc("NOPE");
    d.steps[0].tags.clear();
    assert_refused(sync(&f, ALICE, d).await, Status::Invalid, "steps: step 1 has no tags");
    let mut d = doc("NOPE");
    d.body.push_str("\nA paragraph no section or step holds.\n");
    assert_refused(sync(&f, ALICE, d).await, Status::Invalid, PLAN_FORMAT_DIFFERS);
    let mut d = doc("NOPE");
    d.steps[0].title = "Other".into();
    assert_refused(sync(&f, ALICE, d).await, Status::Invalid, PLAN_FORMAT_DIFFERS);
    let mut d = doc("NOPE");
    d.sections.insert(
        0,
        DocSection {
            title: "Goal".into(),
            body: "## Not a section".into(),
        },
    );
    assert_refused(sync(&f, ALICE, d).await, Status::Invalid, PLAN_UNREADABLE);
    assert_eq!(documents(&pool).await, 0);

    // Another type is stored as sent, sections or not.
    let mut d = doc("SWG");
    d.doc_type = "research".into();
    d.sections.clear();
    d.body.push_str("\nA paragraph no section or step holds.\n");
    assert_eq!(sync(&f, ALICE, d).await.unwrap().version, 1);
}

#[tokio::test]
async fn a_resync_differing_only_in_its_header_status_version_or_blank_lines_makes_no_revision() {
    let f = fixture().await;
    let pool = pool().await;
    f.create(ALICE, "SWG", false).await.unwrap();
    sync(&f, ALICE, doc("SWG")).await.unwrap();
    assert_eq!(versions(&pool).await, (1, 1, 1));
    let stored: String = sqlx::query_scalar("SELECT body FROM tracker.documents WHERE slug = 'a-plan'")
        .fetch_one(&pool)
        .await
        .unwrap();

    // The file as exported (the stored body), and as an older tool wrote it: no Version: line, a Status: line,
    // extra blank lines and trailing spaces.
    let exported = keyed("SWG", "", "", "SWG-1", "First");
    assert!(
        stored.starts_with("# A plan\nVersion: 1\n\n## Steps\n\n### Step 1 (SWG-1): First [t]\n"),
        "{stored}"
    );
    let mut as_stored = exported.clone();
    let offset = stored.len() as i64 - as_stored.body.len() as i64;
    as_stored.steps[0].start += offset;
    as_stored.steps[0].end += offset;
    as_stored.body = stored.clone();
    assert_eq!(sync(&f, ALICE, as_stored).await.unwrap().version, 1);
    let mut older = exported.clone();
    older.body = older
        .body
        .replacen("# A plan\n\n", "# A plan\nVersion: 7\n\nStatus: draft\n\n\n", 1)
        .replace("[t]\n", "[t]  \n");
    let shift = older.body.len() as i64 - exported.body.len() as i64;
    older.steps[0].start += shift;
    older.steps[0].end += shift;
    assert_eq!(sync(&f, ALICE, older).await.unwrap().version, 1);
    assert_eq!(
        versions(&pool).await,
        (1, 1, 1),
        "no new revision for a header-only difference"
    );

    // A real change is one new revision, the stored body the render.
    let changed = keyed("SWG", "", "", "SWG-1", "First, renamed");
    assert_eq!(sync(&f, ALICE, changed).await.unwrap().version, 2);
    assert_eq!(versions(&pool).await, (2, 2, 2));
}

#[tokio::test]
async fn a_plan_sync_stores_its_header_sections_step_positions_tags_and_keys() {
    let f = fixture().await;
    let pool = pool().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap();
    f.projects
        .add_area(who(ALICE), project.id.clone(), "core".into())
        .await
        .unwrap();
    let body = "# Tagged\n\nPriority: now\nArea: core\n\n## Goal\n\nShip it.\n\n## Steps\n\nIntro.\n\n\
                ### Step 2: Second [core, db]\n\nsecond text\n\n### Step 1a: First [t]\n\nfirst text\n\n## Notes\n\nLast.\n";
    let range = |text: &str| {
        let start = body.find(text).unwrap() as i64;
        (start, start + text.len() as i64)
    };
    let step = |id: &str, title: &str, text: &str, tags: &[&str]| {
        let (start, end) = range(text);
        DocStep {
            id: id.into(),
            key: String::new(),
            title: title.into(),
            start,
            end,
            tags: tags.iter().map(|t| t.to_string()).collect(),
        }
    };
    let section = |title: &str, body: &str| DocSection {
        title: title.into(),
        body: body.into(),
    };
    let mut d = doc("SWG");
    d.title = "Tagged".into();
    d.priority = "now".into();
    d.area = "core".into();
    d.body = body.into();
    d.steps = vec![
        step("2", "Second", "second text", &["core", "db"]),
        step("1a", "First", "first text", &["t"]),
    ];
    d.sections = vec![
        section("Goal", "Ship it."),
        section("Steps", "Intro."),
        section("Notes", "Last."),
    ];
    let synced = sync(&f, ALICE, d).await.unwrap();
    assert_eq!(
        synced.steps,
        vec![
            StepTask {
                id: "2".into(),
                key: "SWG-1".into()
            },
            StepTask {
                id: "1a".into(),
                key: "SWG-2".into()
            }
        ]
    );

    let stored: String = sqlx::query_scalar("SELECT body FROM tracker.documents WHERE slug = 'a-plan'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        stored,
        "# Tagged\nVersion: 1\n\nPriority: now\nArea: core\n\n## Goal\n\nShip it.\n\n## Steps\n\nIntro.\n\n\
         ### Step 2 (SWG-1): Second [core, db]\n\nsecond text\n\n### Step 1a (SWG-2): First [t]\n\nfirst text\n\n## Notes\n\nLast.\n"
    );
    let prose: (String, String, serde_json::Value) = sqlx::query_as(
        "SELECT pp.priority, pp.area, pp.sections FROM tracker.plan_prose pp JOIN tracker.documents d ON d.id = pp.document_id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        prose,
        (
            "now".into(),
            "core".into(),
            serde_json::json!([{"title": "Goal", "body": "Ship it."}, {"title": "Steps", "body": "Intro."}, {"title": "Notes", "body": "Last."}])
        )
    );
    let steps: Vec<(String, i32, Vec<String>)> =
        sqlx::query_as("SELECT step_id, position, tags FROM tracker.plan_steps ORDER BY position")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        steps,
        [
            ("2".into(), 1, vec!["core".into(), "db".into()]),
            ("1a".into(), 2, vec!["t".to_string()])
        ]
    );
    let snapshot: (i64, serde_json::Value) = sqlx::query_as("SELECT version, snapshot FROM tracker.plan_revisions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(snapshot.0, 1);
    assert_eq!(
        (snapshot.1["title"].as_str(), snapshot.1["priority"].as_str()),
        (Some("Tagged"), Some("now"))
    );
    assert_eq!(
        snapshot.1["steps"][0],
        serde_json::json!({"id": "2", "key": "SWG-1", "title": "Second", "tags": ["core", "db"], "text": "second text"})
    );
}

#[tokio::test]
async fn an_approved_structured_plan_is_refused_and_a_draft_one_syncs() {
    let f = fixture().await;
    let pool = pool().await;
    f.create(ALICE, "SWG", false).await.unwrap();
    sync(&f, ALICE, doc("SWG")).await.unwrap();
    for status in ["in progress", "done"] {
        sqlx::query("UPDATE tracker.documents SET status = $1 WHERE slug = 'a-plan'")
            .bind(status)
            .execute(&pool)
            .await
            .unwrap();
        assert_refused(
            sync(&f, ALICE, keyed("SWG", "", "", "SWG-1", "Renamed")).await,
            Status::Conflict,
            PLAN_APPROVED,
        );
        // Even a stale file is told the plan is approved.
        assert_refused(sync(&f, ALICE, doc("SWG")).await, Status::Conflict, PLAN_APPROVED);
    }
    assert_eq!(versions(&pool).await, (1, 1, 1));
    sqlx::query("UPDATE tracker.documents SET status = 'waiting for approval' WHERE slug = 'a-plan'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        sync(&f, ALICE, keyed("SWG", "", "", "SWG-1", "Renamed"))
            .await
            .unwrap()
            .version,
        2
    );
}
