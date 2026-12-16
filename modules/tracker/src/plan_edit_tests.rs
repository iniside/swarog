//! The plan edit (`plan_edit.rs`, `trackerapi::User::edit_plan`) against the local Postgres: each edit kind writes
//! the next version with its `document_revisions` and `plan_revisions` rows and the stored body re-rendered; a stale
//! version, a legacy plan, removing the `Steps` section, a step edit, a section that splits the plan, a render over the
//! cap and a caller without write are refused and write nothing.

use opsapi::{Error, Status};
use trackerapi::{Items, PlanEdit, PlanEditOp, PlanEdited, User, MAX_DOC_BODY_BYTES};

use crate::documents::MALFORMED_STEP_ID;
use crate::items::MAY_NOT_WRITE;
use crate::plan_edit::{EDIT_UNREADABLE, NOT_STRUCTURED, OP_REQUIRED, STEPS_SECTION_STAYS, STEP_EDITS_NOT_YET};
use crate::test_support::{assert_refused, fixture, plan_body, who, Fixture, ALICE, BOB};

const SLUG: &str = "a-plan";

/// A plan of two steps synced structured in a new project: the project id.
async fn plan(f: &Fixture, public: bool) -> String {
    let project = f.create(ALICE, "SWG", public).await.unwrap().id;
    let (body, steps, sections) = plan_body("A plan", "", "", "A marmot plan.", &[("1", "", "First", "do it"), ("2", "", "Second", "then this")]);
    let items: &dyn Items = &f.projects;
    items
        .sync_document(who(ALICE), project.clone(), SLUG.into(), "plan".into(), "draft".into(), "A plan".into(), body, steps, 0, String::new(), "m".into(), String::new(), String::new(), sections)
        .await
        .unwrap();
    project
}

async fn edit_as(f: &Fixture, user: &str, project: &str, expected: i64, edit: PlanEdit) -> Result<PlanEdited, Error> {
    f.projects.edit_plan(who(user), project.into(), SLUG.into(), expected, edit, String::new(), "m".into()).await
}

async fn edit(f: &Fixture, project: &str, expected: i64, edit: PlanEdit) -> Result<PlanEdited, Error> {
    edit_as(f, ALICE, project, expected, edit).await
}

fn set_section(title: &str, body: &str) -> PlanEdit {
    PlanEdit { op: PlanEditOp::Section, title: Some(title.into()), body: Some(body.into()), ..Default::default() }
}

fn remove_section(title: &str) -> PlanEdit {
    PlanEdit { op: PlanEditOp::RemoveSection, title: Some(title.into()), ..Default::default() }
}

fn set_tags(id: &str, tags: Vec<String>) -> PlanEdit {
    PlanEdit { op: PlanEditOp::Tags, id: Some(id.into()), tags: Some(tags), ..Default::default() }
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
    let edited = edit(&f, &project, 1, set_section("Context", "Why we do it.\r\nAnd how.")).await.unwrap();
    assert_eq!(edited.version, 2);
    let (body, version, both) = stored(&project, 2).await;
    assert_eq!(version, 2);
    assert!(both);
    assert!(body.contains("Version: 2\n"), "{body}");
    assert!(body.contains("## Context\n\nWhy we do it.\nAnd how.\n"), "{body}");
    assert!(!body.contains('\r'));

    edit(&f, &project, 2, set_section("Steps", "A new intro.")).await.unwrap();
    let (body, version, both) = stored(&project, 3).await;
    assert_eq!((version, both), (3, true));
    assert!(body.contains("## Steps\n\nA new intro.\n") && !body.contains("A marmot plan."), "{body}");
    let items: &dyn Items = &f.projects;
    let read = items.get_document(who(ALICE), project.clone(), SLUG.into()).await.unwrap().document;
    assert_eq!((read.version, read.body.as_str()), (3, body.as_str()));

    // The same text again changes nothing: no version, no revision.
    let again = edit(&f, &project, 3, set_section("Steps", "A new intro.")).await.unwrap();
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

    assert_refused(edit(&f, &project, 3, remove_section("Steps")).await, Status::Invalid, STEPS_SECTION_STAYS);
    assert_refused(edit(&f, &project, 3, remove_section("Nope")).await, Status::Invalid, "edit: the plan has no section Nope");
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
    let read = items.get_document(who(ALICE), project.clone(), SLUG.into()).await.unwrap();
    let step = read.steps.iter().find(|s| s.id == "2").unwrap();
    assert_eq!(step.tags, tags);

    assert_refused(edit(&f, &project, 2, set_tags("9", tags.clone())).await, Status::Invalid, "edit: the plan has no step 9");
    assert_refused(edit(&f, &project, 2, set_tags("02", tags)).await, Status::Invalid, MALFORMED_STEP_ID);
}

#[tokio::test]
async fn a_stale_version_is_a_conflict_and_writes_nothing() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    edit(&f, &project, 1, set_section("Context", "Why.")).await.unwrap();
    assert_refused(edit(&f, &project, 1, set_section("Context", "Other.")).await, Status::Conflict, "expected_version: the document is at version 2");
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
    assert_refused(edit(&f, &project, 1, set_section("Context", "Why.")).await, Status::Conflict, NOT_STRUCTURED);
    assert_eq!(stored(&project, 1).await.1, 1);
}

#[tokio::test]
async fn step_edits_are_not_available_yet() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    for step_edit in [
        PlanEdit { op: PlanEditOp::AddStep, id: Some("3".into()), title: Some("Third".into()), body: Some("x".into()), tags: Some(vec!["t".into()]), ..Default::default() },
        PlanEdit { op: PlanEditOp::RemoveStep, id: Some("1".into()), ..Default::default() },
        PlanEdit { op: PlanEditOp::MoveStep, id: Some("1".into()), after: Some("2".into()), ..Default::default() },
    ] {
        assert_refused(edit(&f, &project, 1, step_edit).await, Status::Invalid, STEP_EDITS_NOT_YET);
    }
}

#[tokio::test]
async fn a_section_that_splits_the_plan_or_renders_over_the_cap_is_refused() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    assert_refused(edit(&f, &project, 1, set_section("Context", "Why.\n## Sneaky\nmore")).await, Status::Invalid, EDIT_UNREADABLE);
    assert_refused(edit(&f, &project, 1, set_section("Context", "```rust\nopen fence")).await, Status::Invalid, EDIT_UNREADABLE);
    let big = "x".repeat(MAX_DOC_BODY_BYTES - 10);
    assert_refused(
        edit(&f, &project, 1, set_section("Context", &big)).await,
        Status::Invalid,
        &format!("body: the plan would render over {MAX_DOC_BODY_BYTES} bytes"),
    );
    assert_eq!(stored(&project, 1).await.1, 1);
    // A heading inside a fence is text.
    edit(&f, &project, 1, set_section("Context", "```\n## fenced\n```")).await.unwrap();
}

#[tokio::test]
async fn a_reader_without_write_is_refused() {
    let f = fixture().await;
    let project = plan(&f, true).await;
    assert_refused(edit_as(&f, BOB, &project, 1, set_section("Context", "Why.")).await, Status::Forbidden, MAY_NOT_WRITE);
    assert_eq!(stored(&project, 1).await.1, 1);
}

#[tokio::test]
async fn a_missing_op_and_a_missing_or_unused_field_are_refused_by_name() {
    let f = fixture().await;
    let project = plan(&f, false).await;
    let none = PlanEdit::default();
    assert_refused(edit(&f, &project, 1, none).await, Status::Invalid, OP_REQUIRED);
    let cases: Vec<(PlanEdit, &str)> = vec![
        (PlanEdit { op: PlanEditOp::Section, title: Some("Context".into()), ..Default::default() }, "body: the section edit needs it"),
        (PlanEdit { body: None, ..set_section("Context", "x") }, "body: the section edit needs it"),
        (PlanEdit { id: Some("1".into()), ..set_section("Context", "x") }, "id: the section edit does not use it"),
        (PlanEdit { op: PlanEditOp::RemoveSection, ..Default::default() }, "title: the remove_section edit needs it"),
        (PlanEdit { body: Some("x".into()), ..remove_section("Context") }, "body: the remove_section edit does not use it"),
        (PlanEdit { op: PlanEditOp::Tags, id: Some("1".into()), ..Default::default() }, "tags: the tags edit needs it"),
        (PlanEdit { title: Some("t".into()), ..set_tags("1", vec!["a".into()]) }, "title: the tags edit does not use it"),
        (PlanEdit { op: PlanEditOp::AddStep, id: Some("3".into()), title: Some("T".into()), body: Some("x".into()), ..Default::default() }, "tags: the add_step edit needs it"),
        (PlanEdit { op: PlanEditOp::RemoveStep, id: Some("1".into()), tags: Some(vec![]), ..Default::default() }, "tags: the remove_step edit does not use it"),
        (PlanEdit { op: PlanEditOp::MoveStep, after: Some("1".into()), ..Default::default() }, "id: the move_step edit needs it"),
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
    assert_refused(edit(&f, &project, 2, remove_section("Context")).await, Status::Conflict, "expected_version: the document is at version 3");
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
