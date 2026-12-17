//! The `set_fields` guards for the task of a step of a structured plan (`plan_step_guard.rs`) against the local
//! Postgres: a text that pushes the composed plan over `MAX_DOC_BODY_BYTES`, or makes it read back as another plan (a `##` or
//! `###` heading outside a fence, an open fence, a `#` title line, a newline in the title), is refused on a step task; the same text is accepted on an ordinary item and on the task of a legacy plan; two
//! concurrent edits cannot pass the cap together.

use opsapi::{Error, Status};
use trackerapi::{Item, Items, MAX_DOC_BODY_BYTES};

use crate::test_support::{assert_refused, fixture, new_item, plan_body, who, Fixture, ALICE};

const STEPS: usize = 10;
/// The text of the first eight tasks: eight of them fit the cap with room left for one more of 30000 bytes.
const FILL: usize = 60_000;

fn too_big() -> String {
    format!("body: the plan would render over {MAX_DOC_BODY_BYTES} bytes")
}

fn splits() -> &'static str {
    "body: the text or title of a plan step must not change how the plan reads back (a heading, an open code fence or a newline in the title)"
}

/// `key`'s text set to `text` at the version it is at.
async fn set_text(f: &Fixture, key: &str, text: &str) -> Result<Item, Error> {
    let items: &dyn Items = &f.projects;
    let version = items.get_item(who(ALICE), key.into()).await.unwrap().item.version;
    let none = String::new;
    items
        .set_fields(
            who(ALICE),
            key.into(),
            version,
            none(),
            text.into(),
            none(),
            none(),
            Vec::new(),
            none(),
            none(),
            none(),
            Vec::new(),
            none(),
            none(),
        )
        .await
}

/// A plan of ten steps synced structured in a new project: its id and the task keys in order.
async fn plan(f: &Fixture) -> (String, Vec<String>) {
    let project = f.create(ALICE, "SWG", false).await.unwrap().id;
    let ids: Vec<String> = (1..=STEPS).map(|n| n.to_string()).collect();
    let titles: Vec<String> = ids.iter().map(|id| format!("Step {id}")).collect();
    let steps: Vec<(&str, &str, &str, &str)> = ids
        .iter()
        .zip(&titles)
        .map(|(id, title)| (id.as_str(), "", title.as_str(), "do it"))
        .collect();
    let (body, steps, sections) = plan_body("A plan", "", "", "A marmot plan.", &steps);
    let items: &dyn Items = &f.projects;
    let synced = items
        .sync_document(
            who(ALICE),
            project.clone(),
            "a-plan".into(),
            "plan".into(),
            "draft".into(),
            "A plan".into(),
            body,
            steps,
            0,
            String::new(),
            "m".into(),
            String::new(),
            String::new(),
            sections,
        )
        .await
        .unwrap();
    (project, synced.steps.into_iter().map(|s| s.key).collect())
}

async fn composed_len(f: &Fixture, project: &str) -> usize {
    let items: &dyn Items = &f.projects;
    items
        .get_document(who(ALICE), project.into(), "a-plan".into())
        .await
        .unwrap()
        .document
        .body
        .len()
}

#[tokio::test]
async fn a_heading_outside_a_fence_is_refused_on_a_step_task_and_accepted_on_an_ordinary_item() {
    let f = fixture().await;
    let (project, keys) = plan(&f).await;
    assert_refused(
        set_text(&f, &keys[0], "intro\n## Sneaky\nmore").await,
        Status::Invalid,
        splits(),
    );
    assert_refused(set_text(&f, &keys[0], "### Sneaky").await, Status::Invalid, splits());
    let items: &dyn Items = &f.projects;
    assert_eq!(
        items.get_item(who(ALICE), keys[0].clone()).await.unwrap().item.body,
        "do it"
    );

    // Inside a fence, and a level the plan does not use, are text.
    let fenced = set_text(&f, &keys[0], "```\n## fenced\n```\n#### deep").await.unwrap();
    assert!(fenced.body.contains("## fenced"));

    let ordinary = f.create_item(ALICE, new_item(&project, "ordinary")).await.unwrap();
    let written = set_text(&f, &ordinary.key, "intro\n## Sneaky\n### More").await.unwrap();
    assert_eq!(written.body, "intro\n## Sneaky\n### More");
}

/// `key`'s title set to `title`.
async fn set_title(f: &Fixture, key: &str, title: &str) -> Result<Item, Error> {
    let items: &dyn Items = &f.projects;
    let version = items.get_item(who(ALICE), key.into()).await.unwrap().item.version;
    let none = String::new;
    items
        .set_fields(
            who(ALICE),
            key.into(),
            version,
            title.into(),
            none(),
            none(),
            none(),
            Vec::new(),
            none(),
            none(),
            none(),
            Vec::new(),
            none(),
            none(),
        )
        .await
}

#[tokio::test]
async fn a_text_or_title_that_makes_the_plan_read_back_differently_is_refused() {
    let f = fixture().await;
    let (_, keys) = plan(&f).await;
    // An open fence swallows the later steps; a later step's fence would close it and merge the steps.
    assert_refused(
        set_text(&f, &keys[2], "```rust\nfn x() {}").await,
        Status::Invalid,
        splits(),
    );
    set_text(&f, &keys[4], "```\nx\n```").await.unwrap();
    assert_refused(
        set_text(&f, &keys[2], "```rust\nfn x() {}").await,
        Status::Invalid,
        splits(),
    );
    assert_refused(
        set_text(&f, &keys[0], "text\n# Second title").await,
        Status::Invalid,
        splits(),
    );
    assert_refused(set_title(&f, &keys[0], "T\n## Evil").await, Status::Invalid, splits());
    let items: &dyn Items = &f.projects;
    assert_eq!(
        items.get_item(who(ALICE), keys[2].clone()).await.unwrap().item.body,
        "do it"
    );
}

#[tokio::test]
async fn a_crlf_text_is_stored_with_lf_lines() {
    let f = fixture().await;
    let (_, keys) = plan(&f).await;
    let written = set_text(&f, &keys[0], "line one\r\nline two\r\n\r\nline three")
        .await
        .unwrap();
    assert_eq!(written.body, "line one\nline two\n\nline three");
}

#[tokio::test]
async fn a_text_that_pushes_the_composed_plan_over_the_cap_is_refused_on_a_step_task() {
    let f = fixture().await;
    let (project, keys) = plan(&f).await;
    for key in &keys[..8] {
        set_text(&f, key, &"x".repeat(FILL)).await.unwrap();
    }
    let before = composed_len(&f, &project).await;
    assert!(
        before < MAX_DOC_BODY_BYTES && MAX_DOC_BODY_BYTES - before > 40_000,
        "{before}"
    );

    assert_refused(
        set_text(&f, &keys[8], &"y".repeat(50_000)).await,
        Status::Invalid,
        &too_big(),
    );
    let items: &dyn Items = &f.projects;
    assert_eq!(
        items.get_item(who(ALICE), keys[8].clone()).await.unwrap().item.body,
        "do it"
    );
    assert_eq!(composed_len(&f, &project).await, before);

    set_text(&f, &keys[8], &"y".repeat(30_000)).await.unwrap();
    assert!(composed_len(&f, &project).await <= MAX_DOC_BODY_BYTES);

    // The same text on an ordinary item is only held to the item's own cap.
    let ordinary = f.create_item(ALICE, new_item(&project, "ordinary")).await.unwrap();
    set_text(&f, &ordinary.key, &"y".repeat(50_000)).await.unwrap();
}

#[tokio::test]
async fn two_concurrent_edits_cannot_pass_the_cap_together() {
    let f = fixture().await;
    let (project, keys) = plan(&f).await;
    for key in &keys[..8] {
        set_text(&f, key, &"x".repeat(FILL)).await.unwrap();
    }
    let text = "z".repeat(30_000);
    let (a, b) = tokio::join!(set_text(&f, &keys[8], &text), set_text(&f, &keys[9], &text));
    let (ok, refused): (Vec<_>, Vec<_>) = [a, b].into_iter().partition(|r| r.is_ok());
    assert_eq!((ok.len(), refused.len()), (1, 1), "{ok:?} {refused:?}");
    assert_refused(refused.into_iter().next().unwrap(), Status::Invalid, &too_big());
    assert!(composed_len(&f, &project).await <= MAX_DOC_BODY_BYTES);
}

#[tokio::test]
async fn the_task_of_a_legacy_plan_is_not_checked() {
    let f = fixture().await;
    let (project, keys) = plan(&f).await;
    let pool = testdb::test_pool().await.expect("live Postgres required");
    for sql in [
        "DELETE FROM tracker.plan_steps WHERE document_id = (SELECT id FROM tracker.documents WHERE project_id = $1::uuid AND slug = 'a-plan')",
        "DELETE FROM tracker.plan_prose WHERE document_id = (SELECT id FROM tracker.documents WHERE project_id = $1::uuid AND slug = 'a-plan')",
    ] {
        sqlx::query(sql).bind(&project).execute(&pool).await.unwrap();
    }
    let written = set_text(&f, &keys[0], "intro\n## Sneaky\n### More").await.unwrap();
    assert_eq!(written.body, "intro\n## Sneaky\n### More");
    for key in &keys[..9] {
        set_text(&f, key, &"x".repeat(FILL)).await.unwrap();
    }
}
