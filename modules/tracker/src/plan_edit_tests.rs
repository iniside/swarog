//! The plan edit (`plan_edit.rs`, `trackerapi::User::edit_plan`) against the local Postgres: each edit kind writes
//! the next version with its `document_revisions` and `plan_revisions` rows and the stored body re-rendered; a stale
//! version, a legacy plan, removing the `Steps` section, a section that splits the plan, a render over the cap and a
//! caller without write are refused and write nothing. A step is added with a task as sync makes one, removed as sync
//! removes one and moved; an edit waits for a step text write that holds the step task.

use opsapi::{Error, Status};
use trackerapi::{Items, PlanEdit, PlanEditOp, PlanEdited, User, CLOSED_STATES, MAX_DOC_BODY_BYTES};

use crate::documents::MALFORMED_STEP_ID;
use crate::items::MAY_NOT_WRITE;
use crate::plan_edit::{EDIT_UNREADABLE, NOT_STRUCTURED, OP_REQUIRED, STEPS_SECTION_STAYS};
use crate::test_support::{assert_refused, fixture, plan_body, who, Fixture, ALICE, BOB};

const SLUG: &str = "a-plan";

/// A plan of two steps synced structured in a new project: the project id.
async fn plan(f: &Fixture, public: bool) -> String {
    let project = f.create(ALICE, "SWG", public).await.unwrap().id;
    sync_plan(
        f,
        &project,
        "",
        "",
        &[("1", "", "First", "do it"), ("2", "", "Second", "then this")],
    )
    .await;
    project
}

/// The first sync of the plan into `project` with `priority`, `area` and `steps`.
async fn sync_plan(f: &Fixture, project: &str, priority: &str, area: &str, steps: &[(&str, &str, &str, &str)]) {
    let (body, steps, sections) = plan_body("A plan", priority, area, "A marmot plan.", steps);
    let items: &dyn Items = &f.projects;
    items
        .sync_document(
            who(ALICE),
            project.into(),
            SLUG.into(),
            "plan".into(),
            "draft".into(),
            "A plan".into(),
            body,
            steps,
            0,
            String::new(),
            "m".into(),
            priority.into(),
            area.into(),
            sections,
        )
        .await
        .unwrap();
}

async fn edit_as(f: &Fixture, user: &str, project: &str, expected: i64, edit: PlanEdit) -> Result<PlanEdited, Error> {
    f.projects
        .edit_plan(
            who(user),
            project.into(),
            SLUG.into(),
            expected,
            edit,
            String::new(),
            "m".into(),
        )
        .await
}

async fn edit(f: &Fixture, project: &str, expected: i64, edit: PlanEdit) -> Result<PlanEdited, Error> {
    edit_as(f, ALICE, project, expected, edit).await
}

fn set_section(title: &str, body: &str) -> PlanEdit {
    PlanEdit {
        op: PlanEditOp::Section,
        title: Some(title.into()),
        body: Some(body.into()),
        ..Default::default()
    }
}

fn remove_section(title: &str) -> PlanEdit {
    PlanEdit {
        op: PlanEditOp::RemoveSection,
        title: Some(title.into()),
        ..Default::default()
    }
}

fn set_tags(id: &str, tags: Vec<String>) -> PlanEdit {
    PlanEdit {
        op: PlanEditOp::Tags,
        id: Some(id.into()),
        tags: Some(tags),
        ..Default::default()
    }
}

fn add_step(id: &str, title: &str, body: &str, after: Option<&str>) -> PlanEdit {
    PlanEdit {
        op: PlanEditOp::AddStep,
        id: Some(id.into()),
        title: Some(title.into()),
        body: Some(body.into()),
        tags: Some(vec!["t".into()]),
        after: after.map(Into::into),
    }
}

fn remove_step(id: &str) -> PlanEdit {
    PlanEdit {
        op: PlanEditOp::RemoveStep,
        id: Some(id.into()),
        ..Default::default()
    }
}

fn move_step(id: &str, after: Option<&str>) -> PlanEdit {
    PlanEdit {
        op: PlanEditOp::MoveStep,
        id: Some(id.into()),
        after: after.map(Into::into),
        ..Default::default()
    }
}

/// The step ids of the plan in plan order, as `getDocument` lists the steps it holds.
async fn order(f: &Fixture, project: &str) -> Vec<String> {
    let items: &dyn Items = &f.projects;
    let read = items
        .get_document(who(ALICE), project.into(), SLUG.into())
        .await
        .unwrap();
    read.steps
        .iter()
        .filter(|s| s.position.is_some())
        .map(|s| s.id.clone())
        .collect()
}

/// The title, body, state, priority, area id and version-1 history reason of the task `SWG-<n>`.
async fn task(n: i64) -> (String, String, String, Option<String>, Option<String>, String) {
    let pool = testdb::test_pool().await.expect("live Postgres required");
    sqlx::query_as(
        "SELECT i.title, i.body, i.state, i.priority, i.area_id::text, h.reason FROM tracker.items i \
         JOIN tracker.projects p ON p.id = i.project_id JOIN tracker.item_history h ON h.item_id = i.id AND h.version = 1 \
         WHERE p.key = 'SWG' AND i.n = $1",
    )
    .bind(n)
    .fetch_one(&pool)
    .await
    .unwrap()
}

/// The number of items of `project`.
async fn item_count(project: &str) -> i64 {
    let pool = testdb::test_pool().await.expect("live Postgres required");
    sqlx::query_scalar("SELECT count(*) FROM tracker.items WHERE project_id = $1::uuid")
        .bind(project)
        .fetch_one(&pool)
        .await
        .unwrap()
}

/// The stored body and version, and whether `version` has both revision rows.
async fn stored(project: &str, version: i64) -> (String, i64, bool) {
    let pool = testdb::test_pool().await.expect("live Postgres required");
    let (body, at): (String, i64) =
        sqlx::query_as("SELECT body, version::bigint FROM tracker.documents WHERE project_id = $1::uuid AND slug = $2")
            .bind(project)
            .bind(SLUG)
            .fetch_one(&pool)
            .await
            .unwrap();
    let both: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tracker.document_revisions r JOIN tracker.plan_revisions p USING (document_id, version) \
         JOIN tracker.documents d ON d.id = r.document_id WHERE d.project_id = $1::uuid AND d.slug = $2 AND r.version = $3",
    )
    .bind(project)
    .bind(SLUG)
    .bind(version)
    .fetch_one(&pool)
    .await
    .unwrap();
    (body, at, both == 1)
}

#[tokio::test]
async fn set_section_adds_then_replaces_a_section_as_the_next_version() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    let edited = edit(&f, &project, 1, set_section("Context", "Why we do it.\r\nAnd how."))
        .await
        .unwrap();
    assert_eq!(edited.version, 2);
    let (body, version, both) = stored(&project, 2).await;
    assert_eq!(version, 2);
    assert!(both);
    assert!(body.contains("Version: 2\n"), "{body}");
    assert!(body.contains("## Context\n\nWhy we do it.\nAnd how.\n"), "{body}");
    assert!(!body.contains('\r'));

    edit(&f, &project, 2, set_section("Steps", "A new intro."))
        .await
        .unwrap();
    let (body, version, both) = stored(&project, 3).await;
    assert_eq!((version, both), (3, true));
    assert!(
        body.contains("## Steps\n\nA new intro.\n") && !body.contains("A marmot plan."),
        "{body}"
    );
    let items: &dyn Items = &f.projects;
    let read = items
        .get_document(who(ALICE), project.clone(), SLUG.into())
        .await
        .unwrap()
        .document;
    assert_eq!((read.version, read.body.as_str()), (3, body.as_str()));

    // The same text again changes nothing: no version, no revision.
    let again = edit(&f, &project, 3, set_section("Steps", "A new intro."))
        .await
        .unwrap();
    assert_eq!(again.version, 3);
    assert!(!stored(&project, 4).await.2);
}

#[tokio::test]
async fn remove_section_takes_a_section_out_and_refuses_the_steps_section() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    edit(&f, &project, 1, set_section("Context", "Why.")).await.unwrap();
    let removed = edit(&f, &project, 2, remove_section("Context")).await.unwrap();
    assert_eq!(removed.version, 3);
    let (body, _, both) = stored(&project, 3).await;
    assert!(both);
    assert!(!body.contains("## Context") && body.contains("### Step 1"), "{body}");

    assert_refused(
        edit(&f, &project, 3, remove_section("Steps")).await,
        Status::Invalid,
        STEPS_SECTION_STAYS,
    );
    assert_refused(
        edit(&f, &project, 3, remove_section("Nope")).await,
        Status::Invalid,
        "edit: the plan has no section Nope",
    );
    assert_eq!(stored(&project, 3).await.1, 3);
}

#[tokio::test]
async fn set_tags_replaces_the_tags_of_a_step() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    let tags = vec!["core-implementer".to_string(), "opus".to_string()];
    let edited = edit(&f, &project, 1, set_tags("2", tags.clone())).await.unwrap();
    assert_eq!(edited.version, 2);
    let (body, _, both) = stored(&project, 2).await;
    assert!(both);
    assert!(body.contains(": Second [core-implementer, opus]\n"), "{body}");
    let items: &dyn Items = &f.projects;
    let read = items
        .get_document(who(ALICE), project.clone(), SLUG.into())
        .await
        .unwrap();
    let step = read.steps.iter().find(|s| s.id == "2").unwrap();
    assert_eq!(step.tags, tags);

    assert_refused(
        edit(&f, &project, 2, set_tags("9", tags.clone())).await,
        Status::Invalid,
        "edit: the plan has no step 9",
    );
    assert_refused(
        edit(&f, &project, 2, set_tags("02", tags)).await,
        Status::Invalid,
        MALFORMED_STEP_ID,
    );
}

#[tokio::test]
async fn a_stale_version_is_a_conflict_and_writes_nothing() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    edit(&f, &project, 1, set_section("Context", "Why.")).await.unwrap();
    assert_refused(
        edit(&f, &project, 1, set_section("Context", "Other.")).await,
        Status::Conflict,
        "expected_version: the document is at version 2",
    );
    let (body, version, _) = stored(&project, 2).await;
    assert_eq!(version, 2);
    assert!(body.contains("Why.") && !body.contains("Other."));
}

#[tokio::test]
async fn a_legacy_plan_is_a_conflict() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    let pool = testdb::test_pool().await.expect("live Postgres required");
    for sql in [
        "DELETE FROM tracker.plan_steps WHERE document_id = (SELECT id FROM tracker.documents WHERE project_id = $1::uuid AND slug = 'a-plan')",
        "DELETE FROM tracker.plan_prose WHERE document_id = (SELECT id FROM tracker.documents WHERE project_id = $1::uuid AND slug = 'a-plan')",
    ] {
        sqlx::query(sql).bind(&project).execute(&pool).await.unwrap();
    }
    assert_refused(
        edit(&f, &project, 1, set_section("Context", "Why.")).await,
        Status::Conflict,
        NOT_STRUCTURED,
    );
    assert_eq!(stored(&project, 1).await.1, 1);
}

#[tokio::test]
async fn add_step_makes_a_task_as_sync_does_and_places_the_step() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    let edited = edit(
        &f,
        &project,
        1,
        add_step("3", "Third", "do the third\r\nthing", Some("1")),
    )
    .await
    .unwrap();
    assert_eq!(edited.version, 2);
    let (body, _, both) = stored(&project, 2).await;
    assert!(both);
    assert!(body.contains("### Step 1 (SWG-1): First [t]\n\ndo it\n\n### Step 3 (SWG-3): Third [t]\n\ndo the third\nthing\n\n### Step 2"), "{body}");
    assert_eq!(order(&f, &project).await, ["1", "3", "2"]);
    let (title, text, state, priority, area, reason) = task(3).await;
    assert_eq!(
        (title.as_str(), state.as_str(), priority, area, reason.as_str()),
        ("3: Third", "open", None, None, "plan-edit")
    );
    // The task holds the raw step range, as a synced step's task does.
    assert_eq!(text, "\ndo the third\nthing\n\n");
    let pool = testdb::test_pool().await.expect("live Postgres required");
    let source: String = sqlx::query_scalar(
        "SELECT l.source FROM tracker.links l JOIN tracker.items i ON l.from_id = i.id::text \
         JOIN tracker.projects p ON p.id = i.project_id WHERE p.key = 'SWG' AND i.n = 3 AND l.kind = 'part-of'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(source, "sync");

    // No `after` is the first place.
    edit(&f, &project, 2, add_step("4", "Fourth", "x", None)).await.unwrap();
    assert_eq!(order(&f, &project).await, ["4", "1", "3", "2"]);
    assert_refused(
        edit(&f, &project, 3, add_step("5", "Fifth", "x", Some("9"))).await,
        Status::Invalid,
        "edit: the plan has no step 9",
    );
    assert_refused(
        edit(
            &f,
            &project,
            3,
            add_step("5", "Fifth", "x\n### Step 6: Sneaky [t]\n\ny", None),
        )
        .await,
        Status::Invalid,
        EDIT_UNREADABLE,
    );
    // The heading reads its title back trimmed, so this step would not read back as added.
    assert_refused(
        edit(&f, &project, 3, add_step("5", "Fifth ", "x", None)).await,
        Status::Invalid,
        EDIT_UNREADABLE,
    );
    assert_eq!((stored(&project, 3).await.1, item_count(&project).await), (3, 4));
}

#[tokio::test]
async fn add_step_refuses_a_task_title_over_the_cap() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    let max = trackerapi::MAX_TITLE_BYTES;
    let msg = format!("title: a step title is one line, with `5: ` at most {max} bytes");
    // `5: <title>` is the task title: three bytes of prefix, so MAX - 2 title bytes is one over.
    assert_refused(
        edit(&f, &project, 1, add_step("5", &"x".repeat(max - 2), "x", None)).await,
        Status::Invalid,
        &msg,
    );
    edit(&f, &project, 1, add_step("5", &"x".repeat(max - 3), "x", None))
        .await
        .unwrap();
}

#[tokio::test]
async fn add_step_refuses_a_used_or_removed_id() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    let used = |id: &str| format!("id: step {id} is or was a step of this plan; a step id is never reused");
    assert_refused(
        edit(&f, &project, 1, add_step("1", "Again", "x", None)).await,
        Status::Invalid,
        &used("1"),
    );
    edit(&f, &project, 1, remove_step("2")).await.unwrap();
    assert_refused(
        edit(&f, &project, 2, add_step("2", "Again", "x", None)).await,
        Status::Invalid,
        &used("2"),
    );
    assert_eq!((stored(&project, 2).await.1, item_count(&project).await), (2, 2));
}

#[tokio::test]
async fn add_step_takes_the_plan_priority_and_area_and_refuses_an_archived_area() {
    let f = fixture().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap().id;
    let core = f
        .projects
        .add_area(who(ALICE), project.clone(), "core".into())
        .await
        .unwrap();
    sync_plan(&f, &project, "now", "core", &[("1", "", "First", "do it")]).await;
    edit(&f, &project, 1, add_step("2", "Second", "x", Some("1")))
        .await
        .unwrap();
    let (_, _, _, priority, area, reason) = task(2).await;
    assert_eq!(
        (priority.as_deref(), area, reason.as_str()),
        (Some("now"), Some(core.id.clone()), "plan-edit")
    );

    f.projects
        .archive_area(who(ALICE), project.clone(), core.id.clone())
        .await
        .unwrap();
    let err = edit(&f, &project, 2, add_step("3", "Third", "x", None))
        .await
        .unwrap_err();
    assert_eq!(err.status, Status::Invalid, "{err:?}");
    assert!(err.msg.starts_with("area: archived; one of "), "{}", err.msg);
    assert_eq!(
        (
            stored(&project, 3).await.2,
            stored(&project, 2).await.1,
            item_count(&project).await
        ),
        (false, 2, 2)
    );
}

#[tokio::test]
async fn move_step_reorders_the_steps() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    edit(&f, &project, 1, add_step("3", "Third", "x", Some("2")))
        .await
        .unwrap();
    assert_eq!(order(&f, &project).await, ["1", "2", "3"]);
    assert_eq!(
        edit(&f, &project, 2, move_step("1", Some("3"))).await.unwrap().version,
        3
    );
    assert_eq!(order(&f, &project).await, ["2", "3", "1"]);
    let (body, _, both) = stored(&project, 3).await;
    assert!(both);
    let at = |id: &str| body.find(&format!("### Step {id} ")).unwrap();
    assert!(at("2") < at("3") && at("3") < at("1"), "{body}");
    edit(&f, &project, 3, move_step("3", None)).await.unwrap();
    assert_eq!(order(&f, &project).await, ["3", "2", "1"]);
    // The place it holds is no change.
    assert_eq!(
        edit(&f, &project, 4, move_step("2", Some("3"))).await.unwrap().version,
        4
    );
    assert_refused(
        edit(&f, &project, 4, move_step("9", None)).await,
        Status::Invalid,
        "edit: the plan has no step 9",
    );
    assert_refused(
        edit(&f, &project, 4, move_step("2", Some("9"))).await,
        Status::Invalid,
        "edit: the plan has no step 9",
    );
    assert_refused(
        edit(&f, &project, 4, move_step("2", Some("2"))).await,
        Status::Invalid,
        "after: step 2 cannot go after itself",
    );
}

#[tokio::test]
async fn remove_step_retires_an_open_task_and_keeps_a_closed_or_needs_decision_one() {
    let f = fixture().await;
    let project = f.create(ALICE, "SWG", false).await.unwrap().id;
    sync_plan(
        &f,
        &project,
        "",
        "",
        &[
            ("1", "", "First", "do it"),
            ("2", "", "Second", "then"),
            ("3", "", "Third", "last"),
            ("4", "", "Fourth", "stays"),
        ],
    )
    .await;
    let pool = testdb::test_pool().await.expect("live Postgres required");
    let closed = CLOSED_STATES[0];
    for (n, state) in [(2_i64, closed), (3, "needs-decision")] {
        sqlx::query(
            "UPDATE tracker.items SET state = $2, decision_subject = CASE WHEN $2 = 'needs-decision' THEN 'which way' END \
             WHERE project_id = $1::uuid AND n = $3",
        )
            .bind(&project)
            .bind(state)
            .bind(n)
            .execute(&pool)
            .await
            .unwrap();
    }
    for (v, id) in [(1, "1"), (2, "2"), (3, "3")] {
        edit(&f, &project, v, remove_step(id)).await.unwrap();
    }
    assert_eq!(order(&f, &project).await, ["4"]);
    let (body, version, both) = stored(&project, 4).await;
    assert_eq!((version, both), (4, true));
    assert!(
        !body.contains("### Step 1") && !body.contains("### Step 3") && body.contains("### Step 4"),
        "{body}"
    );
    assert_eq!(
        [task(1).await.2, task(2).await.2, task(3).await.2, task(4).await.2],
        ["obsolete", closed, "needs-decision", "open"]
    );
    let reasons: Vec<String> = sqlx::query_scalar(
        "SELECT h.reason FROM tracker.item_history h JOIN tracker.items i ON i.id = h.item_id \
         WHERE i.project_id = $1::uuid AND h.version > 1 ORDER BY i.n, h.version",
    )
    .bind(&project)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(reasons, ["plan-edit"]);
    assert_refused(
        edit(&f, &project, 4, remove_step("1")).await,
        Status::Invalid,
        "edit: the plan has no step 1",
    );
}

#[tokio::test]
async fn an_edit_waits_for_a_step_text_write_and_holds_the_new_text() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    let pool = testdb::test_pool().await.expect("live Postgres required");
    // A step text write in flight (as set_fields holds it, plan_step_guard.rs): the plan document row locked first, then
    // the task row locked and its text changed, uncommitted.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT d.id FROM tracker.documents d JOIN tracker.document_steps s ON s.document_id = d.id \
         JOIN tracker.items i ON i.id = s.item_id WHERE i.project_id = $1::uuid AND i.n = 1 FOR UPDATE OF d",
    )
    .bind(&project)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE tracker.items SET body = '\nthe new text\n', version = version + 1 WHERE project_id = $1::uuid AND n = 1")
        .bind(&project)
        .execute(&mut *tx)
        .await
        .unwrap();
    // The write commits after the edit has started; an edit that did not wait would compose the old text.
    let mut pending = std::pin::pin!(edit(&f, &project, 1, set_section("Context", "Why.")));
    let waiting = tokio::time::timeout(std::time::Duration::from_millis(300), pending.as_mut()).await;
    assert!(
        waiting.is_err(),
        "the edit finished while the plan was locked: {waiting:?}"
    );
    tx.commit().await.unwrap();
    let edited = pending.await;
    assert_eq!(edited.unwrap().version, 2);
    let (body, _, both) = stored(&project, 2).await;
    assert!(both);
    assert!(body.contains("the new text") && !body.contains("do it"), "{body}");
    assert_eq!(sqlx_snapshot_text(&project, 2).await, "\nthe new text\n\n");
}

#[tokio::test]
async fn a_section_that_splits_the_plan_or_renders_over_the_cap_is_refused() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    assert_refused(
        edit(&f, &project, 1, set_section("Context", "Why.\n## Sneaky\nmore")).await,
        Status::Invalid,
        EDIT_UNREADABLE,
    );
    assert_refused(
        edit(&f, &project, 1, set_section("Context", "```rust\nopen fence")).await,
        Status::Invalid,
        EDIT_UNREADABLE,
    );
    let big = "x".repeat(MAX_DOC_BODY_BYTES - 10);
    assert_refused(
        edit(&f, &project, 1, set_section("Context", &big)).await,
        Status::Invalid,
        &format!("body: the plan would render over {MAX_DOC_BODY_BYTES} bytes"),
    );
    assert_eq!(stored(&project, 1).await.1, 1);
    // A heading inside a fence is text.
    edit(&f, &project, 1, set_section("Context", "```\n## fenced\n```"))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_reader_without_write_is_refused() {
    let f = fixture().await;
    let project = plan(&f, true).await;
    assert_refused(
        edit_as(&f, BOB, &project, 1, set_section("Context", "Why.")).await,
        Status::Forbidden,
        MAY_NOT_WRITE,
    );
    assert_eq!(stored(&project, 1).await.1, 1);
}

#[tokio::test]
async fn a_missing_op_and_a_missing_or_unused_field_are_refused_by_name() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    let none = PlanEdit::default();
    assert_refused(edit(&f, &project, 1, none).await, Status::Invalid, OP_REQUIRED);
    let cases: Vec<(PlanEdit, &str)> = vec![
        (
            PlanEdit {
                op: PlanEditOp::Section,
                title: Some("Context".into()),
                ..Default::default()
            },
            "body: the section edit needs it",
        ),
        (
            PlanEdit {
                body: None,
                ..set_section("Context", "x")
            },
            "body: the section edit needs it",
        ),
        (
            PlanEdit {
                id: Some("1".into()),
                ..set_section("Context", "x")
            },
            "id: the section edit does not use it",
        ),
        (
            PlanEdit {
                op: PlanEditOp::RemoveSection,
                ..Default::default()
            },
            "title: the remove_section edit needs it",
        ),
        (
            PlanEdit {
                body: Some("x".into()),
                ..remove_section("Context")
            },
            "body: the remove_section edit does not use it",
        ),
        (
            PlanEdit {
                op: PlanEditOp::Tags,
                id: Some("1".into()),
                ..Default::default()
            },
            "tags: the tags edit needs it",
        ),
        (
            PlanEdit {
                title: Some("t".into()),
                ..set_tags("1", vec!["a".into()])
            },
            "title: the tags edit does not use it",
        ),
        (
            PlanEdit {
                op: PlanEditOp::AddStep,
                id: Some("3".into()),
                title: Some("T".into()),
                body: Some("x".into()),
                ..Default::default()
            },
            "tags: the add_step edit needs it",
        ),
        (
            PlanEdit {
                op: PlanEditOp::RemoveStep,
                id: Some("1".into()),
                tags: Some(vec![]),
                ..Default::default()
            },
            "tags: the remove_step edit does not use it",
        ),
        (
            PlanEdit {
                op: PlanEditOp::MoveStep,
                after: Some("1".into()),
                ..Default::default()
            },
            "id: the move_step edit needs it",
        ),
    ];
    for (case, message) in cases {
        assert_refused(edit(&f, &project, 1, case).await, Status::Invalid, message);
    }
    assert_eq!(stored(&project, 1).await.1, 1);
}

#[tokio::test]
async fn a_stale_edit_naming_a_removed_section_is_a_conflict_not_invalid() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    edit(&f, &project, 1, set_section("Context", "Why.")).await.unwrap();
    edit(&f, &project, 2, remove_section("Context")).await.unwrap();
    assert_refused(
        edit(&f, &project, 2, remove_section("Context")).await,
        Status::Conflict,
        "expected_version: the document is at version 3",
    );
}

#[tokio::test]
async fn the_snapshot_keeps_the_raw_step_text_as_sync_does() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    edit(&f, &project, 1, set_section("Context", "Why.")).await.unwrap();
    // The raw range after the heading, blank lines included, as a synced file's step range is.
    assert_eq!(sqlx_snapshot_text(&project, 2).await, "\ndo it\n\n");
}

/// The `text` of step 1 in the snapshot of `version`.
async fn sqlx_snapshot_text(project: &str, version: i64) -> String {
    let pool = testdb::test_pool().await.expect("live Postgres required");
    sqlx::query_scalar(
        "SELECT p.snapshot->'steps'->0->>'text' FROM tracker.plan_revisions p JOIN tracker.documents d ON d.id = p.document_id \
         WHERE d.project_id = $1::uuid AND d.slug = $2 AND p.version = $3",
    )
    .bind(project)
    .bind(SLUG)
    .bind(version)
    .fetch_one(&pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn migrate_leaves_only_the_current_edit_plan_signature() {
    let f = fixture().await;
    drop(f);
    let pool = testdb::test_pool().await.expect("live Postgres required");
    // A database migrated before the add, remove and move ops has the 13-argument overload: seed it, so migrate's
    // DROP is what removes it.
    sqlx::query(
        "CREATE FUNCTION tracker.edit_plan(uuid, bigint, text, jsonb, jsonb, jsonb, uuid, uuid, text, text[], bigint[], \
                                           boolean, uuid[]) \
         RETURNS integer LANGUAGE sql AS 'SELECT 1'",
    )
    .execute(&pool)
    .await
    .unwrap();
    crate::schema::migrate(&pool).await.unwrap();
    let (old, new): (bool, bool) = sqlx::query_as(
        "SELECT to_regprocedure('tracker.edit_plan(uuid,bigint,text,jsonb,jsonb,jsonb,uuid,uuid,text,text[],bigint[],\
                                boolean,uuid[])') IS NULL, \
                to_regprocedure('tracker.edit_plan(uuid,bigint,text,jsonb,jsonb,jsonb,jsonb,boolean,text[],uuid,uuid,text,\
                                text[],bigint[],boolean,uuid[])') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((old, new), (true, true));
    let overloads: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
         WHERE n.nspname = 'tracker' AND p.proname = 'edit_plan'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(overloads, 1);
}
