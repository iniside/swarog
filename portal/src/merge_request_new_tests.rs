//! The new merge request form end to end over the fake gateway: the form prefilled from the query, an open that
//! redirects to the new merge request's page, a Conflict that links the open ones, an unknown reviewer's banner over
//! the values sent, branch names sent as ids (from the listing, or one read by name past a cut one), an unknown branch's
//! banner, a form without the CSRF token and a repository the user cannot read.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use lore_wire::lore::model::v1::Branch;
use serde_json::{json, Value};

use crate::lore::LISTING_CAP;
use crate::merge_request_pages::tests::{branch_hex, branch_id, encoded, escaped, fixture, Fixture, OTHER, REPO};

impl Fixture {
    /// Posts `form` with the session's CSRF token to the new merge request form of `REPO`.
    async fn create(&self, form: &str) -> (StatusCode, Option<String>, String) {
        let request = Request::post(format!("/r/{REPO}/mr/new")).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.respond(request, Body::from(format!("csrf={}&{form}", self.session.csrf))).await
    }

    /// Adds branch `name` to the fake loreserver.
    fn branch(&self, name: &str) {
        let branch = Branch { id: branch_id(name), name: name.to_string(), ..Default::default() };
        self.lore.state.lock().unwrap().branches.push(branch);
    }

    /// The fake loreserver's `BranchGet` calls.
    fn branch_gets(&self) -> usize {
        self.lore.seen().iter().filter(|seen| seen.method == "BranchGet").count()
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
    assert!(body.contains(&format!(r#"name="head" list="branch-names" aria-label="Source branch" value="{}""#, escaped("feature/x"))), "{body}");
    assert!(body.contains(r#"name="base" list="branch-names" aria-label="Target branch" value="main""#), "{body}");
    assert!(body.contains(&format!(r#"value="{}""#, f.session.csrf)), "{body}");
    let (status, body) = f.page(&format!("/r/{REPO}/mr/new?base=dev&head=topic")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#"value="dev""#) && body.contains(r#"value="topic""#), "{body}");
}

#[tokio::test]
async fn the_branch_inputs_suggest_every_listed_branch_name() {
    let f = fixture().await;
    f.branch("feature/<fog>");
    let (status, body) = f.page(&format!("/r/{REPO}/mr/new")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let datalist = body.split(r#"<datalist id="branch-names">"#).nth(1).and_then(|rest| rest.split("</datalist>").next());
    let datalist = datalist.unwrap_or_else(|| panic!("no datalist: {body}"));
    assert!(datalist.starts_with(r#"<option value="main">"#), "{datalist}");
    assert!(datalist.contains(r#"<option value="feature&#x2f;&lt;fog&gt;">"#), "{datalist}");
    assert_eq!(datalist.matches(r#"<option value="main">"#).count(), 1, "{datalist}");
}

#[tokio::test]
async fn a_repository_the_user_cannot_read_is_not_found() {
    let f = fixture().await;
    let (status, _) = f.page(&format!("/r/{OTHER}/mr/new?head=topic")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_open_sends_the_branch_ids_and_redirects_to_the_new_merge_request() {
    let f = fixture().await;
    f.branch("feature/new");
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
    assert_eq!(creates[0]["source_branch"], branch_hex("feature/new"));
    assert_eq!(creates[0]["target_branch"], branch_hex("main"));
    assert_eq!(creates[0]["repository"], REPO);
    assert_eq!(creates[0]["draft"], 1);
    assert_eq!(creates[0]["labels"], json!(["art", "ui  code"]), "only a comma separates");
    assert_eq!(creates[0]["reviewers"], json!(["Bob#5678"]));
    let state = f.gateway.state.lock().unwrap();
    let created = state.reviews.merge_requests.iter().find(|m| m["source_branch"] == branch_hex("feature/new").as_str()).unwrap();
    assert_eq!(location.as_deref(), Some(format!("/r/{REPO}/mr/{}", created["id"].as_str().unwrap()).as_str()));
    drop(state);
    assert_eq!(f.branch_gets(), 1, "the default branch only: both names come from the listing");
}

#[tokio::test]
async fn a_name_past_a_cut_listing_is_read_by_name_once() {
    let f = fixture().await;
    for i in 0..LISTING_CAP {
        f.branch(&format!("filler/{i}"));
    }
    f.branch("feature/late");
    let (status, _, body) = f.create(&format!("base=main&head={}&title=Late", encoded("feature/late"))).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(f.creates()[0]["source_branch"], branch_hex("feature/late"));
    assert_eq!(f.branch_gets(), 2, "the default branch, then the one name the cut listing lacks");
}

#[tokio::test]
async fn an_unknown_branch_is_a_banner_over_the_values_sent_with_no_call() {
    let f = fixture().await;
    let (status, location, body) = f.create(&format!("base=main&head={}&title=Kept+title", encoded("feature/gone"))).await;
    assert_eq!((status, location), (StatusCode::BAD_REQUEST, None), "{body}");
    assert!(body.contains(&format!("There is no branch named &quot;{}&quot;.", escaped("feature/gone"))), "{body}");
    assert!(body.contains(r#"value="Kept title""#), "{body}");
    assert!(f.creates().is_empty(), "no review.create");
}

#[tokio::test]
async fn a_post_to_a_repository_the_user_cannot_read_is_not_found_with_no_call() {
    let f = fixture().await;
    let request = Request::post(format!("/r/{OTHER}/mr/new")).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    let form = format!("csrf={}&base=main&head=main&title=T", f.session.csrf);
    let (status, _, _) = f.respond(request, Body::from(form)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(f.creates().is_empty(), "no review.create");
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
    f.branch("feature/new");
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
