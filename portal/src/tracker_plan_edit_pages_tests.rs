//! The plan page's structure and edit forms: the Steps table with order, tags and the edited badge, the Edit plan panel
//! (structured plan and write action only) and each form reaching `tracker.editPlan` at the version the page showed.

use axum::http::StatusCode;
use serde_json::{json, Map, Value};

use crate::tracker_docs_pages::tests::{body, fixture, Fixture};

/// A public project `ASH` holding the structured plan `plan-edit` (steps `1` and `2`, tags `core`, section `Why`).
fn plan(f: &Fixture) {
    let mut state = f.gateway.state.lock().unwrap();
    state.tracker.add_project("ASH", "Ashfall", true);
    state.tracker.add_structured_plan("ASH", "plan-edit");
}

fn version(f: &Fixture) -> i64 {
    f.gateway.state.lock().unwrap().tracker.documents[0].1["version"]
        .as_i64()
        .unwrap()
}

/// Posts `form` (the csrf token added) to the plan edit route of `slug`.
async fn post_to(f: &Fixture, slug: &str, form: &str) -> axum::response::Response {
    f.post(&format!("/t/ASH/docs/{slug}/plan"), &f.signed(form)).await
}

async fn post(f: &Fixture, form: &str) -> axum::response::Response {
    post_to(f, "plan-edit", form).await
}

/// The expected versions and the fields that are set of the `edit` of each `tracker.editPlan` call so far.
fn edits(f: &Fixture) -> Vec<(i64, Map<String, Value>)> {
    f.tracker_calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/documents/plan-edit"))
        .map(|c| {
            let set = c.body["edit"]
                .as_object()
                .unwrap()
                .iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            (c.body["expected_version"].as_i64().unwrap(), set)
        })
        .collect()
}

#[tokio::test]
async fn the_steps_table_shows_order_tags_the_edited_badge_and_removed_steps_last() {
    let f = fixture(false).await;
    plan(&f);
    {
        let mut state = f.gateway.state.lock().unwrap();
        for rows in state.tracker.doc_steps.values_mut() {
            rows[0]["edited_after_approval"] = json!(true);
        }
    }
    assert_eq!(
        post(&f, "expected_version=1&op=remove&step=1").await.status(),
        StatusCode::SEE_OTHER
    );
    let page = body(f.get("/t/ASH/docs/plan-edit").await).await;
    assert!(
        page.contains("<th>#</th><th>Step</th><th>Task</th><th>Tags</th>"),
        "{page}"
    );
    assert_eq!(
        page.matches("edited after approval").count(),
        1,
        "only the flagged step carries the badge: {page}"
    );
    assert!(page.contains(r#"<span class="badge plain mono">core</span>"#), "{page}");
    let second = page
        .find(r#"<td class="mono">1</td>"#)
        .expect("the plan's first remaining step has its place");
    let removed = page
        .find(r#"1 <span class="badge plain">removed</span>"#)
        .expect("the removed step is marked");
    assert!(second < removed, "removed steps come last: {page}");
}

#[tokio::test]
async fn a_closed_task_stays_when_its_step_is_removed() {
    let f = fixture(false).await;
    plan(&f);
    {
        let mut state = f.gateway.state.lock().unwrap();
        for rows in state.tracker.doc_steps.values_mut() {
            rows[0]["state"] = json!("done");
        }
        for item in state
            .tracker
            .items
            .iter_mut()
            .filter(|i| i["title"].as_str().is_some_and(|t| t.starts_with("1:")))
        {
            item["state"] = json!("done");
        }
    }
    assert_eq!(
        post(&f, "expected_version=1&op=remove&step=1").await.status(),
        StatusCode::SEE_OTHER
    );
    let page = body(f.get("/t/ASH/docs/plan-edit").await).await;
    assert!(
        page.contains(r#"<span class="badge ok">done</span>"#),
        "a done task is not made obsolete: {page}"
    );
    assert!(page.matches(">obsolete<").count() == 0, "{page}");
}

#[tokio::test]
async fn the_edit_panel_shows_only_for_a_structured_plan_and_a_writer() {
    let f = fixture(false).await;
    plan(&f);
    let page = body(f.get("/t/ASH/docs/plan-edit").await).await;
    for form in [
        "Set section",
        "Remove section",
        "Add step",
        "Set step tags",
        "Move or remove step",
    ] {
        assert!(page.contains(&format!(r#"aria-label="{form}""#)), "{form}: {page}");
    }
    assert!(page.contains(r#"name="expected_version" value="1""#), "{page}");
    assert!(
        page.contains("<option>Why</option>") && !page.contains("<option>Steps</option>"),
        "{page}"
    );
    assert!(
        page.contains(r#"<option value="">(first)</option><option>1</option><option>2</option>"#),
        "{page}"
    );

    let anonymous = body(f.get_anon("/t/ASH/docs/plan-edit").await).await;
    assert!(!anonymous.contains(r#"id="edit-plan""#), "signed out: {anonymous}");

    f.gateway.state.lock().unwrap().tracker.projects[0]["actions"] = json!(["read"]);
    let read_only = body(f.get("/t/ASH/docs/plan-edit").await).await;
    assert!(!read_only.contains(r#"id="edit-plan""#), "no write action: {read_only}");

    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state
            .tracker
            .add_document("ASH", "old-plan", "plan", "draft", "Old", "Body");
    }
    let legacy = body(f.get("/t/ASH/docs/old-plan").await).await;
    assert!(
        !legacy.contains(r#"id="edit-plan""#),
        "a plan not stored with its structure: {legacy}"
    );
}

#[tokio::test]
async fn each_form_reaches_edit_plan_with_the_fields_its_op_reads() {
    let f = fixture(false).await;
    plan(&f);
    let sent = [
        "op=section&section=Why&body=New+text.",
        "op=remove_section&section=Why",
        "op=add_step&id=3&title=Third&body=Text.&tags=a%2C+b&after=1",
        "op=tags&step=3&tags=x%2Cy",
        "op=down&step=1",
        "op=up&step=2",
        "op=remove&step=3",
    ];
    for form in sent {
        let v = version(&f);
        let response = post(&f, &format!("expected_version={v}&{form}")).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{form}");
        assert_eq!(version(&f), v + 1, "{form}: the edit changed the plan");
    }
    let expected = [
        json!({ "op": "section", "title": "Why", "body": "New text." }),
        json!({ "op": "remove_section", "title": "Why" }),
        json!({ "op": "add_step", "id": "3", "title": "Third", "body": "Text.", "tags": ["a", "b"], "after": "1" }),
        json!({ "op": "tags", "id": "3", "tags": ["x", "y"] }),
        json!({ "op": "move_step", "id": "1", "after": "3" }),
        json!({ "op": "move_step", "id": "2", "after": "3" }),
        json!({ "op": "remove_step", "id": "3" }),
    ];
    let sent_edits = edits(&f);
    assert_eq!(sent_edits.len(), expected.len());
    for (i, ((version, edit), want)) in sent_edits.iter().zip(&expected).enumerate() {
        assert_eq!(*version, i as i64 + 1, "edit {i} carries the version the page showed");
        assert_eq!(&Value::Object(edit.clone()), want, "edit {i}");
    }
}

#[tokio::test]
async fn move_up_from_first_lands_first_and_move_down_from_last_sends_nothing() {
    let f = fixture(false).await;
    plan(&f);
    assert_eq!(
        post(&f, "expected_version=1&op=up&step=1").await.status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        post(&f, "expected_version=1&op=down&step=2").await.status(),
        StatusCode::SEE_OTHER
    );
    let sent = edits(&f);
    assert_eq!(
        sent.len(),
        1,
        "a move down from the last step changes nothing and is not sent"
    );
    assert_eq!(
        Value::Object(sent[0].1.clone()),
        json!({ "op": "move_step", "id": "1" }),
        "none for first"
    );
    let unknown = post(&f, "expected_version=1&op=up&step=zz").await;
    assert_eq!(unknown.status(), StatusCode::BAD_REQUEST);
    assert_eq!(edits(&f).len(), 1);
}

#[tokio::test]
async fn a_stale_version_shows_the_conflict_banner_and_changes_nothing() {
    let f = fixture(false).await;
    plan(&f);
    let before = f.gateway.state.lock().unwrap().tracker.documents[0].1["body"].clone();
    let stale = post(&f, "expected_version=5&op=remove&step=1").await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let page = body(stale).await;
    assert!(
        page.contains(r#"class="banner err""#) && page.contains("version 1"),
        "{page}"
    );
    assert_eq!(version(&f), 1);
    assert_eq!(f.gateway.state.lock().unwrap().tracker.documents[0].1["body"], before);

    {
        let mut state = f.gateway.state.lock().unwrap();
        state
            .tracker
            .add_document("ASH", "old-plan", "plan", "draft", "Old", "Body");
    }
    let legacy = post_to(&f, "old-plan", "expected_version=1&op=remove&step=1").await;
    assert_eq!(
        legacy.status(),
        StatusCode::CONFLICT,
        "a plan not stored with its structure"
    );
}

#[tokio::test]
async fn a_form_without_a_version_or_the_csrf_token_is_refused() {
    let f = fixture(false).await;
    plan(&f);
    let no_version = post(&f, "op=remove&step=1").await;
    assert_eq!(no_version.status(), StatusCode::BAD_REQUEST);
    assert!(body(no_version).await.contains(r#"class="banner err""#));
    let no_op = post(&f, "expected_version=1").await;
    assert_eq!(
        no_op.status(),
        StatusCode::BAD_REQUEST,
        "the module refuses an edit without an op"
    );
    let unsigned = f
        .post("/t/ASH/docs/plan-edit/plan", "expected_version=1&op=remove&step=1")
        .await;
    assert_eq!(unsigned.status(), StatusCode::FORBIDDEN);
    let anonymous = f
        .post_anon("/t/ASH/docs/plan-edit/plan", "expected_version=1&op=remove&step=1")
        .await;
    assert!(anonymous.status().is_redirection(), "signed out is sent away");
    assert_eq!(edits(&f).len(), 1, "only the edit without an op reached the tracker");
    assert_eq!(version(&f), 1);
}
