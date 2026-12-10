//! The new merge request form end to end over the fake gateway: the form prefilled from the query, an open that
//! redirects to the new merge request's page, a Conflict that links the open ones, an unknown reviewer's banner over
//! the values sent, a form without the CSRF token and a repository the user cannot read.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};

use crate::merge_request_pages::tests::{encoded, escaped, fixture, Fixture, OTHER, REPO};

impl Fixture {
    /// Posts `form` with the session's CSRF token to the new merge request form of `REPO`.
    async fn create(&self, form: &str) -> (StatusCode, Option<String>, String) {
        let request = Request::post(format!("/r/{REPO}/mr/new")).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.respond(request, Body::from(format!("csrf={}&{form}", self.session.csrf))).await
    }

    /// The bodies of the review.create calls.
    fn creates(&self) -> Vec<Value> {
        self.gateway.calls().into_iter().filter(|c| c.path == "/review/merge-requests").map(|c| c.body).collect()
    }
}

#[tokio::test]
async fn the_form_is_prefilled_from_the_query_and_defaults_base_to_the_default_branch() {
    let f = fixture().await;
    let (status, body) = f.page(&format!("/r/{REPO}/mr/new?head={}", encoded("feature/x"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&format!(r#"name="head" aria-label="Source branch" value="{}""#, escaped("feature/x"))), "{body}");
    assert!(body.contains(r#"name="base" aria-label="Target branch" value="main""#), "{body}");
    assert!(body.contains(&format!(r#"value="{}""#, f.session.csrf)), "{body}");
    let (status, body) = f.page(&format!("/r/{REPO}/mr/new?base=dev&head=topic")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#"value="dev""#) && body.contains(r#"value="topic""#), "{body}");
}

#[tokio::test]
async fn a_repository_the_user_cannot_read_is_not_found() {
    let f = fixture().await;
    let (status, _) = f.page(&format!("/r/{OTHER}/mr/new?head=topic")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_open_redirects_to_the_new_merge_request() {
    let f = fixture().await;
    let form = format!(
        "base=main&head={}&title=New+work&description=Why&draft=1&labels={}&reviewers={}",
        encoded("feature/new"),
        encoded("art, ui  code"),
        encoded(" Bob#5678 ,"),
    );
    let (status, location, body) = f.create(&form).await;
    assert_eq!((status, body.as_str()), (StatusCode::SEE_OTHER, ""));
    let creates = f.creates();
    assert_eq!(creates.len(), 1, "one review.create");
    assert_eq!(creates[0]["source_branch"], "feature/new");
    assert_eq!(creates[0]["target_branch"], "main");
    assert_eq!(creates[0]["repository"], REPO);
    assert_eq!(creates[0]["draft"], 1);
    assert_eq!(creates[0]["labels"], json!(["art", "ui", "code"]));
    assert_eq!(creates[0]["reviewers"], json!(["Bob#5678"]));
    let state = f.gateway.state.lock().unwrap();
    let created = state.reviews.merge_requests.iter().find(|m| m["source_branch"] == "feature/new").unwrap();
    assert_eq!(location.as_deref(), Some(format!("/r/{REPO}/mr/{}", created["id"].as_str().unwrap()).as_str()));
}

#[tokio::test]
async fn a_conflict_links_the_open_merge_requests_over_the_values_sent() {
    let f = fixture().await;
    let form = format!("base=main&head={}&title=Again&labels=art", encoded("feature/mine"));
    let (status, location, body) = f.create(&form).await;
    assert_eq!((status, location), (StatusCode::CONFLICT, None), "{body}");
    assert!(body.contains("An open merge request already exists"), "{body}");
    assert!(body.contains(&format!(r#"<a href="{}">See the open merge requests</a>"#, escaped(&format!("/r/{REPO}/merge-requests")))), "{body}");
    assert!(body.contains(r#"value="Again""#) && body.contains(r#"value="art""#), "{body}");
    assert_eq!(f.creates().len(), 1, "a refusal is never sent again");
}

#[tokio::test]
async fn an_unknown_reviewer_is_a_banner_over_the_values_sent() {
    let f = fixture().await;
    let form = format!("base=main&head={}&title=Kept+title&description=Kept+text&draft=1&reviewers={}", encoded("feature/new"), encoded("Nobody#0000"));
    let (status, location, body) = f.create(&form).await;
    assert_eq!((status, location), (StatusCode::BAD_REQUEST, None), "{body}");
    assert!(body.contains("No player with that reviewer handle."), "{body}");
    assert!(!body.contains("See the open merge requests"), "{body}");
    assert!(body.contains(r#"value="Kept title""#) && body.contains(">Kept text</textarea>"), "{body}");
    assert!(body.contains(r#"value="Nobody#0000""#) && body.contains(r#"value="1" checked"#), "{body}");
    assert!(body.contains(&format!(r#"value="{}""#, escaped("feature/new"))), "{body}");
}

#[tokio::test]
async fn a_form_without_the_csrf_token_is_refused_with_no_call() {
    let f = fixture().await;
    let (status, _) = f.post_raw(&format!("/r/{REPO}/mr/new"), "base=main&head=topic&title=T").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(f.creates().is_empty(), "no review.create");
}
