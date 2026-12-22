//! The Required checks panel of the Settings tab: saving, the refusals and a list changed since it was shown.

use std::time::Duration;

use axum::http::StatusCode;

use super::{body, fixture, location, Fixture, REPO};

impl Fixture {
    async fn save_checks(&self, contexts: &str, shown_revision: i64) -> axum::response::Response {
        self.save_checks_over("", contexts, shown_revision).await
    }

    /// Posts the box `contexts` typed over the list `shown`.
    async fn save_checks_over(&self, shown: &str, contexts: &str, shown_revision: i64) -> axum::response::Response {
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("contexts", contexts)
            .append_pair("shown", shown)
            .append_pair("shown_revision", &shown_revision.to_string())
            .finish();
        let path = format!("/r/{REPO}/required-checks");
        tokio::time::timeout(Duration::from_secs(60), self.post(&path, &self.signed(&form)))
            .await
            .expect("the form answers in time")
    }

    fn stored_checks(&self) -> (Vec<String>, i64) {
        self.gateway.state.lock().unwrap().reviews.required_checks.clone()
    }

    fn check_saves(&self) -> Vec<serde_json::Value> {
        let path = format!("/review/repositories/{REPO}/required-checks");
        let calls = self.gateway.calls().into_iter().filter(|c| c.path == path);
        calls.map(|c| c.body).collect()
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|n| n.to_string()).collect()
}

/// The Required checks panel of `page`.
fn panel(page: &str) -> &str {
    let start = page
        .find(r#"<div class="panel-title">Required checks</div>"#)
        .unwrap_or_else(|| panic!("no panel: {page}"));
    let rest = &page[start..];
    &rest[..rest.find("Danger zone").unwrap_or(rest.len())]
}

#[tokio::test]
async fn the_form_holds_the_stored_list_and_saves_one_name_per_line() {
    let f = fixture(&["read", "admin"]).await;
    f.gateway.state.lock().unwrap().reviews.required_checks = (names(&["build/win64"]), 3);
    let page = f.settings_page().await.replace("&#x2f;", "/");
    let shown = panel(&page);
    assert!(
        shown.contains("1 of 20") && shown.contains(r#"name="shown_revision" value="3""#),
        "{shown}"
    );
    assert!(shown.contains("build/win64</textarea>"), "{shown}");

    let response = f.save_checks("build/win64\r\n\r\ntests/unit\r\n", 3).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("/r/{REPO}/settings"));
    assert_eq!(f.stored_checks(), (names(&["build/win64", "tests/unit"]), 4));

    let response = f.save_checks("", 4).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(f.stored_checks(), (Vec::new(), 5), "an empty box requires none");
}

#[tokio::test]
async fn a_name_that_is_not_allowed_is_refused_with_its_line_and_nothing_is_written() {
    let f = fixture(&["read", "admin"]).await;
    let many: Vec<String> = (0..21).map(|i| format!("check-{i}")).collect();
    for (typed, reason) in [
        ("build/win64\n tests/unit", "Line 2: a name has no space at either end"),
        ("lint\nlint", "Line 2: this name is listed twice."),
        (
            many.join("\n").as_str(),
            "At most 20 checks can be required; this list has 21.",
        ),
    ] {
        let response = f.save_checks(typed, 0).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{typed}");
        let page = body(response).await.replace("&#x2f;", "/");
        let shown = panel(&page);
        assert!(shown.contains(reason), "{reason} missing: {shown}");
        assert!(shown.contains(typed), "what was typed is kept: {shown}");
    }
    assert!(f.check_saves().is_empty());
}

#[tokio::test]
async fn a_list_changed_since_it_was_shown_is_merged_with_what_was_typed() {
    let f = fixture(&["read", "admin"]).await;
    let store = |list: &[&str], revision| {
        f.gateway.state.lock().unwrap().reviews.required_checks = (names(list), revision);
    };
    store(&["build", "lint", "docs"], 1);
    let page = f.settings_page().await;
    assert!(
        panel(&page).contains("name=\"shown\" value=\"build\nlint\ndocs\""),
        "{page}"
    );

    // The user takes docs out and adds unit; somebody else takes lint out and adds e2e.
    store(&["build", "docs", "e2e"], 2);
    let response = f
        .save_checks_over("build\r\nlint\r\ndocs", "build\r\nlint\r\nunit", 1)
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let page = body(response).await;
    let shown = panel(&page);
    for text in [
        "Someone changed the required checks since you opened this page. Nothing was saved. Changed meanwhile: e2e \
         added, lint removed. The box now holds their changes and yours: check it and save again.",
        "build\nunit\ne2e</textarea>",
        r#"Stored now: <span class="mono">build</span>, <span class="mono">docs</span>, <span class="mono">e2e</span>"#,
        "name=\"shown\" value=\"build\ndocs\ne2e\"",
        r#"name="shown_revision" value="2""#,
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert_eq!(f.stored_checks().1, 2, "nothing is written");

    // A second conflict merges again.
    store(&["docs", "e2e"], 3);
    let response = f.save_checks_over("build\ndocs\ne2e", "build\nunit\ne2e", 2).await;
    let page = body(response).await;
    assert!(panel(&page).contains("\nunit\ne2e</textarea>"), "{page}");
    let response = f.save_checks_over("docs\ne2e", "unit\ne2e", 3).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(f.stored_checks(), (names(&["unit", "e2e"]), 4));
}

#[tokio::test]
async fn a_merge_never_loses_a_name_over_a_shown_list_that_is_none_and_says_when_it_holds_too_many() {
    let f = fixture(&["read", "admin"]).await;
    let stored: Vec<String> = (0..20).map(|n| format!("check-{n}")).collect();
    f.gateway.state.lock().unwrap().reviews.required_checks = (stored.clone(), 2);
    let response = f.save_checks_over(" <b>", "mine", 1).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let page = body(response).await;
    let shown = panel(&page);
    assert!(
        shown.contains(&format!("mine\n{}</textarea>", stored.join("\n"))),
        "{shown}"
    );
    assert!(
        shown.contains("That makes 21 checks, at most 20 are allowed: remove some first."),
        "{shown}"
    );
    assert!(!shown.contains("&lt;b"), "{shown}");
}

#[tokio::test]
async fn a_refused_save_keeps_the_shown_list() {
    let f = fixture(&["read", "admin"]).await;
    let response = f.save_checks_over("build\nlint", "build ", 1).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let page = body(response).await;
    assert!(panel(&page).contains("name=\"shown\" value=\"build\nlint\""), "{page}");
}

#[tokio::test]
async fn a_refused_name_keeps_the_posted_revision_so_the_next_save_meets_the_change() {
    let f = fixture(&["read", "admin"]).await;
    f.gateway.state.lock().unwrap().reviews.required_checks = (names(&["tests/integration"]), 2);
    let response = f.save_checks("build/win64 ", 1).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let page = body(response).await;
    assert!(panel(&page).contains(r#"name="shown_revision" value="1""#), "{page}");

    let response = f.save_checks("build/win64", 1).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        f.stored_checks(),
        (names(&["tests/integration"]), 2),
        "nothing is written"
    );
}

#[tokio::test]
async fn what_was_typed_survives_a_save_refused_while_the_rules_cannot_be_read() {
    let f = fixture(&["read", "admin"]).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "review is down".to_string()));
        state.reviews.checks_refusal = Some((StatusCode::SERVICE_UNAVAILABLE, "review is down"));
    }
    let response = f.save_checks("lint", 7).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let page = body(response).await;
    let shown = panel(&page);
    for text in ["lint</textarea>", r#"name="shown_revision" value="7""#] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(!shown.contains("of 20"), "the stored list was not read: {shown}");
}

#[tokio::test]
async fn a_refusal_of_review_is_a_banner_on_the_panel() {
    for (status, banner) in [
        (
            StatusCode::FORBIDDEN,
            "Only a lore admin or owner may change the required checks.",
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "Required checks are unavailable right now. Try again later.",
        ),
    ] {
        let f = fixture(&["read", "admin"]).await;
        f.gateway.state.lock().unwrap().reviews.checks_refusal = Some((status, "refused"));
        let response = f.save_checks("lint", 0).await;
        assert_eq!(response.status(), status);
        let page = body(response).await;
        assert!(panel(&page).contains(banner), "{page}");
        assert!(panel(&page).contains("lint</textarea>"), "{page}");
    }
}

#[tokio::test]
async fn a_post_without_the_csrf_token_writes_nothing() {
    let f = fixture(&["read", "admin"]).await;
    let response = f
        .post(&format!("/r/{REPO}/required-checks"), "contexts=lint&shown_revision=0")
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(f.check_saves().is_empty());
}

#[tokio::test]
async fn a_gateway_without_checks_draws_no_required_checks_panel() {
    let f = fixture(&["read", "admin"]).await;
    f.gateway.state.lock().unwrap().reviews.without_checks = true;
    let page = f.settings_page().await;
    assert!(!page.contains("Required checks"), "{page}");
    assert!(page.contains("Merge rules"), "{page}");
}
