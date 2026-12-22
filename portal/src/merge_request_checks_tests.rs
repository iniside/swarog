//! The checks of a merge request page: the panel over the head's statuses and what the merge box says of the required
//! ones, signed in. The signed-out view is in `merge_request_anonymous_tests.rs`.

use std::time::Duration;

use axum::http::StatusCode;
use serde_json::{json, Value};

use crate::fake_gateway::review::NOW;

use super::{fixture, merge_box, Fixture, REPO};

/// The longest a page may take before the test fails instead of hanging.
const WAIT: Duration = Duration::from_secs(60);

fn status(context: &str, state: &str) -> Value {
    json!({
        "context": context, "state": state, "description": format!("{context} says {state}"),
        "url": format!("https://ci.example/{state}"), "reporter_handle": "Jonas#4821", "updated_at": NOW,
    })
}

/// The fixture's own merge request over `required` checks and `statuses` at its head.
async fn checked(required: &[&str], statuses: Vec<Value>) -> Fixture {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.reviews.required_checks = (required.iter().map(|c| c.to_string()).collect(), 1);
        state
            .reviews
            .statuses
            .insert((REPO.to_string(), "a".repeat(64)), statuses);
    }
    f
}

async fn page(f: &Fixture) -> String {
    let path = f.path(&f.mine);
    let (status, body) = tokio::time::timeout(WAIT, f.page(&path))
        .await
        .expect("the page answers in time");
    assert_eq!(status, StatusCode::OK, "{body}");
    body.replace("&#x2f;", "/")
}

/// The Checks panel of `body`.
fn panel(body: &str) -> &str {
    let start = body
        .find(r#"<div class="panel" aria-label="Checks">"#)
        .unwrap_or_else(|| panic!("no checks panel: {body}"));
    let end = body.find(r#"<div class="mbox""#).expect("the box is under the panel");
    &body[start..end]
}

fn mono(name: &str) -> String {
    format!(r#"<span class="mono">{name}</span>"#)
}

#[tokio::test]
async fn every_required_check_passed_is_ready_and_says_which_passed() {
    let f = checked(
        &["build/win64", "tests/unit"],
        vec![status("build/win64", "success"), status("tests/unit", "success")],
    )
    .await;
    let body = page(&f).await;
    let panel = panel(&body);
    for text in [
        "2 passed",
        ">required</span>",
        "Passed",
        "Jonas#4821",
        "build/win64 says success",
    ] {
        assert!(panel.contains(text), "{text} missing: {panel}");
    }
    assert!(
        panel.contains(r#"href="https://ci.example/success" rel="noopener noreferrer" referrerpolicy="no-referrer""#),
        "{panel}"
    );
    let shown = merge_box(&body);
    assert!(shown.contains("Ready to merge"), "{shown}");
    let passed = format!(
        "Required checks passed: {}, {}",
        mono("build/win64"),
        mono("tests/unit")
    );
    assert!(shown.contains(&passed), "{shown}");
}

#[tokio::test]
async fn a_required_check_in_any_other_state_blocks_and_nothing_says_it_passed() {
    for (state, badge, meta, head, line, foot) in [
        (
            "failure",
            "Failed",
            "1 failed, 1 passed",
            "failed.",
            "failed",
            "Push a fix, or run the build again",
        ),
        (
            "error",
            "Error",
            "1 error, 1 passed",
            "reported an error.",
            "reported an error",
            "Run the build again. An error is not a pass.",
        ),
        (
            "pending",
            "Pending",
            "1 pending, 1 passed",
            "is pending.",
            "is pending",
            "Wait for the build to report its result.",
        ),
        (
            "",
            "Missing",
            "1 required missing, 1 passed",
            "is missing.",
            "is missing: not reported for this revision",
            "A new push has no results.",
        ),
    ] {
        let mut statuses = vec![status("tests/unit", "success")];
        if !state.is_empty() {
            statuses.push(status("build/win64", state));
        }
        let f = checked(&["build/win64", "tests/unit"], statuses).await;
        let body = page(&f).await;
        let panel = panel(&body);
        assert!(panel.contains(badge) && panel.contains(meta), "{state}: {panel}");
        let shown = merge_box(&body);
        let name = mono("build/win64");
        for text in [
            "Not ready to merge".to_string(),
            format!("Required check {name} {head}"),
            format!("Required check {name} {line}</span>"),
            format!("Required check {} passed</span>", mono("tests/unit")),
            foot.to_string(),
        ] {
            assert!(shown.contains(&text), "{state}: {text} missing: {shown}");
        }
        for text in ["Ready to merge", "checks passed", "Run with the Lore client"] {
            assert!(!shown.contains(text), "{state}: {text} shown: {shown}");
        }
    }
}

#[tokio::test]
async fn every_required_check_missing_is_one_sentence_and_the_missing_rows_say_never() {
    let f = checked(&["build/win64", "tests/unit"], Vec::new()).await;
    let body = page(&f).await;
    let panel = panel(&body);
    assert!(panel.contains("2 required missing"), "{panel}");
    assert!(
        panel.contains("No report for this revision") && panel.contains("never"),
        "{panel}"
    );
    let shown = merge_box(&body);
    let sentence = format!(
        "Required checks {} and {} are missing.",
        mono("build/win64"),
        mono("tests/unit")
    );
    assert!(shown.contains(&sentence), "{shown}");
}

#[tokio::test]
async fn an_override_lifts_the_review_and_never_a_required_check() {
    let f = checked(&["build/win64"], vec![status("build/win64", "failure")]).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        let mr = state
            .reviews
            .merge_requests
            .iter_mut()
            .find(|m| m["id"] == f.mine.as_str());
        let head = mr.expect("mine")["source_head"].clone();
        let changes =
            json!({ "user_id": super::BOB, "handle": "Bob#5678", "state": "changes_requested", "current": true });
        state.reviews.reviewers.insert(f.mine.clone(), vec![changes]);
        state.reviews.rules = Some(json!({
            "review_required": false, "round_limit": 2, "approvals_required": 1, "override_allowed": true, "revision": 1,
        }));
        state.reviews.overrides.insert(f.mine.clone(), head);
    }
    let body = page(&f).await;
    let shown = merge_box(&body);
    for text in [
        "Not ready to merge",
        "lifts the review only",
        "A repository that does not require review is held by its required checks all the same.",
        "Changes requested by Bob#5678 are overridden: verified by hand",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(!shown.contains("Ready to merge"), "{shown}");
    assert!(!shown.contains("merged despite"), "nothing was merged: {shown}");
}

#[tokio::test]
async fn a_review_that_blocks_too_still_heads_the_box_with_its_own_reason() {
    let f = checked(&["build/win64"], Vec::new()).await;
    f.gateway.state.lock().unwrap().reviews.reviewers.insert(
        f.mine.clone(),
        vec![json!({ "user_id": super::BOB, "handle": "Bob#5678", "state": "changes_requested", "current": true })],
    );
    let body = page(&f).await;
    let shown = merge_box(&body);
    assert!(shown.contains("Changes requested"), "{shown}");
    assert!(shown.contains("is missing: not reported for this revision"), "{shown}");
}

#[tokio::test]
async fn none_reported_and_none_required_shows_the_empty_panel_and_blocks_nothing() {
    let f = fixture().await;
    let body = page(&f).await;
    assert!(panel(&body).contains("none reported"), "{body}");
    assert!(panel(&body).contains("No build has reported on this head."), "{body}");
    assert!(merge_box(&body).contains("Ready to merge"), "{body}");
}

#[tokio::test]
async fn a_gateway_without_checks_draws_the_page_as_before() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().reviews.without_checks = true;
    let body = page(&f).await;
    assert!(!body.contains(r#"aria-label="Checks""#), "{body}");
    assert!(merge_box(&body).contains("Ready to merge"), "{body}");
    assert!(!merge_box(&body).contains("Required check"), "{body}");
}

#[tokio::test]
async fn hostile_text_is_escaped_and_only_http_addresses_are_links() {
    let mut hostile = status("<script>alert(1)</script>", "success");
    hostile["description"] = json!("\"><img src=x onerror=alert(2)>");
    hostile["url"] = json!("https://ci.example/\"><script>alert(3)</script>");
    let mut scheme = status("lint", "success");
    scheme["url"] = json!("javascript:alert(4)");
    let f = checked(&[], vec![hostile, scheme]).await;
    let body = page(&f).await;
    let panel = panel(&body);
    for raw in ["<script", "<img", "href=\"javascript:"] {
        assert!(!panel.contains(raw), "{raw} unescaped: {panel}");
    }
    assert!(panel.contains("&lt;script&gt;alert(1)"), "{panel}");
    assert!(
        panel.contains("javascript:alert(4)"),
        "the address is still shown as text: {panel}"
    );
    assert_eq!(panel.matches("<a ").count(), 1, "{panel}");
    assert_eq!(
        panel
            .matches(r#"rel="noopener noreferrer" referrerpolicy="no-referrer""#)
            .count(),
        1,
        "{panel}"
    );
}

#[tokio::test]
async fn a_closed_request_shows_its_statuses_and_no_required_mark() {
    let f = checked(&["build/win64"], vec![status("tests/unit", "success")]).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        let mr = state
            .reviews
            .merge_requests
            .iter_mut()
            .find(|m| m["id"] == f.mine.as_str());
        mr.expect("mine")["state"] = json!("closed");
    }
    let body = page(&f).await;
    let panel = panel(&body);
    assert!(panel.contains("1 passed"), "{panel}");
    assert!(!panel.contains("required"), "{panel}");
}
