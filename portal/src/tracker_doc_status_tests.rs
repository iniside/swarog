//! Approval is the project admin's: the document page's status control for a writer and for an admin, and the fake
//! gateway refusing a writer-only project's move as `modules/tracker` does.

use axum::http::StatusCode;
use serde_json::json;

use super::{body, fixture, Fixture};

const WRITER_ACTIONS: [&str; 3] = ["read", "write", "decide"];

/// A public project `ASH` holding `fog-plan` at `status`; the caller holds every action, or only a writer's.
fn project(f: &Fixture, status: &str, writer_only: bool) {
    let mut state = f.gateway.state.lock().unwrap();
    state.tracker.add_project("ASH", "Ashfall", true);
    if writer_only {
        state.tracker.projects[0]["actions"] = json!(WRITER_ACTIONS);
    }
    state
        .tracker
        .add_document("ASH", "fog-plan", "plan", status, "Fog plan", "Body");
}

async fn post(f: &Fixture, from: &str, to: &str) -> axum::response::Response {
    let form = f.signed(&format!(
        "from_status={}&status={}",
        from.replace(' ', "+"),
        to.replace(' ', "+")
    ));
    f.post("/t/ASH/docs/fog-plan/status", &form).await
}

fn stored_status(f: &Fixture) -> String {
    let state = f.gateway.state.lock().unwrap();
    state.tracker.documents[0].1["status"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_writer_is_offered_no_move_to_in_progress_and_no_form_on_an_in_progress_or_done_plan() {
    let f = fixture(false).await;
    project(&f, "draft", true);
    let page = body(f.get("/t/ASH/docs/fog-plan").await).await;
    assert!(page.contains(r#"aria-label="Set status""#), "{page}");
    assert!(page.contains("<option selected>draft</option>"), "{page}");
    assert!(
        page.contains("<option>waiting for approval</option>") && page.contains("<option>done</option>"),
        "{page}"
    );
    assert!(
        !page.contains("<option>in progress</option>"),
        "a writer is not offered in progress: {page}"
    );

    for status in ["in progress", "done"] {
        let f = fixture(false).await;
        project(&f, status, true);
        let page = body(f.get("/t/ASH/docs/fog-plan").await).await;
        assert!(
            !page.contains(r#"aria-label="Set status""#),
            "{status}: a writer sees no status form: {page}"
        );
        assert!(
            page.contains(r##"href="#decide""##),
            "{status}: the decision control stays: {page}"
        );
    }
}

#[tokio::test]
async fn an_admin_is_offered_every_status_on_every_plan() {
    for status in ["draft", "in progress", "done"] {
        let f = fixture(false).await;
        project(&f, status, false);
        let page = body(f.get("/t/ASH/docs/fog-plan").await).await;
        assert!(page.contains(r#"aria-label="Set status""#), "{status}: {page}");
        for option in ["draft", "waiting for approval", "in progress", "done"] {
            assert!(
                page.contains(&format!(">{option}</option>")),
                "{status}: {option}: {page}"
            );
        }
    }
}

#[tokio::test]
async fn the_fake_refuses_a_writer_the_moves_the_module_refuses_and_allows_the_rest() {
    let f = fixture(false).await;
    project(&f, "draft", true);
    // Refused moves leave the stored status alone, whatever the page then shows.
    let refused = post(&f, "draft", "in progress").await;
    assert_ne!(
        refused.status(),
        StatusCode::SEE_OTHER,
        "a writer's move to in progress is refused"
    );
    assert_eq!(stored_status(&f), "draft");
    let calls: Vec<_> = f
        .tracker_calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/documents/status"))
        .collect();
    assert_eq!(
        calls.len(),
        1,
        "the portal sent the move and the fake refused it: {calls:?}"
    );

    assert_eq!(
        post(&f, "draft", "waiting for approval").await.status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(stored_status(&f), "waiting for approval");

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.documents[0].1["status"] = json!("done");
    }
    let out_of_done = post(&f, "done", "draft").await;
    assert_ne!(
        out_of_done.status(),
        StatusCode::SEE_OTHER,
        "a writer's move out of done is refused"
    );
    assert_eq!(stored_status(&f), "done");
}
